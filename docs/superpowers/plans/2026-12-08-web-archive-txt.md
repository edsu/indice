# web-archive.txt Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Publish a web-archive.txt v0.1 descriptor at `/.well-known/web-archive.txt` from a `web_archive:` section of `config.yaml`, write a starter `config.yaml` into a home that has none, and let the TimeGate take its time in the path.

**Architecture:** `config.rs` gains the `web_archive:` settings, their startup check, the generated id and the starter file. A new `server/web_archive.rs` builds the TOML on each request from the checked settings, the manifest and the origin, and supplies the `Link: rel="service-desc"` header. `server/memento.rs` reads an optional leading time from the TimeGate's path and hands it to the existing `timegate_answer`.

**Tech Stack:** Rust, axum, serde-saphyr (YAML), `time`. No new dependencies: the TOML is written by hand and the id comes from `std::hash::RandomState`.

**Spec:** `docs/superpowers/specs/2026-12-08-web-archive-txt-design.md`

## Global Constraints

- Descriptor path `/.well-known/web-archive.txt`; header `Link: </.well-known/web-archive.txt>; rel="service-desc"` on `GET /` and `GET /api/` only, and only when the descriptor is served.
- Served with `Content-Type: text/plain; charset=utf-8` and `with_public_cors`.
- `version = "0.1"`. `[api] documentation = "https://indice.page/docs/reference/api/"`. Memento endpoints `access = "online"`.
- TimeMap template `{origin}/api/timemap/link/{url}`; TimeGate and `[replay] rewritten` template `{origin}/api/timegate/{datetime}/{url}`.
- Served only when `web_archive.id`, `web_archive.organisation.type`, `web_archive.crawl` (non-empty) and `web_archive.authority` are all set. Otherwise a 404, no `Link` header, and one startup line with a section to paste in, holding a freshly generated id.
- Checked at server startup only, never in `Config::load`: `id` matches `^[a-z0-9]{2,6}$`; `established` is four digits, from a YAML number or string; `email` has one `@` with text on both sides and no whitespace; `organisation.website` is `http://` or `https://`. A failure names the setting.
- Leave out a key that has no value; never write an empty string or a null.
- indice writes `<home>/config.yaml` only when no file is there (`create_new`), and only from `indice serve` (`serve_on_listeners`), never from `router()`. A failed write is a `tracing::warn!` and serving carries on.
- Generated id: 6 characters from `[a-z0-9]`.
- TimeGate path form: a first segment of 1 to 17 ASCII digits followed by `/` is a time, its first 14 digits read by `catalog::parse_datetime`. One it can't read is a `400`. A path time beats `Accept-Datetime`. Only the header form sends `Vary: accept-datetime`.
- Docs describe how indice works now; DESIGN cites tests; no em dashes in GitHub bodies.
- Every commit ends `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. **Ed approves each commit:** at a commit step, show the diff stat and the message and wait for his go-ahead (his CLAUDE.md). Stage files by name.
- Before each commit: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`. Never add an `allow` to quiet a lint; raise it with Ed.

## Review Focus

1. A site or collection name holding `"`, `\`, a newline, a control character or non-ASCII must still give valid TOML. Pinned by `toml_strings_escape_what_toml_requires` (Task 3).
2. A `web_archive:` key with no value (`id:`) or a blank one (`id: ''`) reads as unset: the descriptor is off with the startup line, and the server doesn't crash or publish an empty value. Pinned by `blank_web_archive_values_count_as_missing` (Task 1).
3. A URL whose path ends in digits, or whose query holds a date, must not lose them to the path time: `/api/timegate/2020/https://ex.test/2021?y=2020`. Pinned by `a_path_time_leaves_a_url_ending_in_digits_alone` (Task 4).
4. A crawl indexed before capture dates were recorded makes the descriptor leave `coverage` out, for the instance and for each collection holding that crawl. It must not publish a narrower range. Pinned by `coverage_is_left_out_when_a_crawl_has_no_dates` (Task 3).
5. A home indice can't write to must still serve, with the descriptor off. Pinned by `write_starter_reports_a_home_it_cannot_write` (Task 2).

---

### Task 1: The `web_archive:` settings and their startup check

**Files:**
- Modify: `crates/indice-lib/src/config.rs` (new types after `AnalyticsConfig`, a `web_archive` field on `Config`, tests in its `mod tests`)
- Modify: `crates/indice-lib/src/server/mod.rs` (`build_routers`, beside `home_config.site.language()?`)
- Create: `crates/indice-lib/tests/web_archive.rs` (router helpers copied from `tests/memento.rs`: `public_router`, `workstation_router`, `home`)

