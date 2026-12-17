//! `indice index` given a multi-WACZ `collection.json`: it indexes every WACZ
//! the package lists, one crawl each. The WACZs are served from an in-process
//! server that answers Range (tower-http `ServeDir`), so they are streamed as
//! any WACZ URL is.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

fn fixture(name: &str) -> PathBuf {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../indice-lib/tests/fixtures"
    ))
    .join(name)
}

/// Serve `dir` on an ephemeral port for the life of the test process; returns
/// its base URL.
fn serve(dir: &Path) -> String {
    let dir = dir.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(format!("http://{}", listener.local_addr().unwrap()))
                .unwrap();
            let app =
                axum::Router::new().fallback_service(tower_http::services::ServeDir::new(dir));
            axum::serve(listener, app).await.unwrap();
        });
    });
    rx.recv().unwrap()
}

/// Write `json` as `<dir>/collection.json`, with each fixture copied to
/// `<dir>/data/`.
fn package(dir: &Path, json: &str, fixtures: &[&str]) -> PathBuf {
    std::fs::create_dir_all(dir.join("data")).unwrap();
    for f in fixtures {
        std::fs::copy(fixture(f), dir.join("data").join(f)).unwrap();
    }
    let pkg = dir.join("collection.json");
    std::fs::write(&pkg, json).unwrap();
    pkg
}

fn index(location: &str, home: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_indice"))
        .args(["index", location, "--collection", "EPA"])
        .arg("--home")
        .arg(home)
        .output()
        .unwrap()
}

/// Each manifest entry's source, sorted.
fn sources(home: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(home.join("index/waczs.json")).unwrap();
    let entries: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    let mut out: Vec<String> = entries
        .iter()
        .map(|e| e["source"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn indexes_every_wacz_a_collection_json_lists() {
    let site = TempDir::new().unwrap();
    let pkg_dir = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let base = serve(site.path());
    // The WACZs are on the (loopback) host and streamed from it; the package
    // listing them is local, so the operator chose those addresses. Fields
    // indice ignores are present too.
    package(site.path(), "{}", &["simple.wacz", "a.wacz"]);
    let pkg = package(
        pkg_dir.path(),
        &format!(
            r#"{{"profile":"multi-wacz-package","title":"EPA","resources":[
            {{"name":"simple.wacz","path":"{base}/data/simple.wacz","hash":"sha256:00","bytes":1}},
            {{"name":"a.wacz","path":"{base}/data/a.wacz"}}]}}"#
        ),
        &[],
    );

    let out = index(pkg.to_str().unwrap(), home.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let want = [
        format!("{base}/data/a.wacz"),
        format!("{base}/data/simple.wacz"),
    ];
    assert_eq!(sources(home.path()), want);

    // A rerun resumes: both are already indexed, so both are skipped without
    // being fetched. With the WACZs gone from the host, any fetch would 404.
    std::fs::remove_dir_all(site.path().join("data")).unwrap();
    let out = index(pkg.to_str().unwrap(), home.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(sources(home.path()), want);
}

#[test]
fn a_remote_collection_json_may_list_wacz_on_its_own_host() {
    // The operator chose the package's host, so its WACZs there are fetched as
    // the package was: here, from this machine.
    let site = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    package(
        site.path(),
        r#"{"resources":[{"path":"data/simple.wacz"}]}"#,
        &["simple.wacz"],
    );
    let base = serve(site.path());

    let out = index(&format!("{base}/collection.json"), home.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(sources(home.path()), [format!("{base}/data/simple.wacz")]);
}

#[test]
fn a_remote_collection_json_may_list_other_hosts_only_if_public() {
    // A WACZ on another host is the publisher's choice, so one on this
    // machine is refused, though the package itself was fetched from here.
    let pkg_site = TempDir::new().unwrap();
    let wacz_site = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    package(wacz_site.path(), "{}", &["simple.wacz"]);
    let other = serve(wacz_site.path());
    package(
        pkg_site.path(),
        &format!(r#"{{"resources":[{{"path":"{other}/data/simple.wacz"}}]}}"#),
        &[],
    );
    let base = serve(pkg_site.path());

    let out = index(&format!("{base}/collection.json"), home.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("refusing to fetch"), "{stderr}");
    assert!(!home.path().join("index/waczs.json").exists());
}

#[test]
fn the_log_leaves_out_signatures() {
    // A presigned package URL, listing a presigned WACZ: neither signature is
    // logged. (`ServeDir` ignores the query.)
    let site = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    package(
        site.path(),
        r#"{"resources":[{"path":"data/simple.wacz?sig=waczsecret"}]}"#,
        &["simple.wacz"],
    );
    let base = serve(site.path());

    let out = index(
        &format!("{base}/collection.json?sig=pkgsecret"),
        home.path(),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("collection.json lists 1 WACZs"), "{stderr}");
    assert!(!stderr.contains("secret"), "{stderr}");
}

#[test]
fn indexes_a_local_collection_json_against_its_directory() {
    let pkg_dir = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let pkg = package(
        pkg_dir.path(),
        r#"{"resources":[{"path":"data/simple.wacz"}]}"#,
        &["simple.wacz"],
    );

    let out = index(pkg.to_str().unwrap(), home.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(sources(home.path()).len(), 1);
}

#[test]
fn a_collection_json_without_resources_fails_before_indexing() {
    let pkg_dir = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let pkg = package(pkg_dir.path(), r#"{"title":"x"}"#, &[]);

    let out = index(pkg.to_str().unwrap(), home.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("reading collection.json"), "{stderr}");
    assert!(!home.path().join("index/waczs.json").exists());
}
