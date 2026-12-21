//! Replay on an origin of its own.
//!
//! Archived pages run their own JavaScript. indice serves replay from a second
//! listener, so that script runs on an origin that holds nothing: no write
//! routes, no identity, and no way into the viewer that frames it. These tests
//! pin which origin serves what. The browser test
//! `a_hostile_capture_cannot_write_as_the_reader` shows the browser keeping a
//! capture's script out; these show there is nothing on the replay side for it
//! to use, and nothing on the app side that would replay a capture.

use std::path::Path;

use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use indice_lib::server::{Access, ReplayOrigin, Routers, ServerConfig};
use tempfile::TempDir;
use tower::ServiceExt;

const REPLAY: &str = "https://replay.example.test";
const SITE: &str = "https://archive.example.test";
const USER_HEADER: &str = "x-forwarded-email";
const SECRET: &str = "replay-origin-secret";

/// A server's config: proxied access and the site's public URL, which a server
/// will not start without.
fn proxy_config() -> ServerConfig {
    let mut config = ServerConfig::new(Access::proxy(USER_HEADER, SECRET));
    config.set_site_url(SITE).unwrap();
    config
}

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures")).join(name)
}

/// A page of the "demo" collection in the replay viewer.
const VIEWER: &str = "/collection/demo/20250101000000/https://example.org/";

/// A server's two routers, with a curator on the roster so a write that
/// reached a handler would be allowed to run.
fn server(home: &Path) -> Routers {
    std::fs::write(
        home.join("users.yaml"),
        "users:\n  - id: curator@x.edu\n    role: curator\n",
    )
    .unwrap();
    // A collection to open the viewer on: a finding aid is enough.
    std::fs::create_dir_all(home.join("collections/demo")).unwrap();
    std::fs::write(
        home.join("collections/demo/README.md"),
        "---\nname: demo\n---\n",
    )
    .unwrap();
    let mut config = proxy_config();
    config.replay_origin = Some(ReplayOrigin::parse(REPLAY).unwrap());
    indice_lib::server::routers(home, config).unwrap()
}

/// The headers the trusted proxy adds for a signed-in curator.
fn as_curator() -> Vec<(&'static str, &'static str)> {
    vec![
        (USER_HEADER, "curator@x.edu"),
        ("x-indice-auth-secret", SECRET),
    ]
}

async fn call(
    router: &axum::Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = router
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

async fn get(router: &axum::Router, path: &str) -> (StatusCode, String) {
    let (status, _, body) = call(router, Method::GET, path, &[]).await;
    (status, body)
}

/// The address of collection `coll`'s current replay manifest in `home`, as
/// its viewer names it.
async fn manifest_path(home: &Path, coll: &str) -> String {
    let Routers { app, .. } = server(home);
    let (_, html) = get(
        &app,
        &format!("/collection/{coll}/2025/https://example.org/"),
    )
    .await;
    html.split(r#""source":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("the viewer names its source")
        .to_string()
}

// ── The app origin ────────────────────────────────────────────────────────────

/// The viewer frames the configured replay origin, and does not run
/// ReplayWeb.page itself.
#[tokio::test]
async fn the_viewer_frames_the_configured_replay_origin() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    let (status, html) = get(&app, VIEWER).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(&format!("content=\"{REPLAY}\"")),
        "the viewer must be told the replay origin"
    );
    assert!(
        !html.contains("{{replay_origin}}"),
        "the placeholder must be filled"
    );
    // The code that builds the frame's URL, not a comment naming it.
    let (status, js) = get(&app, "/replay/viewer.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        js.contains("'/replay-frame?'"),
        "viewer must embed the frame"
    );
    assert!(
        !html.contains("ui.js"),
        "viewer must not load ReplayWeb.page"
    );
}

