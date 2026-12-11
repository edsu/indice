//! Integration tests for the web-archive.txt descriptor at
//! `/.well-known/web-archive.txt`, built from `config.yaml`'s `web_archive:`
//! section, the manifest and the instance's origin.

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use indice_lib::collections::Manifest;
use indice_lib::server::{Access, ReplayOrigin, ServerConfig};
use std::path::Path;
use tower::ServiceExt; // for `oneshot`

const DESCRIPTOR: &str = "/.well-known/web-archive.txt";

/// A server's router.
fn public_router(home: &Path) -> axum::Router {
    indice_lib::server::router(home, public_config()).unwrap()
}

/// A workstation's router: no rate limits, and its origin is localhost.
fn workstation_router(home: &Path) -> axum::Router {
    let config = ServerConfig::new(Access::local("127.0.0.1:8080".parse().unwrap()).unwrap());
    indice_lib::server::router(home, config).unwrap()
}

async fn get(app: axum::Router, uri: &str) -> (StatusCode, HeaderMap, String) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
}

/// Give `home` a complete `web_archive:` section, plus `extra` lines in it.
fn configure(home: &Path, extra: &str) {
    std::fs::write(
        home.join("config.yaml"),
        format!(
            "site:\n  name: Test Archive\nweb_archive:\n  id: ab12\n  organisation:\n    \
             type: community\n  crawl: [selective]\n  authority: voluntary\n{extra}"
        ),
    )
    .unwrap();
}