**Interfaces:**
- Produces:
  - `pub struct WebArchiveConfig { pub id: Option<String>, pub organisation: OrganisationConfig, pub crawl: Vec<String>, pub authority: Option<String>, pub email: Option<String>, pub established: Option<Established> }`. Derives `Debug, Clone, Default, Serialize, Deserialize`, with `#[serde(default)]`.
  - `pub struct OrganisationConfig { #[serde(rename = "type")] pub kind: Option<String>, pub name: Option<String>, pub location: Vec<String>, pub website: Option<String> }`. Same derives.
  - `#[serde(untagged)] pub enum Established { Year(u64), Text(String) }` with `pub fn as_text(&self) -> String`.
  - `Config.web_archive: Option<WebArchiveConfig>`.
  - `impl WebArchiveConfig { pub fn missing(&self) -> Vec<&'static str>; pub fn check(&self, path: &Path) -> Result<()> }`. A blank string counts as missing. `missing` lists, in this order, `"web_archive.id"`, `"web_archive.organisation.type"`, `"web_archive.crawl"`, `"web_archive.authority"`.
  - `pub fn generate_archive_id() -> String`
  - `pub fn web_archive_section(id: &str) -> String`: the YAML block from the spec's "starter `config.yaml`" section, with `id` filled in. It must parse, under a top-level document, to a `WebArchiveConfig` whose `missing()` is empty.

- [ ] **Step 1: Write the failing unit tests in `config.rs`**

```rust
#[test]
fn web_archive_values_the_schema_constrains_are_refused() {
    let wa = |body: &str| format!("web_archive:\n  id: ab12\n  organisation:\n    type: community\n  crawl: [selective]\n  authority: voluntary\n{body}");
    for (yaml, says) in [
        ("web_archive:\n  id: ABC\n".to_string(), "web_archive.id"),
        ("web_archive:\n  id: a\n".to_string(), "web_archive.id"),
        ("web_archive:\n  id: abcdefg\n".to_string(), "web_archive.id"),
        (wa("  established: 26\n"), "web_archive.established"),
        (wa("  established: twenty\n"), "web_archive.established"),
        (wa("  email: nobody\n"), "web_archive.email"),
        (wa("  email: a b@x.org\n"), "web_archive.email"),
        ("web_archive:\n  organisation:\n    type: community\n    website: ftp://x.org\n".to_string(), "web_archive.organisation.website"),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::write(Config::path(tmp.path()), &yaml).unwrap();
        let cfg = Config::load(tmp.path()).expect("load stays forgiving");
        let err = format!("{:#}", cfg.web_archive.unwrap().check(&Config::path(tmp.path())).unwrap_err());
        assert!(err.contains(says), "{yaml} -> {err}");
    }
}

#[test]
fn established_reads_as_a_number_or_a_string() {
    for yaml in ["web_archive:\n  established: 2026\n", "web_archive:\n  established: '2026'\n"] {
        let cfg: Config = serde_saphyr::from_str(yaml).unwrap();
        assert_eq!(cfg.web_archive.unwrap().established.unwrap().as_text(), "2026");
    }
}

#[test]
fn blank_web_archive_values_count_as_missing() {
    for yaml in ["web_archive:\n", "web_archive:\n  id:\n  authority: ''\n  crawl: []\n"] {
        let cfg: Config = serde_saphyr::from_str(yaml).unwrap();
        let wa = cfg.web_archive.unwrap_or_default();
        assert_eq!(wa.missing(), ["web_archive.id", "web_archive.organisation.type", "web_archive.crawl", "web_archive.authority"]);
    }
}

#[test]
fn a_generated_id_is_six_lowercase_letters_or_digits() {
    let a = generate_archive_id();
    assert_eq!(a.len(), 6);
    assert!(a.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()), "{a}");
    assert_ne!(a, generate_archive_id());
}

#[test]
fn the_section_to_paste_in_is_complete() {
    let cfg: Config = serde_saphyr::from_str(&web_archive_section("k3x9q2")).unwrap();
    let wa = cfg.web_archive.unwrap();
    assert!(wa.missing().is_empty());
    assert_eq!(wa.id.as_deref(), Some("k3x9q2"));
    wa.check(Path::new("config.yaml")).unwrap();
}
```

If serde-saphyr turns `web_archive:` with no value into `None` rather than a default struct, the `unwrap_or_default()` above covers it. Make the other tests' YAML always carry a key under the section.

- [ ] **Step 2: Run them and watch them fail**

Run: `cargo test -p indice-lib --lib config::tests 2>&1 | tail -20`
Expected: compile errors naming `WebArchiveConfig`, `generate_archive_id` and `web_archive_section`.

- [ ] **Step 3: Implement the types, `missing`, `check`, `generate_archive_id` and `web_archive_section` in `config.rs`**

- `check` validates only the values that are present. Each message starts with `path.display()` and names the setting, as `check_upload_limits` does, e.g. `"{path}: web_archive.id must be 2 to 6 lowercase letters or digits, not {id:?}"`.
- `generate_archive_id` takes a `u64` from `std::hash::RandomState::new().hash_one(std::time::SystemTime::now())` and writes it in base 36, 6 digits (`0-9a-z`). Comment why this is enough: the id names the archive rather than guarding anything, and `RandomState` is the standard library's randomly keyed hasher, as `util::RequestId` uses.
- Doc comments in the style of the neighbouring structs. Each field's comment says what it publishes as, e.g. `/// [archive.organisation] type in the descriptor`.

- [ ] **Step 4: Run them and watch them pass**

Run: `cargo test -p indice-lib --lib config::tests 2>&1 | tail -5`
Expected: all `config::tests` pass.

- [ ] **Step 5: Write the failing integration tests in `tests/web_archive.rs`**