/// The viewer is in the reader's language: the page, the strings its scripts
/// show, and a `Vary` so a cache keeps the two apart.
#[tokio::test]
async fn viewer_in_italian() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    let (status, headers, html) =
        call(&app, Method::GET, VIEWER, &[("accept-language", "it")]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"<html lang="it""#), "{html}");
    assert!(
        html.contains("Caricamento della pagina archiviata"),
        "{html}"
    );
    assert!(html.contains("<title>Riproduzione - "), "{html}");
    assert!(html.contains(r#"id="i18n""#), "{html}");
    assert!(html.contains("Scrivi una nota"), "{html}");
    assert!(!html.contains("Loading the archived page"), "{html}");
    let vary = headers
        .get_all("vary")
        .iter()
        .map(|v| v.to_str().unwrap().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(",");
    assert!(vary.contains("accept-language"), "{vary}");

    // English by default, and the shared script is served for the page to load.
    let (_, en) = get(&app, VIEWER).await;
    assert!(en.contains(r#"<html lang="en""#), "{en}");
    assert!(en.contains("Write a note"), "{en}");
    assert!(en.contains("/assets/i18n.js"), "{en}");
}

/// On an instance whose `site.language` is Italian, a reader whose browser asks
/// for nothing indice has, or for nothing at all, gets the Italian viewer.
#[tokio::test]
async fn viewer_falls_back_to_the_site_language() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("config.yaml"), "site:\n  language: it\n").unwrap();
    let Routers { app, .. } = server(tmp.path());
    for headers in [&[("accept-language", "ja")][..], &[]] {
        let (status, _, html) = call(&app, Method::GET, VIEWER, headers).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(r#"<html lang="it""#), "{headers:?}: {html}");
        assert!(html.contains("Scrivi una nota"), "{headers:?}: {html}");
    }
    // A browser that asks for English still gets it.
    let (_, _, en) = call(&app, Method::GET, VIEWER, &[("accept-language", "en")]).await;
    assert!(en.contains(r#"<html lang="en""#), "{en}");
}

/// A crawl named only by its tool's identifier is called by its date in the
/// viewer's banner too, in the reader's language.
#[tokio::test]
async fn viewer_names_a_machine_named_crawl_in_italian() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    let input = tmp.path().join("input.wacz");
    std::fs::copy(fixture("simple.wacz"), &input).unwrap();
    indice_lib::index::Ingest::new(tmp.path())
        .name(Some("20250107171404015-af3df7fa-3fc-0"))
        .index_location(&input.to_string_lossy(), "m")
        .unwrap();
    let id = indice_lib::collections::Manifest::open(&tmp.path().join("index"))
        .unwrap()
        .waczs[0]
        .id
        .clone();
    let viewer = format!("/crawl/{id}/20250101000000/https://example.org/");
    let (status, _, html) = call(&app, Method::GET, &viewer, &[("accept-language", "it")]).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Scansione del "), "{html}");
    assert!(!html.contains("Crawl of "), "{html}");
    let (_, en) = get(&app, &viewer).await;
    assert!(en.contains("Crawl of "), "{en}");
}

/// A collection's Annotations page is in the reader's language, and its
/// machine-readable form stays as documented.
#[tokio::test]
async fn annotations_page_in_italian() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    let (status, headers, html) = call(
        &app,
        Method::GET,
        "/collection/demo/annotations",
        &[("accept-language", "it")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Ancora nessuna annotazione"), "{html}");
    assert!(html.contains("<title>Annotazioni - demo"), "{html}");
    assert!(!html.contains("No annotations yet"), "{html}");
    assert!(headers
        .get_all("vary")
        .iter()
        .any(|v| v.to_str().unwrap().eq_ignore_ascii_case("accept-language")));
}

/// Without a replay origin the page says so in the reader's language, and a
/// failure to open the manifest is worded the same way.
#[tokio::test]
async fn viewer_without_replay_origin_in_italian() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("users.yaml"), "users: []\n").unwrap();
    let app = indice_lib::server::router(tmp.path(), proxy_config()).unwrap();
    let (status, _, body) = call(&app, Method::GET, VIEWER, &[("accept-language", "it")]).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!body.contains("replay is not configured"), "{body}");
    assert!(body.contains("riproduzione"), "{body}");
}

/// The viewer works out what to replay from its address: the collection's
/// manifest as the source, and the page and time as written. Unknown crawls,
/// collections and non-web addresses are not pages to replay.
#[tokio::test]
async fn the_viewer_takes_what_to_replay_from_its_address() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    let (status, html) = get(
        &app,
        "/collection/demo/2025/https://example.org/search?q=sea%20ice&p=2",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for expected in [
        r#""source":"/collection/demo/replay/"#,
        r#""url":"https://example.org/search?q=sea%20ice&p=2""#,
        r#""ts":"2025""#,
        r#""base":"/collection/demo""#,
        r#""collectionId":"demo""#,
    ] {
        assert!(html.contains(expected), "{expected}: {html}");
    }
    // Nothing in the address can close the element holding it.
    let (_, html) = get(
        &app,
        "/collection/demo/https://example.org/%3C/script%3E%3Cb%3E",
    )
    .await;
    assert_eq!(
        html.matches("</script>").count(),
        5,
        "only the page's own: {html}"
    );

    for path in [
        "/crawl/nope/2025/https://example.org/",
        "/collection/nope/2025/https://example.org/",
        "/collection/demo/2025/not-a-web-address",
        "/collection/demo/",
    ] {
        // 404, or the forward-auth guard's 403 for a path with no route.
        let (status, _) = get(&app, path).await;
        assert!(
            matches!(status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
            "{path}: {status}"
        );
    }
}

/// A reader who follows a bad replay link or a missing note's link is told so in
/// their language; the note's JSON-LD form, part of the documented API, stays
/// English.
#[tokio::test]
async fn a_missing_page_says_so_in_italian() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    let it = [("accept-language", "it")];
    for (path, italian) in [
        (
            "/crawl/nope/2025/https://example.org/",
            "scansione non trovata",
        ),
        (
            "/collection/nope/2025/https://example.org/",
            "raccolta non trovata",
        ),
        (
            "/collection/demo/2025/not-a-web-address",
            "non è un collegamento",
        ),
        (
            "/collection/demo/annotations/not-a-key",
            "annotazione non trovata",
        ),
    ] {
        let (status, _, body) = call(&app, Method::GET, path, &it).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(body.to_lowercase().contains(italian), "{path}: {body}");
        assert!(!body.contains("not found"), "{path}: {body}");
    }
    let missing = format!("/collection/demo/annotations/{}", "0".repeat(32));
    let (status, _, body) = call(
        &app,
        Method::GET,
        &missing,
        &[("accept-language", "it"), ("accept", "application/ld+json")],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("not found"), "{body}");
    let (status, _, body) = call(&app, Method::GET, &format!("{missing}.jsonld"), &it).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("not found"), "{body}");
}

/// Anything on the app origin that could boot ReplayWeb.page could be framed
/// by a stranger's page with a `source` of their choosing, which would put
/// archived script back on indice's origin. So none of it is there.
#[tokio::test]
async fn the_app_origin_serves_nothing_that_replays() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    for path in [
        "/replay-frame",
        "/replay/",
        "/replay/?source=/files/x",
        "/replay/ui.js",
        "/replay/sw.js",
        "/replay/agent.js",
        "/replay/index.html",
        "/replay/frame.html",
        "/replay/viewer.html",
    ] {
        // 404, or on a server the forward-auth guard's 403 for a path the app
        // does not have (#284); either way, not served.
        let (status, body) = get(&app, path).await;
        assert!(
            !status.is_success() && !body.contains("ui.js") && !body.contains("replay-web-page"),
            "the app must not serve {path}: {status}"
        );
    }
}

/// The viewer's own script and style are the app's, cached by ETag.
#[tokio::test]
async fn the_viewer_files_are_the_apps() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, replay } = server(tmp.path());
    for path in [
        "/replay/viewer.js",
        "/replay/viewer.css",
        "/replay/annotations.js",
        "/replay/annotations.css",
    ] {
        let (status, headers, _) = call(&app, Method::GET, path, &[]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers.get("cache-control").unwrap(), "no-cache");
        let etag = headers.get("etag").expect("an ETag").to_str().unwrap();
        let (again, _, body) = call(&app, Method::GET, path, &[("if-none-match", etag)]).await;
        assert_eq!(again, StatusCode::NOT_MODIFIED, "{path}");
        assert!(body.is_empty());
        // And not replay's: the panel there would talk to an API that is not.
        assert_eq!(get(&replay, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}

/// The viewer's ETag covers the replay origin, so a server restarted with a
/// new replay URL is not answered from a cached page framing the old one.
#[tokio::test]
async fn the_viewers_etag_follows_the_replay_origin() {
    let tmp = TempDir::new().unwrap();
    let Routers { app, .. } = server(tmp.path());
    let (_, a, _) = call(&app, Method::GET, VIEWER, &[]).await;
    let mut config = proxy_config();
    config.replay_origin = Some(ReplayOrigin::parse("https://elsewhere.example.test").unwrap());
    let other = indice_lib::server::routers(tmp.path(), config).unwrap().app;
    let (_, b, _) = call(&other, Method::GET, VIEWER, &[]).await;
    assert_ne!(a.get("etag"), b.get("etag"));
}

/// A router built without a replay origin says so, rather than framing
/// replay somewhere it is not.
#[tokio::test]
async fn a_viewer_without_a_replay_origin_says_so() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("users.yaml"), "users: []\n").unwrap();
    let app = indice_lib::server::router(tmp.path(), proxy_config()).unwrap();
    let (status, body) = get(&app, VIEWER).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("replay"), "{body}");
}

