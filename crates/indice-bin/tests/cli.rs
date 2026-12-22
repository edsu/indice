//! CLI-surface tests that spawn the built `indice` binary (Cargo exposes its
//! path as `CARGO_BIN_EXE_indice`).

use std::process::Command;

/// `index` requires `--collection`: every crawl belongs to a collection, so a
/// bare `index <wacz>` must fail with guidance (exit 2), not invent a singleton.
#[test]
fn index_requires_a_collection() {
    let tmp = tempfile::TempDir::new().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_indice"))
        .args(["index", "some.wacz"])
        .arg("--home")
        .arg(tmp.path())
        .output()
        .unwrap();

    assert!(!out.status.success(), "bare index should fail");
    assert_eq!(out.status.code(), Some(2), "exit code 2 for a usage error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--collection"),
        "stderr should tell the user to pass --collection: {stderr}"
    );
}

/// `search-url` reads the CDX from each crawl's *local* WACZ; a remote-sourced
/// crawl (Browsertrix / URL) has no local file, so it must be skipped — not
/// `unwrap()`ed into a panic (regression for the `Source::resolve()` None case).
#[test]
fn search_url_skips_remote_sources_without_panicking() {
    let tmp = tempfile::TempDir::new().unwrap();
    let index_dir = tmp.path().join("index");
    std::fs::create_dir_all(&index_dir).unwrap();
    // A manifest whose only crawl is a remote Browsertrix source (no local file).
    std::fs::write(
        index_dir.join("waczs.json"),
        r#"[{"id":"x","collection":"c","source":"browsertrix|https://app.browsertrix.com|org|item|res.wacz","name":"Remote crawl","date_indexed":"2026-01-01","file_size":0,"sha256":""}]"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_indice"))
        .args(["search-url", "https://example.com/"])
        .arg("--home")
        .arg(tmp.path())
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "search-url must not panic on a remote source; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("skipping remote"),
        "should note the skipped remote crawl; got: {combined}"
    );
}

/// `indice health` exits non-zero when the server is unreachable — the signal a
/// container HEALTHCHECK / compose healthcheck relies on. (The success path is
/// covered by the `/health` route's integration test.)
#[test]
fn health_fails_on_unreachable_server() {
    let out = Command::new(env!("CARGO_BIN_EXE_indice"))
        .args(["health", "--url", "http://127.0.0.1:59997/health"])
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "health should fail when nothing is listening"
    );
}

/// With web-archive.txt off, `indice config` prints the section to paste in,
/// with a new id: the server's startup log names what is missing in one line
/// and points here, since a log line can't span lines.
#[test]
fn config_offers_the_web_archive_section() {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("config.yaml"), "site:\n  name: Test\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_indice"))
        .arg("config")
        .arg("--home")
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("off  ->  missing"), "{stdout}");
    let section = stdout
        .split_once("\nweb_archive:\n")
        .map(|(_, s)| format!("web_archive:\n{s}"))
        .unwrap_or_else(|| panic!("no section: {stdout}"));
    assert!(section.contains("  id: "), "{section}");
    // Pasted in as printed, it publishes.
    std::fs::write(
        tmp.path().join("config.yaml"),
        format!("site:\n  name: Test\n{section}"),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_indice"))
        .arg("config")
        .arg("--home")
        .arg(tmp.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("web_archive:              served"),
        "{stdout}"
    );
}

/// `collection set --replay-search-all true|false` turns the collection's
/// "search every file when replaying" setting on and off, and leaving the
/// option out leaves it as it was.
#[test]
fn collection_set_turns_search_every_file_on_and_off() {
    let tmp = tempfile::TempDir::new().unwrap();
    let set = |extra: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_indice"))
            .args(["collection", "set", "Demo"])
            .args(extra)
            .arg("--home")
            .arg(tmp.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let readme = tmp.path().join("collections/demo/README.md");
        std::fs::read_to_string(readme).unwrap()
    };
    assert!(set(&["--replay-search-all", "true"]).contains("replay_search_all: true"));
    assert!(set(&["--rights", "CC0"]).contains("replay_search_all: true"));
    assert!(!set(&["--replay-search-all", "false"]).contains("replay_search_all"));
}
