//! Integration tests for the read-only JSON API: `/api/`, `/api/collections`,
//! `/api/collections/{id}` and `/api/crawls/{id}`.
//!
//! Each record holds what its HTML page shows and nothing more, so these
//! tests check the shapes, and that nothing the page hides (a curator's login,
//! a file's place on the server's disk) reaches the JSON.

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use indice_lib::collections::Manifest;
use indice_lib::identity::SubjectId;
use std::path::Path;
use tower::ServiceExt; // for `oneshot`

/// A router rendering the **anonymous** view of a server, as
/// `tests/collection_replay.rs` builds it. The roster names one curator.
fn public_router(home: &Path) -> axum::Router {
    indice_lib::server::router(home, public_config(home)).unwrap()
}

/// [`public_router`] with a replay origin, as `tests/memento.rs` builds it,
/// so replay pages answer rather than saying replay isn't set up.
fn replaying_router(home: &Path) -> axum::Router {
    let mut config = public_config(home);
    config.replay_origin =
        Some(indice_lib::server::ReplayOrigin::parse("http://replay.indice.test").unwrap());
    indice_lib::server::router(home, config).unwrap()
}

/// The configuration [`public_router`] serves, writing its roster into `home`.
fn public_config(home: &Path) -> indice_lib::server::ServerConfig {
    let roster = home.join("users.yaml");
    if !roster.exists() {
        std::fs::write(
            &roster,
            "users:\n  - id: curator@x.edu\n    role: curator\n    name: Carol Curator\n",
        )
        .unwrap();
    }
    let mut config = indice_lib::server::ServerConfig::new(indice_lib::server::Access::proxy(
        "X-Forwarded-Email",
        "test-secret-not-sent",
    ));
    config.set_site_url("http://indice.test").unwrap();
    config
}

/// A workstation's router: no forward auth, so no cross-site reads.
fn workstation_router(home: &Path) -> axum::Router {
    let config = indice_lib::server::ServerConfig::new(
        indice_lib::server::Access::local("127.0.0.1:8080".parse().unwrap()).unwrap(),
    );
    indice_lib::server::router(home, config).unwrap()
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(FIXTURES).join(name)
}

/// Index two local fixture WACZs into one collection and return `(home, id)`.
fn home_with_collection() -> (tempfile::TempDir, String) {
    let tmp = tempfile::TempDir::new().unwrap();
    let coll = "Test Collection";
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, coll).unwrap();
    indice_lib::index::index_path(
        &fixture("github-bitcoin-mining.wacz"),
        tmp.path(),
        None,
        coll,
    )
    .unwrap();
    (tmp, indice_lib::collections::slugify(coll))
}

/// The id of the crawl indexed from `a.wacz`.
fn a_wacz_id(home: &Path) -> String {
    let manifest = Manifest::open(&home.join("index")).unwrap();
    manifest
        .waczs
        .iter()
        .find(|w| w.source.location().ends_with("a.wacz"))
        .expect("a.wacz indexed")
        .id
        .clone()
}

/// Change the crawl `id` in the manifest and save it.
fn edit_crawl(home: &Path, id: &str, edit: impl FnOnce(&mut indice_lib::collections::Wacz)) {
    let mut manifest = Manifest::open(&home.join("index")).unwrap();
    let w = manifest.waczs.iter_mut().find(|w| w.id == id).unwrap();
    edit(w);
    manifest.save().unwrap();
}

/// Point crawl `id` at the fixture itself: a file outside the home, whose
/// stored path is absolute, as a WACZ kept where it was found is.
fn stored_outside_the_home(home: &Path, id: &str) {
    edit_crawl(home, id, |w| {
        w.source = indice_lib::collections::Source::File(fixture("a.wacz"))
    });
}

async fn get(app: axum::Router, uri: &str) -> (StatusCode, HeaderMap, String) {
    let resp = app
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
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

async fn get_json(app: axum::Router, uri: &str) -> (StatusCode, serde_json::Value, String) {
    let (status, _, body) = get(app, uri).await;
    let json = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
    (status, json, body)
}

fn is_iso(v: &serde_json::Value) -> bool {
    v.as_str().is_some_and(|s| {
        let b = s.as_bytes();
        s.len() >= 11
            && b[..4].iter().all(u8::is_ascii_digit)
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b'T'
    })
}

fn has_null(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Null => true,
        serde_json::Value::Array(a) => a.iter().any(has_null),
        serde_json::Value::Object(o) => o.values().any(has_null),
        _ => false,
    }
}