// ── The replay origin ─────────────────────────────────────────────────────────

/// The frame mounts ReplayWeb.page, refuses to run unframed, and loads the
/// agent; the shell and ReplayWeb.page's files are served beside it.
#[tokio::test]
async fn the_replay_origin_serves_the_frame_and_replayweb() {
    let tmp = TempDir::new().unwrap();
    let Routers { replay, .. } = server(tmp.path());

    let (status, frame) = get(&replay, "/replay-frame").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        frame.contains("replay-web-page"),
        "frame must mount the component"
    );
    // The frame is outside /replay/, so only an absolute replaybase makes the
    // service worker resolve to /replay/sw.js.
    assert!(frame.contains("setAttribute('replaybase', '/replay/')"));
    assert!(
        frame.contains("setAttribute('requireSubdomainIframe', '')"),
        "replay must refuse to run outside a cross-origin frame"
    );
    assert!(
        frame.contains("/replay/agent.js"),
        "frame must load the agent"
    );

    // ReplayWeb.page frames its replay base before the service worker may
    // control the page; the shell it gets then has to boot ReplayWeb.page.
    // See `replay_index` in server/assets.rs.
    let (status, shell) = get(&replay, "/replay/?source=x").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        shell.contains("ui.js"),
        "the shell must load ReplayWeb.page"
    );

    assert_eq!(get(&replay, "/replay/sw.js").await.0, StatusCode::OK);
    // ReplayWeb.page comes with indice's guard ahead of it, in one file, so
    // whatever page loads it is checked first; the guard alone is not served.
    let (status, ui) = get(&replay, "/replay/ui.js").await;
    assert_eq!(status, StatusCode::OK);
    let guard_at = ui.find("indice: replay refused").expect("the guard");
    let rwp_at = ui
        .find("customElements.define(\"replay-web-page\"")
        .expect("ReplayWeb.page");
    assert!(
        guard_at < rwp_at,
        "the guard must run before ReplayWeb.page"
    );
    assert_eq!(
        get(&replay, "/replay/guard.js").await.0,
        StatusCode::NOT_FOUND
    );
    // The agent is what tells the viewer where the reader is.
    let (status, agent) = get(&replay, "/replay/agent.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(agent.contains("rwp-url-change"));
}