```rust
#[test]
fn a_bad_archive_id_stops_the_server() {
    let tmp = home();
    std::fs::write(tmp.path().join("config.yaml"),
        "web_archive:\n  id: NOPE\n  organisation:\n    type: community\n  crawl: [selective]\n  authority: voluntary\n").unwrap();
    let err = format!("{:#}", indice_lib::server::router(tmp.path(), public_config()).unwrap_err());
    assert!(err.contains("web_archive.id"), "{err}");
}
```

Factor `public_config() -> ServerConfig` out of `public_router` so this test can see the error. (`router` returns `Result`, and the helper unwraps it.)

- [ ] **Step 6: Run it and watch it fail**

Run: `cargo test -p indice-lib --test web_archive 2>&1 | tail -10`
Expected: FAIL. `router` returns `Ok`, so `unwrap_err` panics.

- [ ] **Step 7: Call the check in `build_routers`**

Right after `home_config.site.language()?;`:
- If `home_config.web_archive` is `Some`, call `wa.check(&Config::path(home))?`.
- Keep the checked section as `web_archive: Option<WebArchiveConfig>`, `Some` only when `missing()` is empty. Task 3 stores it on `AppState`; until then, bind it to `_web_archive`.
- When it isn't served, log once: `tracing::info!("web-archive.txt: off (missing {}). To publish it, add to {}:\n{}", missing.join(", "), path.display(), web_archive_section(&generate_archive_id()))`. With no section at all, `missing` is all four.

- [ ] **Step 8: Run it and watch it pass, then run the whole suite**

Run: `cargo test -p indice-lib --test web_archive && cargo test --workspace --locked 2>&1 | tail -5`
Expected: PASS, and the suite is green.

- [ ] **Step 9: Docs**

- `site/src/content/docs/docs/reference/configuration.md`: a new `## Publishing web-archive.txt` section before `## \`users.yaml\``. Show the YAML block, say what each key publishes as, which four are required, which values are checked at startup (stopping `indice serve`) and that the others are published as written.
- `DESIGN.md` → *Operator config (`<home>/config.yaml`)*: one paragraph on `web_archive:` and its startup check, citing `web_archive_values_the_schema_constrains_are_refused` and `a_bad_archive_id_stops_the_server`.