#[tokio::test]
async fn a_crawl_answers_with_its_record() {
    let (tmp, coll) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let (status, json, _) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["id"], id.as_str());
    assert_eq!(json["url"], format!("http://indice.test/crawl/{id}"));
    assert_eq!(
        json["api_url"],
        format!("http://indice.test/api/crawls/{id}")
    );
    assert_eq!(json["collection"]["id"], coll.as_str());
    assert_eq!(
        json["collection"]["api_url"],
        format!("http://indice.test/api/collections/{coll}")
    );
    assert!(is_iso(&json["indexed"]), "indexed: {}", json["indexed"]);
    assert!(json["size_bytes"].is_u64());
    assert_eq!(json["sha256"].as_str().unwrap().len(), 64);
    let seeds = json["seed_pages"].as_array().expect("seed pages");
    assert!(!seeds.is_empty());
    for p in seeds {
        assert!(p["timestamp"].as_str().unwrap().ends_with('Z'), "{p}");
        assert!(p["replay_url"]
            .as_str()
            .unwrap()
            .starts_with("http://indice.test/crawl/"));
    }
    assert!(
        json["status_counts"]["200"].is_u64(),
        "{}",
        json["status_counts"]
    );
}

#[tokio::test]
async fn a_crawl_names_who_added_it_never_their_identity() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    edit_crawl(tmp.path(), &id, |w| {
        w.added_by = SubjectId::parse("curator@x.edu")
    });
    let (_, json, body) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(json["added_by"], "Carol Curator");
    assert!(!body.contains("curator@x.edu"), "{body}");
    assert!(!body.contains("mailto:"), "{body}");
}

#[tokio::test]
async fn an_unknown_curator_is_still_not_shown_by_identity() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    edit_crawl(tmp.path(), &id, |w| {
        w.added_by = SubjectId::parse("gone@x.edu")
    });
    let (status, json, body) =
        get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    // The roster's fallback for someone it doesn't list: the login's local
    // part, never the whole address.
    assert_eq!(json["added_by"], "gone");
    assert!(!body.contains("gone@x.edu"), "{body}");
}

#[tokio::test]
async fn a_local_crawl_shows_its_file_name_never_its_path() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let (_, json, body) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(json["source"]["kind"], "file");
    assert_eq!(json["source"]["file"], "a.wacz");
    assert!(!body.contains("archive/"), "{body}");

    stored_outside_the_home(tmp.path(), &id);
    let (_, json, body) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(json["source"]["file"], "a.wacz");
    assert!(!body.contains(FIXTURES), "{body}");
}

#[tokio::test]
async fn an_unknown_crawl_is_a_json_404() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    for uri in [
        "/api/crawls/nope".to_string(),
        format!("/api/crawls/{}", &id[..4]),
        format!("/api/crawls/{}", id.to_uppercase()),
    ] {
        let (status, json, body) = get_json(public_router(tmp.path()), &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(json["error"].is_string(), "{uri}: {body}");
    }
}

#[tokio::test]
async fn a_crawl_outside_any_collection_still_answers() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    edit_crawl(tmp.path(), &id, |w| {
        w.collection = indice_lib::collections::CollectionId::parse("no-such-collection").unwrap()
    });
    let (status, json, _) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("collection").is_none(), "{json}");
}

#[tokio::test]
async fn a_seed_page_that_cannot_replay_is_still_listed() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    edit_crawl(tmp.path(), &id, |w| {
        w.seed_pages.push(indice_lib::collections::SeedPage {
            url: "not a url".to_string(),
            title: Some("Unreplayable".to_string()),
            ts: "20240101000000".to_string(),
        })
    });
    let (status, json, _) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    let seed = json["seed_pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["url"] == "not a url")
        .expect("the unreplayable seed is listed");
    assert_eq!(seed["timestamp"], "2024-01-01T00:00:00Z");
    assert!(seed.get("replay_url").is_none(), "{seed}");
    // The page lists it too, unlinked.
    let (_, _, html) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
    assert!(
        html.contains("Unreplayable"),
        "the page drops the seed page"
    );
}

#[tokio::test]
async fn absent_fields_are_omitted_not_null() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let (_, json, _) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert!(json.is_object());
    assert!(!has_null(&json), "{json}");
}

#[tokio::test]
async fn a_server_lets_any_site_read_a_crawl() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let (_, headers, _) = get(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(headers["access-control-allow-origin"], "*");
}

#[tokio::test]
async fn a_workstation_does_not_let_other_sites_read_a_crawl() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let (status, headers, body) =
        get(workstation_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(headers.get("access-control-allow-origin").is_none());
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(json["url"]
        .as_str()
        .unwrap()
        .starts_with("http://localhost"));
}