/// Nothing on the replay origin writes, manages, or renders a page with an
/// identity in it, even for a request carrying a curator's proxy headers.
/// Absent routes, rather than refused ones: there is nothing to get wrong.
#[tokio::test]
async fn the_replay_origin_has_no_write_or_page_routes() {
    let tmp = TempDir::new().unwrap();
    let Routers { replay, .. } = server(tmp.path());
    let curator = as_curator();
    for path in [
        "/api/collections",
        "/api/archives",
        "/api/annotations",
        "/api/collections/x/delete",
        "/api/crawls/x/delete",
        "/logout",
    ] {
        let (status, _, _) = call(&replay, Method::POST, path, &curator).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "POST {path} on replay");
    }
    for path in [
        "/",
        "/search?q=x",
        "/manage/add",
        "/manage/login",
        "/api/search?q=x",
        "/api/annotations?collection=x",
        "/api/",
        "/api",
        "/api/collections",
        "/api/collections/x",
        "/api/crawls/x",
        "/api/resolve?url=https://ex.test/",
        "/api/timemap/link/https://ex.test/",
        "/api/timemap/json/https://ex.test/",
        "/api/timegate/https://ex.test/",
        VIEWER,
        "/crawl/x",
        "/collection/x",
    ] {
        let (status, _, _) = call(&replay, Method::GET, path, &curator).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {path} on replay");
    }
}