- [ ] **Step 10: Commit (after Ed's go-ahead)**

```bash
git -C /Users/edsu/Projects/indice-web-archive-txt add crates/indice-lib/src/config.rs crates/indice-lib/src/server/mod.rs crates/indice-lib/tests/web_archive.rs site/src/content/docs/docs/reference/configuration.md DESIGN.md
git -C /Users/edsu/Projects/indice-web-archive-txt commit -m "Read and check a web_archive: section of config.yaml"
```

---

### Task 2: The starter `config.yaml`

**Files:**
- Create: `crates/indice-lib/src/config_starter.yaml` (the template)
- Modify: `crates/indice-lib/src/config.rs` (`starter_config`, `Config::write_starter`, tests)
- Modify: `crates/indice-lib/src/server/mod.rs` (`serve_on_listeners`, before `build_routers`)
- Modify: `crates/indice-bin/src/main.rs` (the `indice config` printout, after the `llm` lines)
- Test: the existing integration test that drives `serve_on_listeners` (find it with `grep -rln serve_on_listeners crates/indice-lib/tests`)

**Interfaces:**
- Consumes: `web_archive_section(id)`, `generate_archive_id()`, `WebArchiveConfig::missing`/`check` (Task 1).
- Produces:
  - `pub fn starter_config(id: &str) -> String`: the template with `web_archive_section(id)` in place of a `{web_archive}` line.
  - `impl Config { pub fn write_starter(home: &Path) -> Result<Option<String>> }`: writes `starter_config(&generate_archive_id())` with `OpenOptions::new().write(true).create_new(true)`. Returns `Ok(Some(id))` when it wrote the file, `Ok(None)` when one already existed (`ErrorKind::AlreadyExists`), and `Err` for any other failure.

- [ ] **Step 1: Write the failing unit tests in `config.rs`**

```rust
#[test]
fn write_starter_creates_a_config_once() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = Config::write_starter(tmp.path()).unwrap().expect("written");
    let first = std::fs::read_to_string(Config::path(tmp.path())).unwrap();
    let cfg = Config::load(tmp.path()).unwrap();
    let wa = cfg.web_archive.unwrap();
    assert_eq!(wa.id.as_deref(), Some(id.as_str()));
    assert!(wa.missing().is_empty());
    wa.check(&Config::path(tmp.path())).unwrap();
    assert_eq!(Config::write_starter(tmp.path()).unwrap(), None);
    assert_eq!(std::fs::read_to_string(Config::path(tmp.path())).unwrap(), first);
}

#[test]
fn write_starter_leaves_an_existing_config_alone() {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(Config::path(tmp.path()), "index: {}\n").unwrap();
    assert_eq!(Config::write_starter(tmp.path()).unwrap(), None);
    assert_eq!(std::fs::read_to_string(Config::path(tmp.path())).unwrap(), "index: {}\n");
}

#[test]
fn write_starter_reports_a_home_it_cannot_write() {
    let tmp = tempfile::TempDir::new().unwrap();
    assert!(Config::write_starter(&tmp.path().join("no/such/dir")).is_err());
}

#[test]
fn the_starter_names_every_setting() {
    // Every key Config has, nested ones included, appears in the starter,
    // commented out or live, so the file documents the whole of config.yaml.
    let full = Config {
        llm: Some(LlmConfig::default()),
        describe: Some(DescribeConfig::default()),
        web_archive: Some(WebArchiveConfig::default()),
        ..Default::default()
    };
    let text = starter_config("k3x9q2");
    let mut missing = Vec::new();
    fn walk(v: &serde_json::Value, text: &str, missing: &mut Vec<String>) {
        if let Some(map) = v.as_object() {
            for (k, child) in map {
                if !text.contains(&format!("{k}:")) { missing.push(k.clone()); }
                walk(child, text, missing);
            }
        }
    }
    walk(&serde_json::to_value(&full).unwrap(), &text, &mut missing);
    assert!(missing.is_empty(), "not in the starter: {missing:?}");
}
```

- [ ] **Step 2: Run them and watch them fail**

Run: `cargo test -p indice-lib --lib config::tests 2>&1 | tail -10`
Expected: compile errors naming `write_starter` and `starter_config`.

- [ ] **Step 3: Write `config_starter.yaml` and implement `starter_config` and `write_starter`**

- The template opens with a comment block. It says indice wrote this file because the home had none, that indice never rewrites it, that every setting below is shown at its default and commented out, and that the `web_archive:` section is live: it publishes `/.well-known/web-archive.txt`, so check `organisation.type`, `crawl` and `authority`.
- Then one commented section per `Config` section, with every field at its default and a one-line comment from that field's doc comment. Defaults to use: `stored_body_cap_kb: 16`, `writer_heap_mb: 50`, `max_member_mb: 1024`, `max_extract_mb: 50`, `pdf_memory_mb: 1024`, `pdf_timeout_secs: 60`, `site.name: indice`, `site.language: en`, `llm.timeout_secs: 120`, `describe.max_input_chars: 24000`. Unset ones (`uploads`, `tagline`, `analytics`, `endpoint`, `model`, `notice`, `prompt_file`) appear commented with an example value.
- Load it with `include_str!("config_starter.yaml")`.

- [ ] **Step 4: Run them and watch them pass**

Run: `cargo test -p indice-lib --lib config::tests 2>&1 | tail -5`
Expected: PASS.

- [ ] **Step 5: Write the failing serve test**

Add to the integration test file that drives `serve_on_listeners`, using its existing listener setup:

```rust
// serving_a_home_without_config_writes_the_starter
// Start serve_on_listeners on a home with no config.yaml, wait for /health,
// then:
let text = std::fs::read_to_string(home.join("config.yaml")).unwrap();
assert!(text.contains("web_archive:"));
```

- [ ] **Step 6: Run it and watch it fail**

Run: `cargo test -p indice-lib --test <that file> serving_a_home_without_config_writes_the_starter 2>&1 | tail -10`
Expected: FAIL with no such file.

- [ ] **Step 7: Call `write_starter` at the top of `serve_on_listeners`**

Before `build_routers`:
- `Ok(Some(id))` → `tracing::info!("wrote {} with a web_archive: section (id {id}), so /.well-known/web-archive.txt is published. Check web_archive.organisation.type, crawl and authority, which are guesses.", path.display())`
- `Ok(None)` → nothing.
- `Err(e)` → `tracing::warn!("could not write a starter {}: {e:#}", path.display())`.

Add a comment saying why it lives here and not in `build_routers`: `router()` builds servers for tests and must not write into the homes it's given.

- [ ] **Step 8: Run it and watch it pass, then run the whole suite**

Run: `cargo test --workspace --locked 2>&1 | tail -5`
Expected: PASS. If an existing serve test now finds a `config.yaml` it didn't expect, fix the test's expectation and ledger a ruling.

- [ ] **Step 9: `indice config` reports the descriptor**

In `main.rs`, after the `llm` lines, in the column style of the lines around it:
- `web_archive:              served  ->  /.well-known/web-archive.txt, id {id}` when complete and `check` passes;
- `web_archive:              off  ->  missing {missing}` when incomplete or absent;
- `web_archive:              invalid  ->  {e:#}` when `check` fails.

Check by hand: `cargo run -q -p indice -- config --home <tmp home>` prints each of the three. (Look up the real binary package name and `--home` flag in `main.rs`.)

- [ ] **Step 10: Docs**

- `configuration.md` intro: say that `indice serve` writes a starter `config.yaml` into a home with none, listing every setting, and never touches an existing one.
- `DESIGN.md` → *Operator config*: the starter rule, citing `write_starter_leaves_an_existing_config_alone` and `serving_a_home_without_config_writes_the_starter`. Replace the line saying the file is only read, never written.
- `config.rs` module doc: the same fact in one sentence.

- [ ] **Step 11: Commit (after Ed's go-ahead)**

```bash
git -C /Users/edsu/Projects/indice-web-archive-txt add crates/indice-lib/src/config_starter.yaml crates/indice-lib/src/config.rs crates/indice-lib/src/server/mod.rs crates/indice-bin/src/main.rs <the serve test file> site/src/content/docs/docs/reference/configuration.md DESIGN.md
git -C /Users/edsu/Projects/indice-web-archive-txt commit -m "Write a starter config.yaml into a home that has none"
```

---

### Task 3: Serve the descriptor

**Files:**
- Create: `crates/indice-lib/src/server/web_archive.rs`
- Modify: `crates/indice-lib/src/server/mod.rs` (`mod web_archive;`, an `AppState.web_archive` field, the route in the `unlimited` router beside `/robots.txt`)
- Modify: `crates/indice-lib/src/server/pages.rs` (`homepage`) and `crates/indice-lib/src/server/api.rs` (`instance_api`): add the `Link` header
- Test: `crates/indice-lib/tests/web_archive.rs`; unit tests in `web_archive.rs`

**Interfaces:**
- Consumes: the checked `Option<WebArchiveConfig>` from Task 1's `build_routers` step.
- Produces:
  - `AppState.web_archive: Option<crate::config::WebArchiveConfig>`, `Some` only when served.
  - `pub(super) const PATH: &str = "/.well-known/web-archive.txt";`
  - `pub(super) async fn web_archive_txt(State(state): State<Arc<AppState>>) -> Response`
  - `pub(super) fn service_desc(state: &AppState) -> Option<(header::HeaderName, HeaderValue)>`: the `Link` header, `None` when not served.
  - `fn descriptor(state: &AppState, wa: &WebArchiveConfig, manifest: &Manifest, last_updated: time::Date) -> String`
  - `fn coverage<'a>(crawls: impl IntoIterator<Item = &'a Wacz>) -> Option<String>`: `"YYYY-MM-DD/YYYY-MM-DD"` from the earliest `capture_start` and latest `capture_end`. `None` when there are no crawls, or when any crawl lacks either date.
  - `fn last_updated(home: &Path, index_dir: &Path) -> time::Date`: the UTC date of the latest mtime among `config.yaml`, `index/waczs.json`, `index/collections.json` and each `collections/*/README.md`, skipping any that's missing. Today when none can be read.
  - `fn toml_string(s: &str) -> String`: a TOML basic string, quoted. `\` → `\\`, `"` → `\"`, `\n` `\t` `\r` as those escapes, any other char below U+0020 or U+007F as `\uXXXX` (uppercase hex). Everything else as is.

**The output**, in this order, leaving out each optional line whose value is unset (a hand-written string, one `format!`/`push_str` per line):

```toml
version = "0.1"
last_updated = "2026-12-08"

[archive]
id = "k3x9q2"
name = "<site.name, default indice>"
website = "<origin>"
email = "<email>"
established = "<established.as_text()>"

[archive.organisation]
name = "<organisation.name, else the archive name>"
type = "<organisation.type>"
location = ["GB", "GB-ENG"]
website = "<organisation.website>"

[archive.scope]
crawl = ["selective"]
authority = { type = "voluntary" }
coverage = "2020-01-01/2022-01-01"
collections = [
  { id = "test-collection", name = "Test Collection", coverage = "2020-01-01/2022-01-01" },
]

[api]
documentation = "https://indice.page/docs/reference/api/"
rate_limit = true

[api.memento]
timemap = { endpoint = "<origin>/api/timemap/link/{url}", access = "online" }
timegate = { endpoint = "<origin>/api/timegate/{datetime}/{url}", access = "online" }

[replay]
rewritten = "<origin>/api/timegate/{datetime}/{url}"
```

- `rate_limit = true` only when `state.limits.is_some()`.
- `collections` lists `manifest.collections` in manifest order; each entry's `coverage` is `coverage(manifest.members_of(&c.id))`. An empty `collections = [\n]` is valid TOML, but leave the key out when there are no collections.
- Every value goes through `toml_string`.

- [ ] **Step 1: Write the failing unit tests in `web_archive.rs`**

```rust
#[test]
fn toml_strings_escape_what_toml_requires() {
    assert_eq!(toml_string("Ed's \"Archive\"\\\n\t\u{1}\u{7f}é"), "\"Ed's \\\"Archive\\\"\\\\\\n\\t\\u0001\\u007Fé\"");
}

#[test]
fn coverage_spans_the_crawls_and_needs_every_date() {
    // Build Wacz values the way collections.rs's tests do (`named` there,
    // serde_json::from_value with capture_start/capture_end).
    // a: 20200101000000..20210601120000, b: 20190301000000..20200101000000
    //   -> Some("2019-03-01/2021-06-01")
    // a plus c with capture_end None -> None
    // no crawls -> None
}
```

Write the second test's three assertions as code, with the dates given in the comment.

- [ ] **Step 2: Run them and watch them fail**

Run: `cargo test -p indice-lib --lib server::web_archive 2>&1 | tail -10`
Expected: compile errors (module/functions missing).

- [ ] **Step 3: Implement `toml_string` and `coverage`**

- [ ] **Step 4: Run them and watch them pass**

Run: `cargo test -p indice-lib --lib server::web_archive`
Expected: PASS.

- [ ] **Step 5: Write the failing integration tests in `tests/web_archive.rs`**

Write a helper `fn configure(home: &Path, extra: &str)`. It writes `site:\n  name: Test Archive\nweb_archive:\n  id: ab12\n  organisation:\n    type: community\n  crawl: [selective]\n  authority: voluntary\n{extra}` to `config.yaml`.

```rust
#[tokio::test]
async fn without_a_web_archive_section_there_is_no_descriptor() {
    let tmp = home();
    let (status, _, _) = get(public_router(tmp.path()), "/.well-known/web-archive.txt").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for path in ["/", "/api/"] {
        let (_, headers, _) = get(public_router(tmp.path()), path).await;
        assert!(headers.get("link").is_none(), "{path}");
    }
}

#[tokio::test]
async fn a_configured_server_publishes_its_descriptor() {
    let tmp = home();
    configure(tmp.path(), "  email: archive@x.org\n  established: 2026\n");
    let (status, headers, body) = get(public_router(tmp.path()), "/.well-known/web-archive.txt").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/plain; charset=utf-8");
    assert_eq!(headers["access-control-allow-origin"], "*");
    let manifest = Manifest::open(&tmp.path().join("index")).unwrap();
    let span = /* "YYYY-MM-DD/YYYY-MM-DD" from a.wacz's capture_start and capture_end */;
    let today = time::OffsetDateTime::now_utc().date();
    assert_eq!(body, format!(r#"version = "0.1"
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
"#));
    for path in ["/", "/api/"] {
        let (_, headers, _) = get(public_router(tmp.path()), path).await;
        assert_eq!(headers["link"], "</.well-known/web-archive.txt>; rel=\"service-desc\"", "{path}");
    }
}

#[tokio::test]
async fn a_workstation_names_localhost_and_no_rate_limit() {
    // configure, workstation_router: body contains
    // `website = "http://localhost:8080"` and no `rate_limit` line.
}

#[tokio::test]
async fn coverage_is_left_out_when_a_crawl_has_no_dates() {
    // configure; open the manifest, set the a.wacz crawl's capture_end to
    // None, save it; the body has no line starting `coverage = ` and its
    // collection entry has no `coverage`.
}

#[tokio::test]
async fn writes_the_descriptor_for_the_validator() {
    // configure; GET the descriptor; write the body to
    // concat!(env!("CARGO_TARGET_TMPDIR"), "/web-archive.txt").
    // CI runs the spec's validator on that file (Task 5).
}
```

Fill in the comment-only tests as code before running them. The `/` request needs whatever headers the homepage test in `tests/json_api.rs` or `tests/memento.rs` sends. Use the existing `get`/`send` helper from `tests/memento.rs`.

If `Manifest` has no save that writes `waczs.json`, find the method ingest uses to write it and ledger the choice.

- [ ] **Step 6: Run them and watch them fail**

Run: `cargo test -p indice-lib --test web_archive 2>&1 | tail -20`
Expected: the 404 test may already pass. The others FAIL with a 404 or a missing `link` header.

- [ ] **Step 7: Implement `last_updated`, `descriptor`, `web_archive_txt` and `service_desc`; wire the route, `AppState.web_archive` and the two `Link` headers**

- `web_archive_txt`: `state.web_archive` `None` → plain `StatusCode::NOT_FOUND`. A `Manifest::open` failure → `api_failure`. Wrap in `with_public_cors`.
- Mount the route with `.route(web_archive::PATH, get(web_archive::web_archive_txt))` in the `unlimited` router, so it's beside `/robots.txt` and answers the way robots does. Add a comment saying so.
- `homepage` and `instance_api` append `service_desc(&state)` when it's `Some`.

- [ ] **Step 8: Run them and watch them pass, then run the whole suite**

Run: `cargo test --workspace --locked 2>&1 | tail -5`
Expected: PASS.

- [ ] **Step 9: Docs**

- `api.md`: a new `## \`GET /.well-known/web-archive.txt\`` section after `## \`GET /api/\``. Say when it's served, show an example body from a real run (`cargo run -- serve` on a test home with a `web_archive:` section, then `curl`), and give where each value comes from (the spec's descriptor table, condensed) and the `Link` header.
- `DESIGN.md` → *Web Server Routes*: a row for the descriptor. → *The read-only JSON API*: a paragraph on the descriptor, citing `a_configured_server_publishes_its_descriptor` and `coverage_is_left_out_when_a_crawl_has_no_dates`.

- [ ] **Step 10: Commit (after Ed's go-ahead)**

```bash
git -C /Users/edsu/Projects/indice-web-archive-txt add crates/indice-lib/src/server/web_archive.rs crates/indice-lib/src/server/mod.rs crates/indice-lib/src/server/pages.rs crates/indice-lib/src/server/api.rs crates/indice-lib/tests/web_archive.rs site/src/content/docs/docs/reference/api.md DESIGN.md
git -C /Users/edsu/Projects/indice-web-archive-txt commit -m "Publish /.well-known/web-archive.txt"
```

---

### Task 4: The TimeGate's path form

**Files:**
- Modify: `crates/indice-lib/src/server/memento.rs` (`timegate_target`, `timegate_answer`, a unit test)
- Modify: `crates/indice-lib/src/server/util.rs` (`fuzz_request`)
- Modify: `fuzz/seed.sh` (the `request` heredoc), `fuzz/README.md` (the `request` row)
- Test: `crates/indice-lib/tests/memento.rs`

**Interfaces:**
- Consumes: `memento_url`, `catalog::parse_datetime`, `timegate_answer` (existing).
- Produces: `pub(super) struct TimegateTarget { pub time: Option<String>, pub url: String }` and `pub(super) fn timegate_target(path: &str, query: Option<&str>) -> Option<TimegateTarget>`. `time` is the first segment's leading up-to-14 digits. `url` is `memento_url` applied to the rest. `None` when there is no URL.

- [ ] **Step 1: Write the failing tests in `tests/memento.rs`**

```rust
#[tokio::test]
async fn a_timegate_takes_its_time_in_the_path() {
    let (tmp, id) = home_with_captures();
    for (at, ts) in [("20190601", "20200101000000"), ("20211001000000", "20220101000000"), ("20211001000000123", "20220101000000")] {
        let (status, headers, _) = get(public_router(tmp.path()), &format!("/api/timegate/{at}/{M}")).await;
        assert_eq!(status, StatusCode::FOUND, "{at}");
        assert_eq!(headers["location"], memento(&id, ts, M).as_str(), "{at}");
        assert_eq!(headers["link"], M_TIMEGATE_LINK);
        assert_eq!(headers["access-control-allow-origin"], "*");
        assert!(headers.get_all("vary").iter().all(|v| !v.to_str().unwrap().to_ascii_lowercase().contains("accept-datetime")), "{at}");
    }
}

#[tokio::test]
async fn a_path_time_wins_over_accept_datetime() {
    let (tmp, id) = home_with_captures();
    for header in ["Fri, 01 Oct 2021 00:00:00 GMT", "not a date"] {
        let (status, headers, _) = send(public_router(tmp.path()), Method::GET,
            &format!("/api/timegate/2019/{M}"), &[("accept-datetime", header)]).await;
        assert_eq!(status, StatusCode::FOUND, "{header}");
        assert_eq!(headers["location"], memento(&id, "20200101000000", M).as_str());
    }
}

#[tokio::test]
async fn a_path_time_that_is_not_a_date_is_a_400() {
    let (tmp, _) = home_with_captures();
    for at in ["20201399", "20205", "1"] {
        let (status, _, _) = get(public_router(tmp.path()), &format!("/api/timegate/{at}/{M}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{at}");
    }
}

#[tokio::test]
async fn a_path_time_leaves_a_url_ending_in_digits_alone() {
    let (tmp, id) = home_with_captures();
    let url = "https://ex.test/2021?y=2020";
    index_page_at(tmp.path(), &id, url, "20200601000000");
    let (status, headers, _) = get(public_router(tmp.path()), &format!("/api/timegate/2020/{url}")).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(headers["location"], memento(&id, "20200601000000", url).as_str());
}
```

Use the file's existing `get`, `memento`, `M_TIMEGATE_LINK` and `index_page_at` helpers. If `memento()` escapes the query differently from the `Location` header, assert on what the header-form TimeGate gives for the same URL instead, and ledger it.

And a unit test in `memento.rs`:

```rust
#[test]
fn a_timegate_path_reads_a_leading_time() {
    let t = |p| timegate_target(p, None).map(|t| (t.time, t.url));
    assert_eq!(t("/api/timegate/2020/https://ex.test/"), Some((Some("2020".into()), "https://ex.test/".into())));
    assert_eq!(t("/api/timegate/20200101000000123/https://ex.test/"), Some((Some("20200101000000".into()), "https://ex.test/".into())));
    assert_eq!(t("/api/timegate/https://ex.test/2020/"), Some((None, "https://ex.test/2020/".into())));
    assert_eq!(t("/api/timegate/2020.example.org/"), Some((None, "2020.example.org/".into())));
    assert_eq!(t("/api/timegate/123456789012345678/x"), Some((None, "123456789012345678/x".into())));
    assert_eq!(t("/api/timegate/2020/"), None);
    assert_eq!(t("/api/timegate/2020"), Some((None, "2020".into())));
}
```

- [ ] **Step 2: Run them and watch them fail**

Run: `cargo test -p indice-lib --test memento timegate 2>&1 | tail -20; cargo test -p indice-lib --lib a_timegate_path 2>&1 | tail -5`
Expected: the path-form tests FAIL with `404 no captures` (the time is read as part of the URL), and the unit test fails to compile.

- [ ] **Step 3: Implement `timegate_target` and use it in `timegate_answer`**

- `timegate_target` strips `TIMEGATE` from the path. If the rest splits at its first `/` into a segment of 1 to 17 ASCII digits and a remainder, `time` is that segment's first 14 digits and the URL is read from the remainder. Otherwise there's no time and the URL is the whole rest. Either way, read the URL by calling `memento_url` with a synthetic prefix, or factor the rest of `memento_url` into a helper both can share. Don't copy its body.
- In `timegate_answer`, a path time → `catalog::parse_datetime(&time)`. `None` → `api_error(StatusCode::BAD_REQUEST, "the datetime in the path is not a date")`. The header is not read at all.
- With no path time, the header handling stays as it is.
- Send `Vary: accept-datetime` only when there was no path time.
- Update the doc comments on `timegate` and `timegate_answer` to name both forms, and the module doc's first lines.

- [ ] **Step 4: Run them and watch them pass**

Run: `cargo test -p indice-lib --test memento && cargo test -p indice-lib --lib memento`
Expected: PASS, the existing TimeGate tests included.

- [ ] **Step 5: Fuzz coverage**

- In `util::fuzz_request`, call `super::memento::timegate_target(path, query)`. Assert that a `Some` with a `time` holds 1 to 14 ASCII digits and a non-empty `url`.
- Add three lines to the `request` heredoc in `fuzz/seed.sh`:
  - `/api/timegate/20200101/https://ex.test/a|q=1|Mon, 01 Jun 2026 00:00:00 GMT`
  - `/api/timegate/20201399/http:/ex.test/||`
  - `/api/timegate/20200101000000123/https://ex.test/2021|y=2020|`
- In `fuzz/README.md`, make the `request` row mention the TimeGate's path time.
- Run: `cargo +nightly fuzz build request 2>&1 | tail -3`, then `(cd fuzz && sh seed.sh) && cargo +nightly fuzz run request -- -max_total_time=60 2>&1 | tail -5`. Run `seed.sh` the way the README says.
Expected: it builds, and 60 seconds of fuzzing finds no crash. If nightly isn't installed, say so in the ledger and leave the run to CI.

- [ ] **Step 6: Docs**

- `api.md` → `### \`GET /api/timegate/{url}\``: becomes `### \`GET /api/timegate/{url}\` and \`/api/timegate/{datetime}/{url}\``. Describe the path form, its digits, the `400`, the path winning over the header, and `Vary` only on the header form. Show a `curl -I` from a real run.
- `DESIGN.md` → *Web Server Routes*: update the TimeGate row. → the Memento paragraph: the path form and why the time comes first, citing `a_path_time_leaves_a_url_ending_in_digits_alone` and `a_path_time_wins_over_accept_datetime`.

- [ ] **Step 7: Run the whole suite, then commit (after Ed's go-ahead)**

Run: `cargo test --workspace --locked 2>&1 | tail -5` → PASS.

```bash
git -C /Users/edsu/Projects/indice-web-archive-txt add crates/indice-lib/src/server/memento.rs crates/indice-lib/src/server/util.rs crates/indice-lib/tests/memento.rs fuzz/seed.sh fuzz/README.md site/src/content/docs/docs/reference/api.md DESIGN.md
git -C /Users/edsu/Projects/indice-web-archive-txt commit -m "Let the TimeGate take its time in the path"
```

---

### Task 5: Validate the descriptor in CI

**Files:**
- Modify: `.github/workflows/ci.yml` (a step after `Test`)

**Interfaces:**
- Consumes: `writes_the_descriptor_for_the_validator` (Task 3), which leaves `target/tmp/web-archive.txt` after `cargo test`.

- [ ] **Step 1: Run the validator locally on the generated file**

```sh
git clone https://github.com/overbrowsing/web-archive.txt /private/tmp/claude-504/-Users-edsu-Projects-indice/1d66618c-844b-4f08-97e4-b1fd543ee1c5/scratchpad/web-archive.txt
git -C /private/tmp/claude-504/-Users-edsu-Projects-indice/1d66618c-844b-4f08-97e4-b1fd543ee1c5/scratchpad/web-archive.txt checkout 4858f7234fd0e25b10cd6634d538e34dc30eb5e6
cargo test -p indice-lib --test web_archive writes_the_descriptor_for_the_validator
node /private/tmp/claude-504/-Users-edsu-Projects-indice/1d66618c-844b-4f08-97e4-b1fd543ee1c5/scratchpad/web-archive.txt/bin/validator.js target/tmp/web-archive.txt --0.1; echo "exit $?"
```

Expected: the validator reports the file valid and exits 0. Its endpoint probes fail on `indice.test`, which doesn't fail validation. Read the validator's source first; it's code from the network, so run it with Node only, and don't `npm install`. If the entry point isn't `bin/validator.js`, use the one whose schema path resolves (`validate` reads `__dirname/../specification`) and ledger it.

- [ ] **Step 2: Check that it fails on a broken file**

Run it on a copy with `id = "NOPE"`.
Expected: non-zero exit. If it exits 0 on an invalid file, the CI step must grep its output instead. Ledger which.

- [ ] **Step 3: Add the CI step**

```yaml
      # The spec's own validator, at a pinned commit, on the descriptor a
      # test writes (tests/web_archive.rs). Node only, nothing installed. Its
      # probes of the endpoints fail on indice.test, which it doesn't count.
      - name: Validate web-archive.txt
        run: |
          git clone --quiet https://github.com/overbrowsing/web-archive.txt "$RUNNER_TEMP/web-archive.txt"
          git -C "$RUNNER_TEMP/web-archive.txt" checkout --quiet 4858f7234fd0e25b10cd6634d538e34dc30eb5e6
          node "$RUNNER_TEMP/web-archive.txt/bin/validator.js" target/tmp/web-archive.txt --0.1
```

(Adjust to what Steps 1 and 2 found.) `ubuntu-latest` has Node.

- [ ] **Step 4: Commit (after Ed's go-ahead)**

```bash
git -C /Users/edsu/Projects/indice-web-archive-txt add .github/workflows/ci.yml
git -C /Users/edsu/Projects/indice-web-archive-txt commit -m "Check the web-archive.txt descriptor with the spec's validator in CI"
```

The step runs for the first time on the PR. Read its log there.
