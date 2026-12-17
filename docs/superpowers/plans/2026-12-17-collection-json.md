# collection.json on the command line: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `indice index <something>.json --collection C` indexes every WACZ a multi-WACZ package lists, one crawl per WACZ, streamed or (with `--download`) downloaded.

**Architecture:** A new `indice_lib::multi_wacz` module recognises a package location, fetches it with a size cap, and resolves each `resources[].path` against it into ordinary WACZ locations. The CLI's `index` command expands packages in its `locations` list before the existing per-location loop, so streaming, `--download`, `--force` and skip-if-indexed are untouched.

**Tech Stack:** Rust, serde/serde_json, `url::Url::join`, `http_range::get_reader`, axum + tower-http `ServeDir` for the end-to-end test.

**Spec:** `docs/superpowers/specs/2026-12-17-collection-json-design.md`

## Global Constraints

- A location is a package when its path ends in `.json`, ignoring any query string (and fragment), case-insensitively.
- Only `resources[].path` is required; `profile`, `title`, `name`, `hash`, `bytes` are ignored.
- A remote JSON may only expand to `http(s)` URLs. A local JSON resolves against its own directory.
- The JSON is read with a 16 MiB cap.
- Any package error happens before anything is indexed, and names the package.
- CLI only: no change to the server, management API or MCP.
- No commits without Ed's go-ahead (show diff and message first). No new lint suppressions. Docs describe how indice works now; DESIGN cites tests.

## Review Focus

1. A URL that returns an HTML page or other non-JSON with a 200: an error naming the URL, before indexing (unit test in Task 1).
2. Absolute, presigned entries (`https://files/a.wacz?sig=1`) are kept byte for byte, query included (unit test in Task 1).
3. A path with spaces or non-ASCII characters resolves to a percent-encoded URL that the host will serve (unit test in Task 1).
4. A rerun after an interruption skips the WACZs already indexed and indexes the rest (end-to-end test in Task 2).
5. A package that redirects (e.g. a CDN 302): relative paths resolve against the URL as given, not the redirect target, because `get_reader` doesn't expose the final URL. Not tested; the reviewer should judge whether that's acceptable for data.source.coop.

---

### Task 1: `multi_wacz` module

**Files:**
- Create: `crates/indice-lib/src/multi_wacz.rs` (unit tests in-module)
- Modify: `crates/indice-lib/src/lib.rs` (add `pub mod multi_wacz;`)

**Interfaces:**
- Produces:
  - `pub const MAX_PACKAGE_BYTES: u64 = 16 * 1024 * 1024;`
  - `pub fn is_package(location: &str) -> bool`
  - `pub enum Base { Url(url::Url), Dir(std::path::PathBuf) }`
  - `pub fn resolve(json: &[u8], base: &Base) -> anyhow::Result<Vec<String>>`
  - `pub fn expand(location: &str) -> anyhow::Result<Vec<String>>`
  - `fn read_capped(r: impl std::io::Read, cap: u64) -> anyhow::Result<Vec<u8>>` (private)

- [ ] **Step 1: Write the failing tests** in `multi_wacz.rs`'s `#[cfg(test)] mod tests`:

```rust
#[test]
fn a_json_path_is_a_package_whatever_its_query() {
    assert!(is_package("https://x.test/collection.json"));
    assert!(is_package("https://x.test/collection.json?sig=1"));
    assert!(is_package("https://x.test/c.JSON#top"));
    assert!(is_package("pkg/collection.json"));
    assert!(!is_package("https://x.test/a.wacz"));
    assert!(!is_package("https://x.test/a.wacz?name=x.json"));
    assert!(!is_package("a.wacz"));
    assert!(!is_package("browsertrix|h|o|i|r.json"));
}

fn url(s: &str) -> Base { Base::Url(url::Url::parse(s).unwrap()) }

#[test]
fn remote_paths_resolve_against_the_package_url() {
    let json = br#"{"profile":"multi-wacz-package","resources":[
        {"name":"a","path":"collection/data/a.wacz","hash":"sha256:00","bytes":1},
        {"path":"../b.wacz"},
        {"path":"/root/c.wacz"},
        {"path":"https://files.test/d.wacz?sig=1&x=2"},
        {"path":"data/e fé.wacz"}]}"#;
    let got = resolve(json, &url("https://h.test/epa/collection.json")).unwrap();
    assert_eq!(got, [
        "https://h.test/epa/collection/data/a.wacz",
        "https://h.test/b.wacz",
        "https://h.test/root/c.wacz",
        "https://files.test/d.wacz?sig=1&x=2",
        "https://h.test/epa/data/e%20f%C3%A9.wacz",
    ]);
}

#[test]
fn a_remote_package_cannot_point_at_local_files() {
    for p in ["file:///etc/passwd", "ftp://h.test/a.wacz"] {
        let json = format!(r#"{{"resources":[{{"path":"{p}"}}]}}"#);
        let err = resolve(json.as_bytes(), &url("https://h.test/c.json")).unwrap_err();
        assert!(format!("{err:#}").contains(p), "{err:#}");
    }
}

#[test]
fn local_paths_resolve_against_the_package_directory() {
    let json = br#"{"resources":[{"path":"data/a.wacz"},{"path":"/abs/b.wacz"},
        {"path":"https://files.test/c.wacz"}]}"#;
    let got = resolve(json, &Base::Dir("/pkg".into())).unwrap();
    assert_eq!(got, ["/pkg/data/a.wacz", "/abs/b.wacz", "https://files.test/c.wacz"]);
}

#[test]
fn a_file_that_is_not_a_package_is_refused() {
    let base = url("https://h.test/c.json");
    for bad in [&b"<html>Not found</html>"[..], br#"{"title":"x"}"#,
                br#"{"resources":[]}"#, br#"{"resources":[{"name":"a"}]}"#,
                br#"{"resources":[{"path":""}]}"#] {
        assert!(resolve(bad, &base).is_err(), "{}", String::from_utf8_lossy(bad));
    }
}

#[test]
fn reading_stops_past_the_cap() {
    assert_eq!(read_capped(&b"12345"[..], 5).unwrap(), b"12345");
    assert!(read_capped(&b"123456"[..], 5).is_err());
}

#[test]
fn expand_reads_a_local_package_and_names_it_on_error() {
    let dir = tempfile::TempDir::new().unwrap();
    let pkg = dir.path().join("collection.json");
    std::fs::write(&pkg, br#"{"resources":[{"path":"a.wacz"}]}"#).unwrap();
    assert_eq!(expand(pkg.to_str().unwrap()).unwrap(),
               [dir.path().join("a.wacz").to_string_lossy()]);
    std::fs::write(&pkg, b"{}").unwrap();
    let err = expand(pkg.to_str().unwrap()).unwrap_err();
    assert!(format!("{err:#}").contains("collection.json"), "{err:#}");
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p indice-lib --lib multi_wacz`
Expected: compile errors (module items don't exist yet).

- [ ] **Step 3: Implement** in `multi_wacz.rs`, module doc saying what a package is and that it's CLI-only.
  - `is_package`: classify with `crate::collections::Source::parse`; `Url` → `url::Url::parse` and test `path()`; `File` → `Path::extension` eq-ignore-ascii-case `json`; Browsertrix → false.
  - `resolve`: deserialize into private `#[derive(Deserialize)] struct Package { resources: Vec<Resource> }` / `struct Resource { path: String }` (unknown fields ignored, so `hash`/`bytes` pass). Error on an empty `resources` ("lists no WACZs") and on an empty `path`. `Base::Url`: `base.join(path)`, then require scheme `http`/`https`, error text containing the entry's `path`. `Base::Dir`: a path starting `http://`/`https://` is kept as is; otherwise `dir.join(path)`.
  - `read_capped`: `take(cap + 1)`, `read_to_end`, error if over `cap` ("over 16 MiB; is this a collection.json?").
  - `expand`: a URL is read with `crate::http_range::get_reader(location, FetchPolicy::Unrestricted)` (operator-run CLI, same as `download_wacz`; add the comment saying why), a file with `std::fs::File::open`; both through `read_capped(.., MAX_PACKAGE_BYTES)`; base is the URL or the file's parent directory (`""` parent → `.`). Wrap every error with `with_context(|| format!("reading collection.json {location}"))`.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo test -p indice-lib --lib multi_wacz`
Expected: 7 passed. Then `cargo clippy --workspace --all-targets -- -D warnings` clean.

---

### Task 2: Wire into `indice index`, end-to-end tests, docs

**Files:**
- Modify: `crates/indice-bin/src/main.rs` (Index `paths` doc comment ~line 108; dispatch ~line 1044-1100)
- Modify: `crates/indice-bin/Cargo.toml` (dev-dependency `tower-http = { workspace = true }`), `Cargo.lock`
- Create: `crates/indice-bin/tests/collection_json.rs`
- Modify: `site/src/content/docs/docs/reference/cli.md`, `site/src/content/docs/docs/quickstart.md` (one example line beside the remote-URL one), `DESIGN.md` (short subsection after *Nested multi-WACZ*)

**Interfaces:**
- Consumes: `indice_lib::multi_wacz::{is_package, expand}` from Task 1.
- Produces: `fn expand_packages(locations: Vec<String>) -> anyhow::Result<Vec<String>>` in `main.rs`.

- [ ] **Step 1: Write the failing end-to-end tests** in `tests/collection_json.rs`. Helper `serve(dir: &Path) -> String` starts axum on `127.0.0.1:0` with `Router::new().fallback_service(tower_http::services::ServeDir::new(dir))` on its own runtime thread (pattern: `start_mock_serving` in `tests/browsertrix_import.rs`); `ServeDir` answers Range, so the WACZs stream. Helper `sources(home) -> Vec<String>` reads `home/index/waczs.json` and returns each entry's `source`, sorted. Fixtures from `crates/indice-lib/tests/fixtures`.

```rust
#[test]
fn indexes_every_wacz_a_remote_collection_json_lists() {
    // site/collection.json lists data/simple.wacz and data/a.wacz (relative paths,
    // plus hash/bytes fields that must be ignored)
    // run: indice index {base}/collection.json --collection EPA --home {home}
    assert!(out.status.success());
    assert_eq!(sources(home), [format!("{base}/data/a.wacz"), format!("{base}/data/simple.wacz")]);
    // rerun: succeeds, stderr contains "skipping already-indexed" twice, sources unchanged
}

#[test]
fn indexes_a_local_collection_json_against_its_directory() {
    // pkg/collection.json lists data/simple.wacz, a copy of the fixture beside it
    assert!(out.status.success());
    assert_eq!(sources(home).len(), 1);
}

#[test]
fn a_collection_json_without_resources_fails_before_indexing() {
    // pkg/collection.json is {"title":"x"}
    assert!(!out.status.success());
    assert!(stderr.contains("collection.json"));
    assert!(!home.join("index/waczs.json").exists());
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p indice --test collection_json`
Expected: the first two fail (the `.json` is handed to `index_location` as a WACZ and errors); the third may already fail for the wrong reason, so check its stderr names the package only after Step 3.

- [ ] **Step 3: Implement `expand_packages`** in `main.rs`: for each location, `is_package` → extend with `expand(&location)?` and `tracing::info!(source = %location, waczs = n, "collection.json lists {n} WACZs")`; otherwise keep it. Call it after the `--collection` check and before `Ingest::new`, so a usage error costs no fetch and a bad package fails before any indexing. Update the `paths` doc comment: "WACZ files or http(s) URLs to index, or a multi-WACZ collection.json (file or URL), which indexes every WACZ it lists." Add one line to the empty-locations help: `indice index https://ex.org/collection.json   index every WACZ a package lists`.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo test -p indice --test collection_json`
Expected: 3 passed.

- [ ] **Step 5: Docs.** `cli.md`: the `index` entry gets the package rule, the http(s)-only rule for remote packages, and that hashes aren't checked. `quickstart.md`: one example line. `DESIGN.md`: a *Multi-WACZ packages (collection.json)* subsection: one crawl per listed WACZ (why: resumable, one WACZ per crawl), resolution rules, 16 MiB cap, citing `multi_wacz::tests::a_remote_package_cannot_point_at_local_files` and `collection_json.rs::indexes_every_wacz_a_remote_collection_json_lists`.

- [ ] **Step 6: Full check**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo build --workspace --locked && cargo test --workspace --locked`
Expected: all clean and green (`--locked` passes once `Cargo.lock` has the bin's new dev-dependency entry).

- [ ] **Step 7: Show Ed the diff and a proposed commit message; commit only on his go-ahead.**