/// The `<details>` element on `html` that lists every status code.
fn status_table(html: &str) -> &str {
    let start = html
        .find("<details class=\"status-codes\"")
        .expect("a status-code table");
    let end = start + html[start..].find("</details>").unwrap();
    &html[start..end]
}

#[tokio::test]
async fn the_crawl_page_and_its_json_agree() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    edit_crawl(tmp.path(), &id, |w| {
        w.added_by = SubjectId::parse("curator@x.edu")
    });
    let (_, json, _) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    let (status, _, html) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    for field in [
        &json["name"],
        &json["sha256"],
        &json["source"]["file"],
        &json["added_by"],
    ] {
        let v = field.as_str().unwrap();
        assert!(html.contains(v), "the page lacks {v}");
    }
    let table = status_table(&html);
    for code in json["status_counts"].as_object().unwrap().keys() {
        assert!(
            table.contains(&format!(">{code}<")),
            "status table lacks {code}"
        );
    }
    for p in json["seed_pages"].as_array().unwrap() {
        let shown = p["title"].as_str().unwrap_or(p["url"].as_str().unwrap());
        assert!(html.contains(shown), "the page lacks seed page {shown}");
    }
}

#[tokio::test]
async fn the_crawl_page_shows_a_file_name_never_a_path() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let (_, _, html) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
    assert!(html.contains("a.wacz"));
    assert!(!html.contains("archive/"), "the page shows the stored path");

    stored_outside_the_home(tmp.path(), &id);
    let (_, _, html) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
    assert!(html.contains("a.wacz"));
    assert!(!html.contains(FIXTURES), "the page shows the server path");
}

#[tokio::test]
async fn the_crawl_page_lists_every_status_code() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let codes = [403u16, 404, 410, 500, 503, 504];
    edit_crawl(tmp.path(), &id, |w| {
        w.status_counts = [(200u16, 100u64)]
            .into_iter()
            .chain(codes.iter().map(|&c| (c, 2)))
            .collect()
    });
    let (_, _, html) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
    let table = status_table(&html);
    for code in codes {
        assert!(
            table.contains(&format!(">{code}<")),
            "status table lacks {code}"
        );
    }
}

/// Give the collection `name` a curator and record `curator@x.edu` as having
/// created and last saved it.
fn curate(home: &Path, name: &str) {
    let mut manifest = Manifest::open(&home.join("index")).unwrap();
    let who = SubjectId::parse("curator@x.edu").unwrap();
    let fields = indice_lib::collections::CollectionFields {
        curator: Some("Dr. Finding Aid".to_string()),
        ..Default::default()
    };
    let id = manifest.apply_fields(name, &fields, "2026-11-30T00:00:00Z", Some(&who));
    let c = manifest
        .collections
        .iter_mut()
        .find(|c| c.id == id.as_str())
        .unwrap();
    c.created_by = Some(who);
    manifest.save().unwrap();
}