/// The span `a.wacz` was captured over, as the descriptor writes it.
fn a_wacz_span(home: &Path) -> String {
    let manifest = Manifest::open(&home.join("index")).unwrap();
    let w = &manifest.waczs[0];
    let date = |ts: &str| format!("{}-{}-{}", &ts[0..4], &ts[4..6], &ts[6..8]);
    format!(
        "{}/{}",
        date(w.capture_start.as_deref().unwrap()),
        date(w.capture_end.as_deref().unwrap())
    )
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// A server's config, as `tests/memento.rs` builds it.
fn public_config() -> ServerConfig {
    let mut config = ServerConfig::new(Access::proxy("X-Forwarded-Email", "test-secret-not-sent"));
    config.set_site_url("http://indice.test").unwrap();
    config.replay_origin = Some(ReplayOrigin::parse("http://replay.indice.test").unwrap());
    config
}

/// A home holding `a.wacz` in "Test Collection", with a roster so it can be
/// served over the network.
fn home() -> tempfile::TempDir {
    let tmp = tempfile::TempDir::new().unwrap();
    let a = Path::new(FIXTURES).join("a.wacz");
    indice_lib::index::index_path(&a, tmp.path(), None, "Test Collection").unwrap();
    std::fs::write(
        tmp.path().join("users.yaml"),
        "users:\n  - id: curator@x.edu\n    role: curator\n",
    )
    .unwrap();
    tmp
}

#[test]
fn a_bad_archive_id_stops_the_server() {
    let tmp = home();
    std::fs::write(
        tmp.path().join("config.yaml"),
        "web_archive:\n  id: NOPE\n  organisation:\n    type: community\n  \
         crawl: [selective]\n  authority: voluntary\n",
    )
    .unwrap();
    let err = format!(
        "{:#}",
        indice_lib::server::router(tmp.path(), public_config()).unwrap_err()
    );
    assert!(err.contains("web_archive.id"), "{err}");
}

#[tokio::test]
async fn without_a_web_archive_section_there_is_no_descriptor() {
    let tmp = home();
    let (status, _, _) = get(public_router(tmp.path()), DESCRIPTOR).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for path in ["/", "/api/"] {
        let (status, headers, _) = get(public_router(tmp.path()), path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(headers.get("link").is_none(), "{path}");
    }
}

#[tokio::test]
async fn a_configured_server_publishes_its_descriptor() {
    let tmp = home();
    configure(tmp.path(), "  email: archive@x.org\n  established: 2026\n");
    let (status, headers, body) = get(public_router(tmp.path()), DESCRIPTOR).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/plain; charset=utf-8");
    assert_eq!(headers["access-control-allow-origin"], "*");
    let span = a_wacz_span(tmp.path());
    let today = time::OffsetDateTime::now_utc().date();
    assert_eq!(
        body,
        format!(
            r#"version = "0.1"
last_updated = "{today}"

[archive]
id = "ab12"
name = "Test Archive"
website = "http://indice.test"
email = "archive@x.org"
established = "2026"

[archive.organisation]
name = "Test Archive"
type = "community"

[archive.scope]
crawl = ["selective"]
authority = {{ type = "voluntary" }}
coverage = "{span}"
collections = [
  {{ id = "test-collection", name = "Test Collection", coverage = "{span}" }},
]

[api]
documentation = "https://indice.page/docs/reference/api/"
rate_limit = true

[api.memento]
timemap = {{ endpoint = "http://indice.test/api/timemap/link/{{url}}", access = "online" }}
timegate = {{ endpoint = "http://indice.test/api/timegate/{{datetime}}/{{url}}", access = "online" }}

[replay]
rewritten = "http://indice.test/api/timegate/{{datetime}}/{{url}}"
"#
        )
    );
    for path in ["/", "/api/"] {
        let (_, headers, _) = get(public_router(tmp.path()), path).await;
        assert_eq!(
            headers["link"], "</.well-known/web-archive.txt>; rel=\"service-desc\"",
            "{path}"
        );
    }
}

#[tokio::test]
async fn the_organisation_and_names_are_published_as_written() {
    let tmp = home();
    std::fs::write(
        tmp.path().join("config.yaml"),
        "site:\n  name: \"Ed's \\\"Archive\\\"\"\nweb_archive:\n  id: ab12\n  organisation:\n    \
         type: university\n    name: Riverside Library\n    location: [US, US-CA]\n    \
         website: https://riverside.example.org\n  crawl: [selective, event]\n  \
         authority: research\n",
    )
    .unwrap();
    let (_, _, body) = get(public_router(tmp.path()), DESCRIPTOR).await;
    for line in [
        "name = \"Ed's \\\"Archive\\\"\"\n",
        "[archive.organisation]\nname = \"Riverside Library\"\ntype = \"university\"\n\
         location = [\"US\", \"US-CA\"]\nwebsite = \"https://riverside.example.org\"\n",
        "crawl = [\"selective\", \"event\"]\n",
        "authority = { type = \"research\" }\n",
    ] {
        assert!(body.contains(line), "{line:?} not in:\n{body}");
    }
}

#[tokio::test]
async fn a_workstation_names_localhost_and_no_rate_limit() {
    let tmp = home();
    configure(tmp.path(), "");
    let (status, _, body) = get(workstation_router(tmp.path()), DESCRIPTOR).await;
    assert_eq!(status, StatusCode::OK);
    // A router built without listeners names localhost without a port; a
    // served workstation gets `http://localhost:{port}`.
    assert!(body.contains("website = \"http://localhost\"\n"), "{body}");
    assert!(!body.contains("rate_limit"), "{body}");
    assert!(!body.contains("email"), "{body}");
}

#[tokio::test]
async fn coverage_is_left_out_when_a_crawl_has_no_dates() {
    let tmp = home();
    configure(tmp.path(), "");
    let mut manifest = Manifest::open(&tmp.path().join("index")).unwrap();
    manifest.waczs[0].capture_end = None;
    manifest.save().unwrap();
    let (_, _, body) = get(public_router(tmp.path()), DESCRIPTOR).await;
    assert!(!body.contains("coverage"), "{body}");
    assert!(
        body.contains("  { id = \"test-collection\", name = \"Test Collection\" },\n"),
        "{body}"
    );
}

/// Leaves the descriptor where CI's validator step reads it
/// (`.github/workflows/ci.yml`).
#[tokio::test]
async fn writes_the_descriptor_for_the_validator() {
    let tmp = home();
    configure(tmp.path(), "  email: archive@x.org\n  established: 2026\n");
    let (status, _, body) = get(public_router(tmp.path()), DESCRIPTOR).await;
    assert_eq!(status, StatusCode::OK);
    std::fs::write(
        concat!(env!("CARGO_TARGET_TMPDIR"), "/web-archive.txt"),
        body,
    )
    .unwrap();
}