/// The replay origin never resolves who is asking, so it never sets the
/// display cookie the app uses to show a signed-in name.
#[tokio::test]
async fn the_replay_origin_resolves_no_identity() {
    let tmp = TempDir::new().unwrap();
    let Routers { replay, .. } = server(tmp.path());
    let (status, headers, _) = call(&replay, Method::GET, "/replay-frame", &as_curator()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("set-cookie").is_none(), "{headers:?}");
}

/// Archive bytes and collection manifests are served on both origins: replay
/// reads them, and the app links to them for download.
#[tokio::test]
async fn replay_data_is_served_on_both_origins() {
    let tmp = TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "test").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let wacz = manifest.waczs[0].id.clone();
    let coll = manifest.collections[0].id.to_string();
    let Routers { app, replay } = server(tmp.path());
    for router in [&app, &replay] {
        let (status, _, _) = call(
            router,
            Method::GET,
            &format!("/files/{wacz}"),
            &[("range", "bytes=0-3")],
        )
        .await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        let (status, _) = get(router, &manifest_path(tmp.path(), &coll).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(get(router, "/health").await.0, StatusCode::OK);
    }
}

/// On a workstation, both listeners refuse a request sent to a name that is
/// not this machine's. A page that rebinds its own name to the replay port
/// could otherwise read what is served there as same-origin. See
/// `manage.rs::a_workstation_serves_a_tunnelled_caller_under_a_loopback_name`.
/// A server is reached by its public name, so it has no such check.
#[tokio::test]
async fn a_workstation_refuses_a_rebound_name_on_both_listeners() {
    let tmp = TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "test").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let wacz = manifest.waczs[0].id.clone();
    let coll = manifest.collections[0].id.to_string();
    let config = ServerConfig::new(Access::local("127.0.0.1:0".parse().unwrap()).unwrap());
    let Routers { app, replay } = indice_lib::server::routers(tmp.path(), config).unwrap();
    let paths = [
        format!("/files/{wacz}"),
        manifest_path(tmp.path(), &coll).await,
    ];
    for router in [&app, &replay] {
        for path in &paths {
            let (status, _, _) =
                call(router, Method::GET, path, &[("host", "evil.example:8081")]).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "rebound GET {path}");
            let (status, _, _) =
                call(router, Method::GET, path, &[("host", "127.0.0.1:8081")]).await;
            assert_eq!(status, StatusCode::OK, "loopback GET {path}");
        }
    }
    let Routers { app, replay } = server(tmp.path());
    for router in [&app, &replay] {
        let (status, _, _) = call(
            router,
            Method::GET,
            "/health",
            &[("host", "archive.example.test")],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "a server answers to its own name");
    }
}

// ── Starting up ───────────────────────────────────────────────────────────────

/// A server with no replay origin refuses to start: replay would otherwise
/// run on indice's own origin, which is the hole this closes.
#[tokio::test]
async fn a_server_without_a_replay_origin_refuses_to_start() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("users.yaml"), "users: []\n").unwrap();
    let app = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let replay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err = indice_lib::server::serve_on_listeners(
        app,
        replay,
        tmp.path(),
        None,
        proxy_config(),
        indice_lib::server::Providers::default(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("replay origin"), "{err}");
}

