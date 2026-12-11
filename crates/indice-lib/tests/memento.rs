//! Integration tests for Memento (RFC 7089): the TimeMaps and TimeGate under
//! `/api/`, and the crawl replay page as a memento.
//!
//! The URL is the path's tail, matched exactly as `/api/resolve` matches it,
//! so these tests send it raw rather than encoded.

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use indice_lib::collections::Manifest;
use std::path::Path;
use tower::ServiceExt; // for `oneshot`

/// A server's router, as `tests/json_api.rs` builds it.
fn public_router(home: &Path) -> axum::Router {
    let roster = home.join("users.yaml");
    if !roster.exists() {
        std::fs::write(
            &roster,
            "users:\n  - id: curator@x.edu\n    role: curator\n",
        )
        .unwrap();
    }
    let mut config = indice_lib::server::ServerConfig::new(indice_lib::server::Access::proxy(
        "X-Forwarded-Email",
        "test-secret-not-sent",
    ));
    config.set_site_url("http://indice.test").unwrap();
    config.replay_origin =
        Some(indice_lib::server::ReplayOrigin::parse("http://replay.indice.test").unwrap());
    indice_lib::server::router(home, config).unwrap()
}

/// A workstation's router: no forward auth, so no cross-site reads.
fn workstation_router(home: &Path) -> axum::Router {
    let config = indice_lib::server::ServerConfig::new(
        indice_lib::server::Access::local("127.0.0.1:8080".parse().unwrap()).unwrap(),
    );
    indice_lib::server::router(home, config).unwrap()
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

const STORY: &str = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";

/// The URL `home_with_captures` holds at 2020 and 2022.
const M: &str = "https://ex.test/m";

/// A home holding `a.wacz` in "Test Collection".
fn home() -> tempfile::TempDir {
    let tmp = tempfile::TempDir::new().unwrap();
    let a = Path::new(FIXTURES).join("a.wacz");
    indice_lib::index::index_path(&a, tmp.path(), None, "Test Collection").unwrap();
    tmp
}

/// A home with `M` captured in `a.wacz`'s crawl at the start of 2020 and 2022.
fn home_with_captures() -> (tempfile::TempDir, String) {
    let tmp = home();
    let id = a_wacz_id(tmp.path());
    index_page_at(tmp.path(), &id, M, "20200101000000");
    index_page_at(tmp.path(), &id, M, "20220101000000");
    (tmp, id)
}

/// `a.wacz` in "Test Collection" and a copy of it, a second crawl, in "Other
/// Collection": every URL captured twice at the same second.
fn home_with_two_crawls() -> tempfile::TempDir {
    let tmp = home();
    let copy = tempfile::TempDir::new().unwrap();
    let other = copy.path().join("a-copy.wacz");
    std::fs::copy(Path::new(FIXTURES).join("a.wacz"), &other).unwrap();
    indice_lib::index::index_path(&other, tmp.path(), None, "Other Collection").unwrap();
    tmp
}

/// The id of the crawl indexed from `a.wacz`.
fn a_wacz_id(home: &Path) -> String {
    let manifest = Manifest::open(&home.join("index")).unwrap();
    manifest
        .waczs
        .iter()
        .find(|w| w.source.location().ends_with("/a.wacz"))
        .expect("a.wacz indexed")
        .id
        .clone()
}

/// Add a page document for `url` at `ts` to crawl `id`, as ingest would for a
/// page the fixtures don't hold.
fn index_page_at(home: &Path, id: &str, url: &str, ts: &str) {
    let mut idx = indice_lib::search::SearchIndex::open(&home.join("index/full_text")).unwrap();
    idx.index_page(&indice_lib::search::Page {
        url,
        timestamp: ts,
        title: "Extra",
        body: "extra",
        crawl_id: id,
        crawl_name: "a",
        collection: "test-collection",
        ..Default::default()
    })
    .unwrap();
    idx.commit().unwrap();
}

/// Send `method` to `uri` with `headers`, and read the answer.
async fn send(
    app: axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

async fn get(app: axum::Router, uri: &str) -> (StatusCode, HeaderMap, String) {
    send(app, Method::GET, uri, &[]).await
}

async fn get_json(app: axum::Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let (status, _, body) = get(app, uri).await;
    (status, serde_json::from_str(&body).unwrap_or_default())
}

fn is_iso(v: &serde_json::Value) -> bool {
    v.as_str()
        .is_some_and(|s| s.len() == 20 && s.as_bytes()[10] == b'T' && s.ends_with('Z'))
}

fn has_null(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Null => true,
        serde_json::Value::Array(a) => a.iter().any(has_null),
        serde_json::Value::Object(o) => o.values().any(has_null),
        _ => false,
    }
}

/// `/api/timemap/{kind}/{url}`, the URL appended as sent.
fn timemap_uri(kind: &str, url: &str) -> String {
    format!("/api/timemap/{kind}/{url}")
}

/// A link-format TimeMap's entries, one per link.
fn links(body: &str) -> Vec<&str> {
    body.trim_end().split(",\n").collect()
}

/// The URI-M of `url` at `ts` in crawl `id`.
fn memento(id: &str, ts: &str, url: &str) -> String {
    format!("http://indice.test/crawl/{id}/{ts}/{url}")
}

#[tokio::test]
async fn a_timemap_lists_every_capture_in_link_format() {
    let (tmp, id) = home_with_captures();
    let (status, headers, body) = get(public_router(tmp.path()), &timemap_uri("link", M)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers["content-type"], "application/link-format");
    assert_eq!(
        links(&body),
        [
            "<https://ex.test/m>; rel=\"original\"".to_string(),
            "<http://indice.test/api/timemap/link/https://ex.test/m>; rel=\"self\"; \
             type=\"application/link-format\"; from=\"Wed, 01 Jan 2020 00:00:00 GMT\"; \
             until=\"Sat, 01 Jan 2022 00:00:00 GMT\""
                .to_string(),
            "<http://indice.test/api/timemap/json/https://ex.test/m>; rel=\"alternate\"; \
             type=\"application/json\""
                .to_string(),
            "<http://indice.test/api/timegate/https://ex.test/m>; rel=\"timegate\"".to_string(),
            format!(
                "<{}>; rel=\"first memento\"; datetime=\"Wed, 01 Jan 2020 00:00:00 GMT\"",
                memento(&id, "20200101000000", M)
            ),
            format!(
                "<{}>; rel=\"last memento\"; datetime=\"Sat, 01 Jan 2022 00:00:00 GMT\"",
                memento(&id, "20220101000000", M)
            ),
        ]
    );
}

#[tokio::test]
async fn a_single_capture_is_first_and_last() {
    let tmp = home();
    let id = a_wacz_id(tmp.path());
    index_page_at(tmp.path(), &id, M, "20200101000000");
    let (_, _, body) = get(public_router(tmp.path()), &timemap_uri("link", M)).await;
    assert_eq!(
        links(&body).last().unwrap(),
        &format!(
            "<{}>; rel=\"first last memento\"; datetime=\"Wed, 01 Jan 2020 00:00:00 GMT\"",
            memento(&id, "20200101000000", M)
        )
    );
}

#[tokio::test]
async fn a_json_timemap_matches_the_link_one() {
    let (tmp, id) = home_with_captures();
    let (status, json) = get_json(public_router(tmp.path()), &timemap_uri("json", M)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(!has_null(&json), "{json}");
    assert_eq!(json["original_uri"], M);
    assert_eq!(
        json["timegate_uri"],
        "http://indice.test/api/timegate/https://ex.test/m"
    );
    assert_eq!(
        json["timemap_uri"]["link_format"],
        "http://indice.test/api/timemap/link/https://ex.test/m"
    );
    assert_eq!(
        json["timemap_uri"]["json_format"],
        "http://indice.test/api/timemap/json/https://ex.test/m"
    );
    let list = json["mementos"]["list"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["uri"], memento(&id, "20200101000000", M));
    assert_eq!(list[0]["datetime"], "2020-01-01T00:00:00Z");
    assert_eq!(list[1]["uri"], memento(&id, "20220101000000", M));
    assert!(list.iter().all(|m| is_iso(&m["datetime"])), "{json}");
    assert_eq!(json["mementos"]["first"], list[0]);
    assert_eq!(json["mementos"]["last"], list[1]);
}

#[tokio::test]
async fn a_timemap_for_an_uncaptured_url_is_a_404() {
    let tmp = home();
    let not_stored = STORY.replacen("https://", "http://", 1);
    for kind in ["link", "json"] {
        for url in ["https://ex.test/none", not_stored.as_str()] {
            let (status, headers, body) =
                get(public_router(tmp.path()), &timemap_uri(kind, url)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{kind} {url}");
            assert_eq!(headers["access-control-allow-origin"], "*");
            let json: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert!(json["error"].is_string(), "{body}");
        }
    }
}

#[tokio::test]
async fn a_timemap_spans_every_crawl() {
    let tmp = home_with_two_crawls();
    let (status, json) = get_json(public_router(tmp.path()), &timemap_uri("json", STORY)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let list = json["mementos"]["list"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let manifest = Manifest::open(&tmp.path().join("index")).unwrap();
    let mut ids: Vec<_> = manifest.waczs.iter().map(|w| w.id.clone()).collect();
    ids.sort();
    // The same second in both crawls: in crawl-id order, as `/api/resolve` gives.
    for (m, id) in list.iter().zip(&ids) {
        let uri = m["uri"].as_str().unwrap();
        assert!(
            uri.starts_with(&format!("http://indice.test/crawl/{id}/")),
            "{uri}"
        );
    }
}

#[tokio::test]
async fn a_timemap_url_is_matched_as_sent() {
    let tmp = home();
    let id = a_wacz_id(tmp.path());
    let stored = "https://ex.test/s?q=a+b&r=%20c";
    index_page_at(tmp.path(), &id, stored, "20200101000000");
    let (status, json) = get_json(public_router(tmp.path()), &timemap_uri("json", stored)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["original_uri"], stored);
    assert_eq!(json["mementos"]["list"].as_array().unwrap().len(), 1);
    // Escapes are not decoded: `%2B` is not the stored `+`.
    let escaped = timemap_uri("json", "https://ex.test/s?q=a%2Bb&r=%20c");
    let (status, _) = get_json(public_router(tmp.path()), &escaped).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_empty_timemap_url_is_a_json_404() {
    let tmp = home();
    for uri in ["/api/timemap/link/", "/api/timemap/json/"] {
        let (status, json) = get_json(public_router(tmp.path()), uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(json["error"].is_string(), "{uri}: {json}");
    }
}

#[tokio::test]
async fn a_capture_with_no_replay_address_is_left_out() {
    let tmp = home();
    let id = a_wacz_id(tmp.path());
    index_page_at(tmp.path(), &id, "ftp://ex.test/file.pdf", "20200101000000");
    let (status, _) = get_json(
        public_router(tmp.path()),
        &timemap_uri("link", "ftp://ex.test/file.pdf"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_instance_lists_memento() {
    let tmp = home();
    let (_, json) = get_json(public_router(tmp.path()), "/api/").await;
    let caps = json["capabilities"].as_array().unwrap();
    assert!(caps.iter().any(|c| c == "memento"), "{json}");
    assert!(json["endpoints"].get("timemap").is_none(), "{json}");
}

#[tokio::test]
async fn a_server_lets_any_site_read_a_timemap() {
    let (tmp, _) = home_with_captures();
    let uri = timemap_uri("link", M);
    let (_, headers, _) = get(public_router(tmp.path()), &uri).await;
    assert_eq!(headers["access-control-allow-origin"], "*");
    let (status, headers, _) = get(workstation_router(tmp.path()), &uri).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers.contains_key("access-control-allow-origin"));
}

fn timegate_uri(url: &str) -> String {
    format!("/api/timegate/{url}")
}

/// The `Link` a TimeGate for `M` sends.
const M_TIMEGATE_LINK: &str = "<https://ex.test/m>; rel=\"original\", \
     <http://indice.test/api/timemap/link/https://ex.test/m>; rel=\"timemap\"; \
     type=\"application/link-format\"";

#[tokio::test]
async fn a_timegate_redirects_to_the_nearest_capture() {
    let (tmp, id) = home_with_captures();
    for (at, ts) in [
        ("Sat, 01 Jun 2019 00:00:00 GMT", "20200101000000"),
        ("Fri, 01 Oct 2021 00:00:00 GMT", "20220101000000"),
    ] {
        let (status, headers, _) = send(
            public_router(tmp.path()),
            Method::GET,
            &timegate_uri(M),
            &[("accept-datetime", at)],
        )
        .await;
        assert_eq!(status, StatusCode::FOUND, "{at}");
        assert_eq!(headers["location"], memento(&id, ts, M).as_str(), "{at}");
        let vary = headers["vary"].to_str().unwrap().to_ascii_lowercase();
        assert!(vary.contains("accept-datetime"), "{vary}");
        assert_eq!(headers["link"], M_TIMEGATE_LINK);
        assert_eq!(headers["access-control-allow-origin"], "*");
    }
}

#[tokio::test]
async fn a_timegate_without_a_datetime_gives_the_newest() {
    let (tmp, id) = home_with_captures();
    let (status, headers, _) = get(public_router(tmp.path()), &timegate_uri(M)).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers["location"],
        memento(&id, "20220101000000", M).as_str()
    );
}

#[tokio::test]
async fn a_timegate_ties_go_the_same_way() {
    let tmp = home_with_two_crawls();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..5 {
        let (status, headers, _) = send(
            public_router(tmp.path()),
            Method::GET,
            &timegate_uri(STORY),
            &[("accept-datetime", "Wed, 01 Jan 2020 00:00:00 GMT")],
        )
        .await;
        assert_eq!(status, StatusCode::FOUND);
        seen.insert(headers["location"].to_str().unwrap().to_string());
    }
    assert_eq!(seen.len(), 1, "{seen:?}");
}

#[tokio::test]
async fn a_timegate_rejects_a_datetime_it_cannot_read() {
    let (tmp, _) = home_with_captures();
    for at in ["2020-01-01", "soon"] {
        let (status, headers, body) = send(
            public_router(tmp.path()),
            Method::GET,
            &timegate_uri(M),
            &[("accept-datetime", at)],
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{at}");
        assert_eq!(headers["access-control-allow-origin"], "*");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(json["error"].is_string(), "{body}");
    }
}

#[tokio::test]
async fn a_timegate_for_an_uncaptured_url_is_a_404() {
    let tmp = home();
    for uri in [
        timegate_uri("https://ex.test/none"),
        "/api/timegate/".to_string(),
    ] {
        let (status, json) = get_json(public_router(tmp.path()), &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(json["error"].is_string(), "{uri}: {json}");
    }
}

#[tokio::test]
async fn a_head_to_the_timegate_carries_its_headers() {
    let (tmp, _) = home_with_captures();
    let (_, got, _) = get(public_router(tmp.path()), &timegate_uri(M)).await;
    let (status, head, _) = send(
        public_router(tmp.path()),
        Method::HEAD,
        &timegate_uri(M),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    for h in ["location", "vary", "link"] {
        assert_eq!(head.get(h), got.get(h), "{h}");
    }
}

#[tokio::test]
async fn a_timegate_takes_its_time_in_the_path() {
    let (tmp, id) = home_with_captures();
    for (at, ts) in [
        ("20190601", "20200101000000"),
        ("20211001000000", "20220101000000"),
        ("20211001000000123", "20220101000000"),
    ] {
        let (status, headers, _) = get(
            public_router(tmp.path()),
            &format!("/api/timegate/{at}/{M}"),
        )
        .await;
        assert_eq!(status, StatusCode::FOUND, "{at}");
        assert_eq!(headers["location"], memento(&id, ts, M).as_str(), "{at}");
        assert_eq!(headers["link"], M_TIMEGATE_LINK);
        assert_eq!(headers["access-control-allow-origin"], "*");
        // The answer depends on the path alone, so nothing varies with the
        // header.
        assert!(
            headers.get_all("vary").iter().all(|v| !v
                .to_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("accept-datetime")),
            "{at}"
        );
    }
}

#[tokio::test]
async fn a_path_time_wins_over_accept_datetime() {
    let (tmp, id) = home_with_captures();
    for header in ["Fri, 01 Oct 2021 00:00:00 GMT", "not a date"] {
        let (status, headers, _) = send(
            public_router(tmp.path()),
            Method::GET,
            &format!("/api/timegate/2019/{M}"),
            &[("accept-datetime", header)],
        )
        .await;
        assert_eq!(status, StatusCode::FOUND, "{header}");
        assert_eq!(
            headers["location"],
            memento(&id, "20200101000000", M).as_str()
        );
    }
}

#[tokio::test]
async fn a_path_time_that_is_not_a_date_is_a_400() {
    let (tmp, _) = home_with_captures();
    for at in ["20201399", "20205", "1"] {
        let (status, _, _) = get(
            public_router(tmp.path()),
            &format!("/api/timegate/{at}/{M}"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{at}");
    }
}

#[tokio::test]
async fn a_path_time_leaves_a_url_ending_in_digits_alone() {
    let (tmp, id) = home_with_captures();
    let url = "https://ex.test/2021?y=2020";
    index_page_at(tmp.path(), &id, url, "20200601000000");
    let (status, headers, _) = get(
        public_router(tmp.path()),
        &format!("/api/timegate/2020/{url}"),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers["location"],
        memento(&id, "20200601000000", url).as_str()
    );
}

/// The `Link` a memento of `M` sends.
const M_MEMENTO_LINK: &str = "<https://ex.test/m>; rel=\"original\", \
     <http://indice.test/api/timegate/https://ex.test/m>; rel=\"timegate\", \
     <http://indice.test/api/timemap/link/https://ex.test/m>; rel=\"timemap\"; \
     type=\"application/link-format\"";

/// The path of `uri_m`, for asking the app router.
fn path_of(uri_m: &str) -> &str {
    uri_m.strip_prefix("http://indice.test").unwrap()
}

fn is_not_a_memento(headers: &HeaderMap) {
    assert!(!headers.contains_key("memento-datetime"), "{headers:?}");
    assert!(!headers.contains_key("link"), "{headers:?}");
}

#[tokio::test]
async fn a_memento_replay_page_says_when_it_was_captured() {
    let (tmp, id) = home_with_captures();
    let uri_m = memento(&id, "20200101000000", M);
    let (status, headers, _) = get(public_router(tmp.path()), path_of(&uri_m)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["memento-datetime"], "Wed, 01 Jan 2020 00:00:00 GMT");
    assert_eq!(headers["link"], M_MEMENTO_LINK);
}

#[tokio::test]
async fn a_replay_page_at_an_invented_time_is_not_a_memento() {
    let (tmp, id) = home_with_captures();
    let path = format!("/crawl/{id}/20210101000000/{M}");
    let (status, headers, _) = get(public_router(tmp.path()), &path).await;
    assert_eq!(status, StatusCode::OK);
    is_not_a_memento(&headers);
}

#[tokio::test]
async fn a_replay_page_with_a_short_time_is_not_a_memento() {
    let (tmp, id) = home_with_captures();
    let path = format!("/crawl/{id}/2020/{M}");
    let (status, headers, _) = get(public_router(tmp.path()), &path).await;
    assert_eq!(status, StatusCode::OK);
    is_not_a_memento(&headers);
}

#[tokio::test]
async fn a_collection_replay_page_is_not_a_memento() {
    let (tmp, _) = home_with_captures();
    let path = format!("/collection/test-collection/20200101000000/{M}");
    let (status, headers, _) = get(public_router(tmp.path()), &path).await;
    assert_eq!(status, StatusCode::OK);
    is_not_a_memento(&headers);
}

#[tokio::test]
async fn a_memento_matches_its_url_as_replay_writes_it() {
    let tmp = home();
    let id = a_wacz_id(tmp.path());
    index_page_at(tmp.path(), &id, "https://EX.test/Up", "20200101000000");
    let path = format!("/crawl/{id}/20200101000000/https://ex.test/Up");
    let (status, headers, _) = get(public_router(tmp.path()), &path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["memento-datetime"], "Wed, 01 Jan 2020 00:00:00 GMT");
    let link = headers["link"].to_str().unwrap();
    assert!(
        link.starts_with("<https://EX.test/Up>; rel=\"original\", "),
        "{link}"
    );
}

#[tokio::test]
async fn a_head_to_a_memento_carries_its_headers() {
    let (tmp, id) = home_with_captures();
    let uri_m = memento(&id, "20200101000000", M);
    let (status, headers, _) = send(
        public_router(tmp.path()),
        Method::HEAD,
        path_of(&uri_m),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["memento-datetime"], "Wed, 01 Jan 2020 00:00:00 GMT");
    assert_eq!(headers["link"], M_MEMENTO_LINK);
}

#[tokio::test]
async fn a_revalidated_memento_keeps_its_headers() {
    let (tmp, id) = home_with_captures();
    let uri_m = memento(&id, "20200101000000", M);
    let (_, first, _) = get(public_router(tmp.path()), path_of(&uri_m)).await;
    let etag = first["etag"].to_str().unwrap();
    let (status, headers, _) = send(
        public_router(tmp.path()),
        Method::GET,
        path_of(&uri_m),
        &[("if-none-match", etag)],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert_eq!(headers["memento-datetime"], "Wed, 01 Jan 2020 00:00:00 GMT");
    assert_eq!(headers["link"], M_MEMENTO_LINK);
}

#[tokio::test]
async fn a_memento_page_still_serves_when_the_index_is_unreadable() {
    let (tmp, id) = home_with_captures();
    let app = public_router(tmp.path());
    std::fs::remove_dir_all(tmp.path().join("index/full_text")).unwrap();
    let uri_m = memento(&id, "20200101000000", M);
    let (status, headers, _) = get(app, path_of(&uri_m)).await;
    assert_eq!(status, StatusCode::OK);
    is_not_a_memento(&headers);
}

#[tokio::test]
async fn a_non_ascii_tail_is_a_404_not_a_failure() {
    let tmp = home();
    let mut sent = 0;
    for uri in ["/api/timegate/abcde%C3%A9x", "/api/timegate/abcdeéx"] {
        let req = Request::builder().uri(uri).body(Body::empty());
        let Ok(req) = req else { continue }; // the client refused to send it
        let resp = public_router(tmp.path()).oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
        sent += 1;
    }
    assert!(sent > 0, "no request was sent");
}

#[tokio::test]
async fn a_fragment_stays_inside_the_url_a_route_link_names() {
    // A client never sends a fragment, so a stored URL that has one is named
    // by the replay page of the URL without it.
    let tmp = home();
    let id = a_wacz_id(tmp.path());
    index_page_at(tmp.path(), &id, "https://ex.test/#/about", "20200101000000");
    let uri_m = memento(&id, "20200101000000", "https://ex.test/");
    let (status, headers, _) = get(public_router(tmp.path()), path_of(&uri_m)).await;
    assert_eq!(status, StatusCode::OK);
    let link = headers["link"].to_str().unwrap();
    assert!(
        link.contains("<https://ex.test/#/about>; rel=\"original\""),
        "{link}"
    );
    assert!(
        link.contains("/api/timegate/https://ex.test/%23/about>"),
        "{link}"
    );
    assert!(
        link.contains("/api/timemap/link/https://ex.test/%23/about>"),
        "{link}"
    );
}

#[tokio::test]
async fn a_capture_with_no_time_is_not_a_memento() {
    let tmp = home();
    let id = a_wacz_id(tmp.path());
    index_page_at(tmp.path(), &id, M, "");
    let (status, _, body) = get(public_router(tmp.path()), &timemap_uri("link", M)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}
