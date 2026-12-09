//! Integration tests for the web-archive.txt descriptor at
//! `/.well-known/web-archive.txt`, built from `config.yaml`'s `web_archive:`
//! section, the manifest and the instance's origin.

use indice_lib::server::{Access, ReplayOrigin, ServerConfig};
use std::path::Path;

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