#[tokio::test]
async fn a_collection_answers_with_its_record_and_crawls() {
    let (tmp, coll) = home_with_collection();
    let (status, json, _) = get_json(
        public_router(tmp.path()),
        &format!("/api/collections/{coll}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["id"], coll.as_str());
    assert_eq!(json["name"], "Test Collection");
    assert_eq!(json["url"], format!("http://indice.test/collection/{coll}"));
    assert_eq!(json["crawl_count"], 2);
    assert!(json["total_size_bytes"].is_u64());
    let crawls = json["crawls"].as_array().unwrap();
    assert_eq!(crawls.len(), 2);
    let mut merged = std::collections::BTreeMap::<String, u64>::new();
    for c in crawls {
        let api = c["api_url"].as_str().unwrap();
        assert!(api.starts_with("http://indice.test/api/crawls/"), "{api}");
        let path = api.strip_prefix("http://indice.test").unwrap();
        let (_, crawl, _) = get_json(public_router(tmp.path()), path).await;
        for (code, n) in crawl["status_counts"].as_object().unwrap() {
            *merged.entry(code.clone()).or_default() += n.as_u64().unwrap();
        }
    }
    let counts: std::collections::BTreeMap<String, u64> =
        serde_json::from_value(json["status_counts"].clone()).unwrap();
    assert_eq!(counts, merged);
    assert!(is_iso(&json["capture_start"]) && is_iso(&json["capture_end"]));
    assert!(json["capture_start"].as_str() <= json["capture_end"].as_str());
    assert!(!has_null(&json), "{json}");
}

/// A collection's sites are the search page's Site facet for it: one bucket
/// per registrable domain, busiest first.
#[tokio::test]
async fn a_collection_lists_its_sites_as_search_counts_them() {
    let (tmp, coll) = home_with_collection();
    let (_, json, _) = get_json(
        public_router(tmp.path()),
        &format!("/api/collections/{coll}"),
    )
    .await;
    let (_, search, _) = get_json(
        public_router(tmp.path()),
        &format!("/api/search?q=collection:{coll}"),
    )
    .await;
    let facet = search["facets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["field"] == "site")
        .unwrap();
    assert_eq!(json["sites"], facet["buckets"], "{json}");
    let sites: Vec<&str> = json["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["value"].as_str().unwrap())
        .collect();
    assert!(sites.contains(&"arcgis.com"), "{sites:?}");
    assert!(sites.contains(&"github.com"), "{sites:?}");
    assert_eq!(json["sites_capped"], false);
}

#[tokio::test]
async fn a_collection_names_its_creator_never_their_identity() {
    let (tmp, coll) = home_with_collection();
    curate(tmp.path(), "Test Collection");
    let (_, json, body) = get_json(
        public_router(tmp.path()),
        &format!("/api/collections/{coll}"),
    )
    .await;
    assert_eq!(json["created_by"], "Carol Curator");
    assert_eq!(json["finding_aid"]["curator"], "Dr. Finding Aid");
    assert!(!body.contains("curator@x.edu"), "{body}");
}

#[tokio::test]
async fn an_empty_collection_answers() {
    let (tmp, _) = home_with_collection();
    curate(tmp.path(), "Empty Collection");
    let (status, json, _) = get_json(
        public_router(tmp.path()),
        "/api/collections/empty-collection",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["crawl_count"], 0);
    assert!(json.get("capture_start").is_none(), "{json}");
    assert!(json.get("status_counts").is_none(), "{json}");
    assert!(!has_null(&json), "{json}");
}

#[tokio::test]
async fn an_unknown_collection_is_a_json_404() {
    let (tmp, coll) = home_with_collection();
    for uri in [
        "/api/collections/nope".to_string(),
        format!("/api/collections/{}", &coll[..4]),
        format!("/api/collections/{}", coll.to_uppercase()),
    ] {
        let (status, json, body) = get_json(public_router(tmp.path()), &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(json["error"].is_string(), "{uri}: {body}");
    }
}

#[tokio::test]
async fn the_collection_page_and_its_json_agree() {
    let (tmp, coll) = home_with_collection();
    curate(tmp.path(), "Test Collection");
    let (_, json, _) = get_json(
        public_router(tmp.path()),
        &format!("/api/collections/{coll}"),
    )
    .await;
    let (status, _, html) = get(public_router(tmp.path()), &format!("/collection/{coll}")).await;
    assert_eq!(status, StatusCode::OK);
    for field in [
        &json["name"],
        &json["finding_aid"]["curator"],
        &json["created_by"],
    ] {
        let v = field.as_str().unwrap();
        assert!(html.contains(v), "the page lacks {v}");
    }
    for c in json["crawls"].as_array().unwrap() {
        let id = c["id"].as_str().unwrap();
        assert!(
            html.contains(&format!("/crawl/{id}")),
            "the page lacks crawl {id}"
        );
    }
    let table = status_table(&html);
    for code in json["status_counts"].as_object().unwrap().keys() {
        assert!(
            table.contains(&format!(">{code}<")),
            "status table lacks {code}"
        );
    }
}

#[tokio::test]
async fn the_collections_list_matches_the_homepage() {
    let (tmp, coll) = home_with_collection();
    let (status, json, _) = get_json(public_router(tmp.path()), "/api/collections").await;
    assert_eq!(status, StatusCode::OK);
    let list = json["collections"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    let c = &list[0];
    assert_eq!(c["id"], coll.as_str());
    assert_eq!(c["crawl_count"], 2);
    assert_eq!(c["has_local"], true);
    assert_eq!(c["has_remote"], false);
    assert_eq!(
        c["api_url"],
        format!("http://indice.test/api/collections/{coll}")
    );
    assert!(is_iso(&c["capture_start"]) && is_iso(&c["capture_end"]));
    assert!(!has_null(&json), "{json}");
    let (_, headers, html) = get(public_router(tmp.path()), "/").await;
    assert!(html.contains(c["name"].as_str().unwrap()));
    assert!(html.contains(&format!("/collection/{coll}")));
    let (_, headers_api, _) = get(public_router(tmp.path()), "/api/collections").await;
    assert_eq!(headers_api["access-control-allow-origin"], "*");
    assert!(headers.get("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn listing_collections_does_not_open_the_create_route() {
    let (tmp, _) = home_with_collection();
    let resp = public_router(tmp.path())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/collections")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("name=Sneaky"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let (status, _, _) = get(public_router(tmp.path()), "/api/collections").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn the_instance_describes_itself() {
    let (tmp, _) = home_with_collection();
    for uri in ["/api/", "/api"] {
        let (status, json, _) = get_json(public_router(tmp.path()), uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(json["name"], "indice");
        assert_eq!(json["api_version"], 1);
        assert_eq!(
            json["capabilities"],
            serde_json::json!(["search", "resolve", "memento", "mcp"])
        );
        assert_eq!(json["indice_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(json["collection_count"], 1);
        assert_eq!(json["crawl_count"], 2);
        assert_eq!(json["base_url"], "http://indice.test");
        assert_eq!(
            json["endpoints"]["collections"],
            "http://indice.test/api/collections"
        );
        assert_eq!(json["endpoints"]["search"], "http://indice.test/api/search");
        assert!(!has_null(&json), "{json}");
    }
    let (_, headers, _) = get(public_router(tmp.path()), "/api/").await;
    assert_eq!(headers["access-control-allow-origin"], "*");
}

/// A Browsertrix or Archive-It crawl's record and page name its host, its
/// archived item and the resource, as the page always has, and nothing else
/// the import stored: not the org, the Browsertrix collection, the resource
/// hash, or the Archive-It collection id.
#[tokio::test]
async fn an_imported_crawl_shows_nothing_its_page_hides() {
    use indice_lib::collections::{ArchiveItRef, BrowsertrixRef, Source};
    let hidden = ["ORG-SECRET", "BTCOLL-SECRET", "HASH-SECRET", "98765"];
    for source in [
        Source::Browsertrix {
            host: "https://bx.example.org".to_string(),
            org: "ORG-SECRET".to_string(),
            item: "ITEM-1".to_string(),
            resource: "crawl.wacz".to_string(),
        },
        Source::BrowsertrixPublic {
            host: "https://bx.example.org".to_string(),
            org: "ORG-SECRET".to_string(),
            collection: "BTCOLL-SECRET".to_string(),
            resource: "crawl.wacz".to_string(),
        },
    ] {
        let (tmp, coll) = home_with_collection();
        let id = a_wacz_id(tmp.path());
        edit_crawl(tmp.path(), &id, |w| {
            w.source = source;
            w.browsertrix = Some(BrowsertrixRef {
                host: "https://bx.example.org".to_string(),
                item_id: "ITEM-1".to_string(),
                resource_hash: "sha256:HASH-SECRET".to_string(),
                review_status: Some(2),
            });
            w.archive_it = Some(ArchiveItRef {
                host: "https://partner.archive-it.org".to_string(),
                collection_id: 98765,
                crawl_id: 4242,
                warc_count: 3,
                collection_title: "Partner Collection".to_string(),
            });
        });
        let (status, json, crawl) =
            get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["source"]["host"], "bx.example.org");
        assert_eq!(json["source"]["file"], "crawl.wacz");
        assert_eq!(json["provenance"]["browsertrix"]["item_id"], "ITEM-1");
        assert_eq!(json["provenance"]["archive_it"]["crawl_id"], 4242);
        let (_, _, collection) = get(
            public_router(tmp.path()),
            &format!("/api/collections/{coll}"),
        )
        .await;
        let (_, _, page) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
        for body in [&crawl, &collection, &page] {
            for secret in hidden {
                assert!(!body.contains(secret), "{secret} shown: {body}");
            }
        }
    }
}

#[tokio::test]
async fn a_browsertrix_host_reads_the_same_on_the_page_and_in_the_json() {
    use indice_lib::collections::{BrowsertrixRef, Source};
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    // As a curator may type it: with a trailing slash, or a path.
    edit_crawl(tmp.path(), &id, |w| {
        w.source = Source::Browsertrix {
            host: "https://bx.example.org/app/".to_string(),
            org: "org".to_string(),
            item: "item".to_string(),
            resource: "crawl.wacz".to_string(),
        };
        w.browsertrix = Some(BrowsertrixRef {
            host: "https://bx.example.org/".to_string(),
            item_id: "item".to_string(),
            resource_hash: String::new(),
            review_status: None,
        });
    });
    let (_, json, _) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(json["source"]["host"], "bx.example.org");
    assert_eq!(json["provenance"]["browsertrix"]["host"], "bx.example.org");
    let (_, _, page) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
    assert!(page.contains("Browsertrix (bx.example.org), file crawl.wacz"));
    assert!(!page.contains("bx.example.org/"), "{page}");
}

#[tokio::test]
async fn a_url_source_is_shown_without_its_secrets() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    edit_crawl(tmp.path(), &id, |w| {
        w.source = indice_lib::collections::Source::Url(
            "https://key:PASS-SECRET@s3.example.org/b/w.wacz?X-Amz-Signature=SIG-SECRET"
                .to_string(),
        )
    });
    let (_, json, crawl) = get_json(public_router(tmp.path()), &format!("/api/crawls/{id}")).await;
    assert_eq!(json["source"]["url"], "https://s3.example.org/b/w.wacz");
    let (_, _, page) = get(public_router(tmp.path()), &format!("/crawl/{id}")).await;
    assert!(page.contains("Read from https://s3.example.org/b/w.wacz"));
    for body in [&crawl, &page] {
        for secret in ["PASS-SECRET", "SIG-SECRET"] {
            assert!(!body.contains(secret), "{secret} shown: {body}");
        }
    }
}

#[tokio::test]
async fn a_drafted_finding_aid_names_its_reviewer_never_their_identity() {
    let (tmp, coll) = home_with_collection();
    let mut manifest = Manifest::open(&tmp.path().join("index")).unwrap();
    // As a curator's save of a model's draft records it.
    let fields = indice_lib::collections::CollectionFields {
        description: Some("A drafted description.".to_string()),
        drafted: Some(indice_lib::collections::Drafted {
            model: "a-model".to_string(),
            service: "a-service".to_string(),
            fields: vec!["description".to_string()],
            at: "2026-11-30T00:00:00Z".to_string(),
        }),
        ..Default::default()
    };
    let who = SubjectId::parse("curator@x.edu").unwrap();
    manifest.apply_fields(
        "Test Collection",
        &fields,
        "2026-11-30T00:00:00Z",
        Some(&who),
    );
    manifest.save().unwrap();
    let (_, json, body) = get_json(
        public_router(tmp.path()),
        &format!("/api/collections/{coll}"),
    )
    .await;
    assert_eq!(json["drafted"]["model"], "a-model");
    assert_eq!(json["drafted"]["reviewed_by"], "Carol Curator");
    assert!(!body.contains("curator@x.edu"), "{body}");
}

#[tokio::test]
async fn a_failure_is_json_and_names_nothing_on_the_server() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let app = public_router(tmp.path());
    std::fs::write(tmp.path().join("index/waczs.json"), "not json").unwrap();
    let home = tmp.path().to_string_lossy().into_owned();
    for uri in [
        "/api/".to_string(),
        "/api/collections".to_string(),
        "/api/collections/test-collection".to_string(),
        format!("/api/crawls/{id}"),
    ] {
        let (status, headers, body) = get(app.clone(), &uri).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["error"], "internal error", "{uri}");
        assert!(headers.contains_key("access-control-allow-origin"), "{uri}");
        assert!(!body.contains(&home) && !body.contains("waczs"), "{body}");
    }
}

#[tokio::test]
async fn an_api_path_no_route_matches_is_still_json() {
    let (tmp, _) = home_with_collection();
    for uri in ["/api/crawls/%FF", "/api/collections/", "/api/nothing-here"] {
        let (status, headers, body) = get(public_router(tmp.path()), uri).await;
        assert!(status.is_client_error(), "{uri}: {status}");
        let json: serde_json::Value =
            serde_json::from_str(&body).unwrap_or_else(|_| panic!("{uri}: {body}"));
        assert!(json["error"].is_string(), "{uri}: {body}");
        assert!(headers.contains_key("access-control-allow-origin"), "{uri}");
    }
}

/// The page `a.wacz` holds, as the crawler recorded it. Its seed,
/// `https://arcg.is/1zLCSC4`, redirected here.
const STORY: &str = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";

/// `home_with_collection`, plus a copy of `a.wacz` in a second collection: two
/// crawls holding a capture of [`STORY`].
fn home_with_two_captures() -> tempfile::TempDir {
    let (tmp, _) = home_with_collection();
    let copy = tempfile::TempDir::new().unwrap();
    let other = copy.path().join("a-copy.wacz");
    std::fs::copy(fixture("a.wacz"), &other).unwrap();
    indice_lib::index::index_path(&other, tmp.path(), None, "Other Collection").unwrap();
    tmp
}

fn resolve_uri(url: &str, extra: &str) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    q.append_pair("url", url);
    format!("/api/resolve?{}{extra}", q.finish())
}

#[tokio::test]
async fn a_url_resolves_to_its_captures_in_every_crawl() {
    let tmp = home_with_two_captures();
    let (status, json, _) = get_json(public_router(tmp.path()), &resolve_uri(STORY, "")).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["url"], STORY);
    assert_eq!(json["total"], 2);
    let captures = json["captures"].as_array().unwrap();
    assert_eq!(captures.len(), 2);
    let mut collections = Vec::new();
    for c in captures {
        assert_eq!(c["url"], STORY);
        assert!(is_iso(&c["timestamp"]), "{c}");
        assert_eq!(c["status"], 200);
        let replay = c["replay_url"].as_str().unwrap();
        assert!(replay.starts_with("http://indice.test/crawl/"), "{replay}");
        for key in ["crawl", "collection"] {
            let api = c[key]["api_url"].as_str().unwrap();
            let path = api.strip_prefix("http://indice.test").unwrap();
            let (status, record, _) = get_json(public_router(tmp.path()), path).await;
            assert_eq!(status, StatusCode::OK, "{api}");
            assert_eq!(record["id"], c[key]["id"]);
            assert!(c[key]["url"]
                .as_str()
                .unwrap()
                .starts_with("http://indice.test/"));
        }
        collections.push(c["collection"]["name"].as_str().unwrap().to_string());
    }
    collections.sort();
    assert_eq!(collections, ["Other Collection", "Test Collection"]);
    assert!(!has_null(&json), "{json}");
}

#[tokio::test]
async fn a_datetime_in_each_form_is_accepted() {
    let tmp = home_with_two_captures();
    for dt in [
        "2026-06-09T21:34:07Z",
        "2026-06-09",
        "20260609213407",
        "2026",
    ] {
        let (status, json, _) = get_json(
            public_router(tmp.path()),
            &resolve_uri(STORY, &format!("&datetime={dt}")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dt}: {json}");
        assert_eq!(json["total"], 2, "{dt}");
    }
}

#[tokio::test]
async fn a_url_with_no_captures_is_an_empty_list() {
    let tmp = home_with_two_captures();
    let http = STORY.replacen("https://", "http://", 1);
    for url in ["https://nothing.example/", http.as_str()] {
        let (status, json, _) = get_json(public_router(tmp.path()), &resolve_uri(url, "")).await;
        assert_eq!(status, StatusCode::OK, "{url}");
        assert_eq!(json["url"], url);
        assert_eq!(json["total"], 0, "{url}");
        assert_eq!(json["captures"], serde_json::json!([]), "{url}");
    }
}

#[tokio::test]
async fn resolve_needs_a_url_and_a_real_datetime() {
    let tmp = home_with_two_captures();
    let story = resolve_uri(STORY, "");
    for uri in [
        "/api/resolve".to_string(),
        "/api/resolve?url=".to_string(),
        format!("{story}&datetime=2025-13-01"),
        format!("{story}&datetime=99999999999999"),
        format!("{story}&datetime=soon"),
        format!("{story}&limit=many"),
    ] {
        let (status, headers, body) = get(public_router(tmp.path()), &uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(json["error"].is_string(), "{uri}: {body}");
        assert!(headers.contains_key("access-control-allow-origin"), "{uri}");
    }
}

#[tokio::test]
async fn resolve_limits_but_counts_everything() {
    let tmp = home_with_two_captures();
    let (_, json, _) = get_json(public_router(tmp.path()), &resolve_uri(STORY, "&limit=1")).await;
    assert_eq!(json["total"], 2);
    assert_eq!(json["captures"].as_array().unwrap().len(), 1);
    let (status, json, _) = get_json(
        public_router(tmp.path()),
        &resolve_uri(STORY, "&limit=5000"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["captures"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn the_instance_lists_resolve() {
    let (tmp, _) = home_with_collection();
    let (_, json, _) = get_json(public_router(tmp.path()), "/api/").await;
    assert_eq!(
        json["endpoints"]["resolve"],
        "http://indice.test/api/resolve"
    );
}

#[tokio::test]
async fn a_server_lets_any_site_resolve_a_url() {
    let tmp = home_with_two_captures();
    let uri = resolve_uri(STORY, "");
    let (_, headers, _) = get(public_router(tmp.path()), &uri).await;
    assert_eq!(headers["access-control-allow-origin"], "*");
    let (status, headers, _) = get(workstation_router(tmp.path()), &uri).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers.contains_key("access-control-allow-origin"));
}

#[tokio::test]
async fn a_capture_whose_crawl_is_gone_is_not_counted() {
    let tmp = home_with_two_captures();
    // The index still holds the copy's pages; the manifest no longer lists it.
    let mut manifest = Manifest::open(&tmp.path().join("index")).unwrap();
    manifest
        .waczs
        .retain(|w| !w.source.location().ends_with("a-copy.wacz"));
    manifest.save().unwrap();
    let (status, json, _) = get_json(public_router(tmp.path()), &resolve_uri(STORY, "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["total"], 1, "{json}");
    assert_eq!(json["captures"][0]["collection"]["name"], "Test Collection");
}

/// Add a page document for `url` to crawl `id`, as ingest would for a page the
/// fixtures don't hold.
fn index_extra_page(home: &Path, id: &str, url: &str) {
    let mut idx = indice_lib::search::SearchIndex::open(&home.join("index/full_text")).unwrap();
    idx.index_page(&indice_lib::search::Page {
        url,
        timestamp: "20240101000000",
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

#[tokio::test]
async fn a_url_holding_plus_and_percent_is_matched_once_encoded() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    let stored = "https://ex.test/s?q=a+b&r=%20c#top";
    index_extra_page(tmp.path(), &id, stored);
    let (_, json, _) = get_json(public_router(tmp.path()), &resolve_uri(stored, "")).await;
    assert_eq!(json["total"], 1, "{json}");
    assert_eq!(json["captures"][0]["url"], stored);
    // Sent raw, `+` reads as a space and `%20` as one, so it is another URL.
    let (_, json, _) = get_json(
        public_router(tmp.path()),
        "/api/resolve?url=https://ex.test/s?q=a+b",
    )
    .await;
    assert_eq!(json["total"], 0, "{json}");
}

#[tokio::test]
async fn a_capture_replay_cannot_open_is_listed_without_a_replay_url() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    index_extra_page(tmp.path(), &id, "ftp://ex.test/file.pdf");
    let (_, json, _) = get_json(
        public_router(tmp.path()),
        &resolve_uri("ftp://ex.test/file.pdf", ""),
    )
    .await;
    assert_eq!(json["total"], 1, "{json}");
    assert!(json["captures"][0].get("replay_url").is_none(), "{json}");
    assert!(!has_null(&json), "{json}");
}

// ── replay_url on search results ──────────────────────────────────────────────

fn search_uri(q: &str) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    s.append_pair("q", q);
    format!("/api/search?{}", s.finish())
}

/// Write to a home's search index and commit, as ingest or a note would.
fn with_index(home: &Path, write: impl FnOnce(&mut indice_lib::search::SearchIndex)) {
    let mut idx = indice_lib::search::SearchIndex::open(&home.join("index/full_text")).unwrap();
    write(&mut idx);
    idx.commit().unwrap();
}

/// The one result `/api/search` gives for `q`.
async fn only_result(home: &Path, q: &str) -> serde_json::Value {
    let (status, json, _) = get_json(public_router(home), &search_uri(q)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["total"], 1, "{json}");
    json["results"][0].clone()
}

#[tokio::test]
async fn a_search_result_carries_the_address_that_replays_it() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    index_extra_page(tmp.path(), &id, "https://ex.test/page");
    let hit = only_result(tmp.path(), "extra").await;
    let replay = hit["replay_url"].as_str().unwrap();
    assert_eq!(
        replay,
        format!("http://indice.test/crawl/{id}/20240101000000/https://ex.test/page")
    );
    // The address names a capture the crawl holds: its replay page says
    // which, as a memento.
    let path = replay.strip_prefix("http://indice.test").unwrap();
    let (status, headers, _) = get(replaying_router(tmp.path()), path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["memento-datetime"], "Mon, 01 Jan 2024 00:00:00 GMT");
}

#[tokio::test]
async fn a_search_result_replay_cannot_open_has_no_replay_url() {
    let (tmp, _) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    index_extra_page(tmp.path(), &id, "ftp://ex.test/file.pdf");
    let hit = only_result(tmp.path(), "extra").await;
    assert!(hit["replay_url"].is_null(), "{hit}");
}

/// A note has no crawl: its page opens in collection replay, on the note, as
/// the search page links it.
#[tokio::test]
async fn a_note_in_search_results_replays_in_its_collection() {
    let (tmp, coll) = home_with_collection();
    with_index(tmp.path(), |idx| {
        idx.index_annotation(
            "note-1",
            &coll,
            STORY,
            "20240101000000",
            "Carol",
            "zygomorphic",
        )
        .unwrap();
    });
    let hit = only_result(tmp.path(), "zygomorphic").await;
    assert_eq!(hit["doc_type"], "annotation");
    assert_eq!(
        hit["replay_url"],
        format!("http://indice.test/collection/{coll}/20240101000000/{STORY}#note=note-1")
    );
}

/// A crawl's own record is the crawl, not a capture: there is no one page to
/// replay.
#[tokio::test]
async fn a_crawl_record_in_search_results_has_no_replay_url() {
    let (tmp, coll) = home_with_collection();
    let id = a_wacz_id(tmp.path());
    with_index(tmp.path(), |idx| {
        idx.index_collection(&id, "a", &coll, "quincunxial")
            .unwrap();
    });
    let hit = only_result(tmp.path(), "quincunxial").await;
    assert_eq!(hit["doc_type"], "collection");
    assert!(hit["replay_url"].is_null(), "{hit}");
}