/// A workstation trusts every caller, so its replay listener must be on
/// loopback as much as its app listener.
#[tokio::test]
async fn a_workstation_refuses_a_replay_listener_off_loopback() {
    let tmp = TempDir::new().unwrap();
    let app = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let replay = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let err = indice_lib::server::serve_on_listeners(
        app,
        replay,
        tmp.path(),
        None,
        ServerConfig::new(Access::local("127.0.0.1:0".parse().unwrap()).unwrap()),
        indice_lib::server::Providers::default(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("loopback"), "{err}");
}

/// The viewer compares the replay origin with `MessageEvent.origin` byte for
/// byte, so anything but a bare origin is refused or normalised here, where
/// the operator can see it, rather than silently dropping every message.
#[test]
fn a_replay_url_must_be_an_origin() {
    for (raw, origin, host) in [
        (
            "https://replay.example.org",
            "https://replay.example.org",
            "replay.example.org",
        ),
        (
            "https://replay.example.org/",
            "https://replay.example.org",
            "replay.example.org",
        ),
        (
            "HTTPS://Replay.Example.org",
            "https://replay.example.org",
            "replay.example.org",
        ),
        (
            "https://replay.example.org:443",
            "https://replay.example.org",
            "replay.example.org",
        ),
        (
            "http://127.0.0.1:8081",
            "http://127.0.0.1:8081",
            "127.0.0.1",
        ),
        ("http://[::1]:8081", "http://[::1]:8081", "::1"),
    ] {
        let o = ReplayOrigin::parse(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert_eq!(o.as_str(), origin, "{raw}");
        assert_eq!(o.host(), host, "{raw}");
    }
    for raw in [
        "replay.example.org",
        "/replay",
        "ftp://replay.example.org",
        "https://replay.example.org/replay/",
        "https://replay.example.org/?x=1",
        "https://replay.example.org/#x",
        "https://user:pw@replay.example.org",
        "file:///tmp",
    ] {
        assert!(ReplayOrigin::parse(raw).is_err(), "{raw} should be refused");
    }
    assert_eq!(
        ReplayOrigin::for_listener("[::1]:8081".parse().unwrap()).as_str(),
        "http://[::1]:8081"
    );
}

/// Replay on the site's own host shares the site's cookies, since cookies
/// ignore ports, so `indice serve` refuses it. A different host is fine.
#[test]
fn replay_on_the_sites_own_host_is_refused() {
    let mut config = proxy_config();
    config.replay_origin = Some(ReplayOrigin::parse("https://archive.example.test:8443").unwrap());
    let err = config.check_replay_host().unwrap_err();
    assert!(err.to_string().contains("archive.example.test"), "{err}");

    config.replay_origin = Some(ReplayOrigin::parse(REPLAY).unwrap());
    assert!(config.check_replay_host().is_ok());
}

/// A site URL is a bare origin, by the same rules as a replay URL. Keeping
/// only the origin of anything longer would start a server whose every write
/// is refused: `https://http://archive.internal`, which compose builds from a
/// SITE_ADDRESS written with a scheme, is a valid URL whose origin is
/// `https://http`.
#[test]
fn a_site_url_must_be_a_bare_origin() {
    let mut config = proxy_config();
    for bad in [
        "https://http://archive.internal",
        "https://archive.example.test/indice",
        "https://archive.example.test/?a=b",
        "https://user@archive.example.test",
        "ftp://archive.example.test",
        "archive.example.test",
    ] {
        assert!(config.set_site_url(bad).is_err(), "{bad} should be refused");
    }
    // A trailing slash and a default port are what an origin already is.
    config
        .set_site_url("https://archive.example.test:443/")
        .unwrap();
    assert_eq!(config.site_url(), Some("https://archive.example.test"));
}

/// The same-host check sees through IPv6 brackets on both sides.
#[test]
fn replay_on_the_sites_own_ipv6_host_is_refused() {
    let mut config = proxy_config();
    config.set_site_url("http://[::1]:8080").unwrap();
    config.replay_origin = Some(ReplayOrigin::parse("http://[::1]:8081").unwrap());
    assert!(config.check_replay_host().is_err());
}
