# Read-only JSON API Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Serve `GET /api/`, `/api/collections`, `/api/collections/{id}` and `/api/crawls/{id}` as JSON that shows exactly what the corresponding HTML pages show (#280).

**Architecture:** A new read model, `server/catalog.rs`, turns the manifest and the roster into plain `Serialize` structs holding only what is public. The JSON handlers serialize those structs; `crawl_page`, `collection_page` and the homepage build their views from the same structs, adding only formatting and translation. #282's MCP tools will call the same functions later.

**Tech Stack:** Rust, axum 0.8, serde / serde_json, maud views, Fluent (`l10n.tr`), Astro + Starlight for the docs site.

**Spec:** `docs/superpowers/specs/2026-11-30-read-only-json-api-design.md`

## Global Constraints

- No new dependencies.
- The routes go on the public app router next to `/api/search` (`server/mod.rs:826`), never on the replay router.
- Custody (`added_by`, `created_by`, `updated_by`) appears only as the roster's display name (`state.users.current().resolve(subject).display_name()`), never as a `SubjectId`.
- A local file's source is its file name only, on the page and in the JSON. No path, relative or absolute.
- Timestamps in ISO 8601 UTC: 14-digit values through `util::ts_to_iso`; RFC 3339 values passed through.
- Sizes in bytes, counts as numbers, hashes in full. Status counts as the full histogram, `{"200": 1180, "404": 31}`.
- Notes and narratives as Markdown source, not rendered HTML.
- A field with no value is omitted (`#[serde(skip_serializing_if = "Option::is_none")]`, `Vec::is_empty`, `BTreeMap::is_empty`), never `null`. `/api/search` is not changed.
- Every URL is absolute, prefixed with `state.origin`.
- Errors: `{"error": "<English message>"}`; a `500` adds `"reference": "<request id>"`. English, untranslated.
- `Access-Control-Allow-Origin` from `state.public_cors()` on every new route: `*` on a server, absent on a workstation.
- `api_version` is `1`; `capabilities` is `["search"]`.
- Code comments explain why; docs describe how indice works now. No em dashes in prose. Before each commit: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`. Never add an `#[allow(...)]`.
- Commit trailer: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage files explicitly.

## Review Focus

- **A crawl whose collection is missing from the manifest** (a dangling `collection` id): the crawl JSON and page still answer, with no `collection` object, not a 500. Test in Task 1.
- **A crawl id that is a prefix of, or differs in case from, a real id**: `404`, not a near match. Test in Task 1.
- **A collection with no crawls**: `/api/collections/{id}` answers with `crawl_count: 0`, `crawls: []` omitted or empty, no capture range, no status counts. Test in Task 3.
- **An `added_by` subject not on the roster** (curator removed): the display name the roster resolves for an unknown subject, still never the raw `SubjectId`. Test in Task 1.
- **A seed page whose URL cannot form a replay link** (`replay_href` returns `None`): the seed page is still listed, without `replay_url`, rather than dropped or a 500. Test in Task 1.

---

## File Structure

- Create `crates/indice-lib/src/server/catalog.rs`: the read model. Structs and the functions `crawl`, `collection`, `collections`, `instance`. No HTML, no translation.
- Modify `crates/indice-lib/src/server/api.rs`: the four JSON handlers, plus `api_not_found` and `api_failure`, the JSON error answers.
- Modify `crates/indice-lib/src/server/mod.rs`: `mod catalog;` and the four routes.
- Modify `crates/indice-lib/src/server/crawl.rs`, `collection.rs`, `pages.rs`: build the views from the catalog structs.
- Modify `crates/indice-lib/src/collections.rs`: `Source::describe` gives a file's name only.
- Modify `crates/indice-lib/src/views/crawl.rs`, `views/collection.rs`: the collapsed full status-count table.
- Modify `crates/indice-lib/src/i18n/*.ftl` (every language file): labels for the status table.
- Create `crates/indice-lib/tests/json_api.rs`: integration tests for all four routes.
- Modify `crates/indice-lib/tests/replay_origin.rs`: the new paths are absent on the replay origin.
- Modify `site/src/content/docs/docs/reference/api.md`, `DESIGN.md`.

---

### Task 1: The crawl record and `GET /api/crawls/{id}`

**Files:**
- Create: `crates/indice-lib/src/server/catalog.rs`
- Modify: `crates/indice-lib/src/server/api.rs`, `crates/indice-lib/src/server/mod.rs:41` (module list) and `:826` (route)
- Test: `crates/indice-lib/tests/json_api.rs`

**Interfaces:**
- Produces, in `catalog.rs`, all `pub(super)` and `#[derive(Serialize)]`:
  - `struct CrawlRecord { id: String, name: String, original_name: Option<String>, description: Option<String>, note: Option<String>, collection: Option<CollectionRef>, seed_pages: Vec<SeedPageRecord>, provenance: Provenance, status_counts: BTreeMap<u16, u64>, source: SourceRecord, size_bytes: u64, sha256: String, crawled: Option<String>, indexed: String, capture_start: Option<String>, capture_end: Option<String>, present: bool, remote: bool, added_by: Option<String>, url: String, api_url: String, replay_url: Option<String>, thumbnail_url: Option<String> }`
  - `struct CollectionRef { id: String, name: String, url: String, api_url: String }`
  - `struct SeedPageRecord { url: String, title: Option<String>, timestamp: String, replay_url: Option<String> }`
  - `struct Provenance { software: Vec<String>, operator, user_agent, robots, hostname, is_part_of, conforms_to: Option<String>, keywords: Vec<String>, licenses: Vec<String>, page_count: Option<u64>, nested_waczs: Option<u64>, wacz_modified: Option<String>, browsertrix: Option<BrowsertrixProvenance>, archive_it: Option<ArchiveItProvenance> }`
  - `struct BrowsertrixProvenance { host: String, item_id: Option<String>, review_rating: Option<u8> }` (host without scheme, as the page shows it)
  - `struct ArchiveItProvenance { host: String, collection_title: Option<String>, crawl_id: Option<i64>, warc_count: Option<u64> }` (zero and empty become `None`, as the page hides them)
  - `struct SourceRecord { kind: &'static str, file: Option<String>, url: Option<String>, host: Option<String> }`. `kind` is `"file"`, `"url"`, `"browsertrix"` or `"browsertrix-public"`; `file` is the file name for a local file and the resource name for Browsertrix; `url` only for a `Url` source; `host` without scheme for Browsertrix.
  - `fn crawl(state: &AppState, manifest: &Manifest, id: &str) -> Option<CrawlRecord>`
  - `fn custody_name(state: &AppState, subject: &SubjectId) -> String`
- Produces, in `api.rs`: `fn api_not_found(message: &str) -> Response`; `fn api_failure(e: anyhow::Error) -> Response` (logs `{e:#}` with `tracing::error!`, answers `500` with `error` `"internal error"` and `reference` from `REQUEST_ID.try_with`, omitting `reference` outside a request); `fn with_public_cors(state: &AppState, resp: Response) -> Response`; handler `crawl_api`.

- [ ] **Step 1: Write the failing tests** in `tests/json_api.rs`. Reuse the helpers from `tests/collection_replay.rs` (copy `public_router`, `home_with_collection`, `get_json`, `fixture`); add a `workstation_router(home)` built with `Access::local("127.0.0.1:8080".parse().unwrap())`. For custody, write `users.yaml` with `- id: curator@x.edu\n    role: curator\n    name: Carol Curator`, open the manifest, set `waczs[0].added_by = SubjectId::parse("curator@x.edu")`, and `save()`.

```rust
#[tokio::test] async fn a_crawl_answers_with_its_record()
// status 200; json["id"] == id; json["url"] == "http://indice.test/crawl/{id}";
// json["api_url"] == "http://indice.test/api/crawls/{id}";
// json["collection"]["id"] == "test-collection";
// json["indexed"] matches ^\d{4}-\d\d-\d\dT; json["size_bytes"] is a number;
// json["sha256"].as_str().unwrap().len() == 64;
// every seed page has a "timestamp" ending in "Z" and a "replay_url" starting "http://indice.test/crawl/";
// json["status_counts"]["200"] is a number.
#[tokio::test] async fn a_crawl_names_who_added_it_never_their_identity()
// json["added_by"] == "Carol Curator"; the body text contains no "curator@x.edu" and no "mailto:".
#[tokio::test] async fn an_unknown_curator_is_still_not_shown_by_identity()
// added_by set to "gone@x.edu", not on the roster: body contains no "gone@x.edu".
#[tokio::test] async fn a_local_crawl_shows_its_file_name_never_its_path()
// json["source"]["kind"] == "file"; json["source"]["file"] == "a.wacz" (or the fixture's name);
// the body text does not contain FIXTURES (the fixtures directory, outside the home).
#[tokio::test] async fn an_unknown_crawl_is_a_json_404()
// "/api/crawls/nope": 404, json["error"] is a string.
// The first 4 characters of a real id: 404. The real id upper-cased: 404.
#[tokio::test] async fn a_crawl_outside_any_collection_still_answers()
// set waczs[0].collection to a slug with no collection record, save: 200, json has no "collection" key.
#[tokio::test] async fn absent_fields_are_omitted_not_null()
// no value in the whole body is JSON null (walk the Value recursively).
#[tokio::test] async fn a_server_lets_any_site_read_a_crawl()
// public_router: header access-control-allow-origin == "*".
#[tokio::test] async fn a_workstation_does_not_let_other_sites_read_a_crawl()
// workstation_router: no access-control-allow-origin header; json["url"] starts with "http://localhost".
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p indice-lib --test json_api`
Expected: FAIL, `/api/crawls/...` answers 404 plain text (no route).

- [ ] **Step 3: Implement `catalog::crawl` and `custody_name`**

Move the field selection from `crawl_page` (`server/crawl.rs:53` to `:190`) into `crawl`, as raw values. Seed pages keep every entry; `replay_url` is `replay_href(ReplayScope::Crawl(id), ts, url)` prefixed with `state.origin`, `None` when that returns `None`. `thumbnail_url` from `thumb_href(...)` prefixed with `state.origin`. `custody_name` is the expression at `crawl.rs:183` to `:188`. The id lookup is `manifest.wacz_by_id(id)` (exact match).

- [ ] **Step 4: Implement the handler and route**

`crawl_api(State(state), Path(id))`: `Manifest::open(&state.index_dir)` (on error `api_failure`), `catalog::crawl`, `None` gives `api_not_found("crawl not found")`, else `Json(record)`, all through `with_public_cors`. Route: `.route("/api/crawls/{id}", get(crawl_api))` next to `/api/search`. `POST /api/crawls/{id}/delete` is a different path, so it does not collide.

- [ ] **Step 5: Run the tests and see them pass**

Run: `cargo test -p indice-lib --test json_api`
Expected: PASS (9 tests).

- [ ] **Step 6: Commit** `src/server/catalog.rs`, `src/server/api.rs`, `src/server/mod.rs`, `tests/json_api.rs`, message "Serve a crawl's public record as JSON at /api/crawls/{id}".

---

### Task 2: Build the crawl page from the crawl record

**Files:**
- Modify: `crates/indice-lib/src/server/crawl.rs:17-230`, `crates/indice-lib/src/collections.rs:135-138`, `crates/indice-lib/src/views/crawl.rs`, every `crates/indice-lib/src/i18n/*.ftl`
- Test: `crates/indice-lib/tests/json_api.rs`

**Interfaces:**
- Consumes: `catalog::crawl`, `CrawlRecord` (Task 1).
- Produces: `views::CrawlPage` gains `status_counts: Vec<(u16, u64)>`, sorted by code. New Fluent keys `meta-status-codes` (the disclosure's summary label, English "All status codes") and `status-code-header` / `status-count-header` (English "Status", "Captures"), in every language file (the parity test enforces this).

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn the_crawl_page_and_its_json_agree()
// GET /crawl/{id} and /api/crawls/{id} for the same crawl. The HTML contains:
// json["name"]; json["sha256"]; json["source"]["file"]; json["added_by"] (custody set as in Task 1);
// every key of json["status_counts"] inside the status table; every seed page's json title.
#[tokio::test] async fn the_crawl_page_shows_a_file_name_never_a_path()
// the /crawl/{id} HTML does not contain FIXTURES.
#[tokio::test] async fn the_crawl_page_lists_every_status_code()
// a crawl whose status_counts has 6 failing codes (set in the manifest and saved):
// all 6 appear in the HTML, inside a <details> element.
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p indice-lib --test json_api the_crawl_page`
Expected: FAIL on the path and on the status table.

- [ ] **Step 3: Change `Source::describe` for `File`** to pass the path's `file_name()` (falling back to the whole string only when there is none) as `$path`. Rename the Fluent argument only if every language file changes with it; otherwise keep `$path`.

- [ ] **Step 4: Rewrite `crawl_page` on `catalog::crawl`**: the handler formats the record's values (dates through `day_in_words`/`date_span`, size through `l10n.size`, review through `review_label`, capture quality through `capture_quality(l10n, &record.status_counts)`) and keeps what is page-only: localized display name, rendered note (`markdown::render` of `record.note`), facets, `can_delete`, chrome. No field of the manifest's `Wacz` is read in `crawl_page` except through the record, apart from the facet scope and the delete check's `added_by`.

- [ ] **Step 5: Add the status table to `views/crawl.rs`**: under the capture-quality row, a `<details>` with `summary` `meta-status-codes` and a two-column table, one row per code, counts through `l10n.number`. Omitted when there are no counts.

- [ ] **Step 6: Run the crate's tests**

Run: `cargo test -p indice-lib`
Expected: PASS, including the existing crawl page and i18n parity tests.

- [ ] **Step 7: Commit** message "Build the crawl page from the record its JSON serves".

---

### Task 3: The collection record, `GET /api/collections/{id}` and the collection page

**Files:**
- Modify: `crates/indice-lib/src/server/catalog.rs`, `api.rs`, `mod.rs` (route), `collection.rs:20-130`, `views/collection.rs`
- Test: `crates/indice-lib/tests/json_api.rs`

**Interfaces:**
- Consumes: `custody_name`, `CollectionRef`, `with_public_cors`, `api_not_found`, `api_failure` (Task 1); the status table view from Task 2, reused.
- Produces, in `catalog.rs`:
  - `struct CollectionRecord { id: String, name: String, description: Option<String>, finding_aid: FindingAid, crawl_count: usize, total_size_bytes: u64, software: Vec<String>, capture_start: Option<String>, capture_end: Option<String>, status_counts: BTreeMap<u16, u64>, created: String, created_by: Option<String>, drafted: Option<DraftedRecord>, annotation_count: usize, crawls: Vec<CrawlSummary>, url: String, api_url: String, replay_url: Option<String>, thumbnail_url: Option<String> }`
  - `struct FindingAid { narrative: Option<String>, curator, creator, dates, rights: Option<String>, subjects: Vec<String> }`
  - `struct DraftedRecord { model: String, service: String, fields: Vec<String>, at: String, reviewed_by: Option<String> }`
  - `struct CrawlSummary { id: String, name: String, crawled: Option<String>, present: bool, remote: bool, page_count: Option<u64>, software: Vec<String>, url: String, api_url: String, thumbnail_url: Option<String> }` (the member list's one-line provenance is built from `page_count` and `software`, as `provenance_summary` does today)
  - `fn collection(state: &AppState, manifest: &Manifest, id: &CollectionId) -> Option<CollectionRecord>`; `crawls` ordered newest first, as the page lists them.
  - handler `collection_api`, route `.route("/api/collections/{id}", get(collection_api))`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn a_collection_answers_with_its_record_and_crawls()
// 200; json["crawl_count"] == 2; json["crawls"].len() == 2, each with "api_url" starting
// "http://indice.test/api/crawls/"; json["capture_start"] <= json["capture_end"], both ISO;
// json["status_counts"] equals the sum of the two crawls' status_counts (fetch both crawl records).
#[tokio::test] async fn a_collection_names_its_creator_never_their_identity()
// created_by set to curator@x.edu on the collection record: json["created_by"] == "Carol Curator", no "curator@x.edu" in body.
#[tokio::test] async fn an_empty_collection_answers()
// a collection created with no crawls (CLI `collection create` equivalent in the library, or a finding aid written directly):
// 200, json["crawl_count"] == 0, no "capture_start", no "status_counts".
#[tokio::test] async fn an_unknown_collection_is_a_json_404()
#[tokio::test] async fn the_collection_page_and_its_json_agree()
// HTML contains json["name"], json["finding_aid"]["curator"] when set, json["created_by"], every crawl's name,
// and every key of json["status_counts"] inside a <details> table.
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p indice-lib --test json_api collection`
Expected: FAIL, no route; page has no status table.

- [ ] **Step 3: Implement `catalog::collection`**, moving the aggregates from `collection_page` (`collection.rs:30-115`): `merged_status_counts`, `collection_software`, the min/max of members' `capture_start`/`capture_end` (as `members_capture_range` does, before formatting), the annotation count the page already computes.

- [ ] **Step 4: Implement `collection_api` and its route**, as `crawl_api`. The slug parses through whatever `collection_page` uses today; an unparseable slug is a `404`.

- [ ] **Step 5: Rewrite `collection_page` on `catalog::collection`**, keeping page-only parts (rendered narrative, facets, crawl-month timeline, `can_delete`, chrome), and add the status table under its capture-quality row.

- [ ] **Step 6: Run the crate's tests**

Run: `cargo test -p indice-lib`
Expected: PASS.

- [ ] **Step 7: Commit** message "Serve a collection's public record as JSON, and build its page from it".

---

### Task 4: `GET /api/collections` and the homepage cards

**Files:**
- Modify: `crates/indice-lib/src/server/catalog.rs`, `api.rs`, `mod.rs` (route), `pages.rs:29-60`
- Test: `crates/indice-lib/tests/json_api.rs`

**Interfaces:**
- Consumes: Task 1's helpers.
- Produces: `struct CollectionSummary { id: String, name: String, description: Option<String>, crawl_count: usize, capture_start: Option<String>, capture_end: Option<String>, has_local: bool, has_remote: bool, url: String, api_url: String, replay_url: Option<String>, thumbnail_url: Option<String> }`; `fn collections(state: &AppState, manifest: &Manifest) -> Vec<CollectionSummary>` in the homepage's order; handler `collections_api` answering `{"collections": [...]}`; route `.route("/api/collections", get(collections_api))`, which shares its path with the guarded `POST /api/collections` exactly as `/api/annotations` does.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn the_collections_list_matches_the_homepage()
// json["collections"].len() == 1; [0]["id"] == "test-collection"; [0]["crawl_count"] == 2;
// [0]["api_url"] == "http://indice.test/api/collections/test-collection"; the homepage HTML contains [0]["name"].
#[tokio::test] async fn listing_collections_does_not_open_the_create_route()
// on the server router, an anonymous POST /api/collections is still refused (403), and GET is 200.
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p indice-lib --test json_api collections`
Expected: FAIL.

- [ ] **Step 3: Implement `catalog::collections`, the handler and the route; rewrite the homepage's card building (`pages.rs:35-60`) on `catalog::collections`**, formatting `capture_start`/`capture_end` with `date_span` as `members_capture_range` does now.

- [ ] **Step 4: Run the crate's tests, including `authz.rs`**

Run: `cargo test -p indice-lib`
Expected: PASS; `every_management_route_demands_the_right_privilege` unchanged and passing.

- [ ] **Step 5: Commit** message "List collections as JSON at /api/collections, from the homepage's record".

---

### Task 5: `GET /api/`, the instance

**Files:**
- Modify: `crates/indice-lib/src/server/catalog.rs`, `api.rs`, `mod.rs` (route), `crates/indice-lib/tests/replay_origin.rs:490-497`
- Test: `crates/indice-lib/tests/json_api.rs`, `tests/replay_origin.rs`

**Interfaces:**
- Consumes: Tasks 1 to 4.
- Produces: `struct InstanceRecord { name: String, indice_version: &'static str, api_version: u32, collection_count: usize, crawl_count: usize, capabilities: Vec<&'static str>, base_url: String, endpoints: Endpoints }`, `struct Endpoints { collections: String, search: String }` (absolute); `name` is the configured `site.name`, else indice's default name the pages show; `indice_version` is `env!("CARGO_PKG_VERSION")`; `fn instance(state: &AppState, manifest: &Manifest) -> InstanceRecord`; handler `instance_api`; route `.route("/api/", get(instance_api))`. Add `/api` (no slash) only if the router does not already redirect or match it; test both.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn the_instance_describes_itself()
// json["api_version"] == 1; json["capabilities"] == ["search"];
// json["indice_version"] == env!("CARGO_PKG_VERSION"); json["collection_count"] == 1; json["crawl_count"] == 2;
// json["base_url"] == "http://indice.test"; json["endpoints"]["collections"] == "http://indice.test/api/collections".
```

In `replay_origin.rs`'s `the_replay_origin_has_no_write_or_page_routes`, add `"/api/"`, `"/api/collections"`, `"/api/collections/x"` and `"/api/crawls/x"` to the GET list.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p indice-lib --test json_api the_instance && cargo test -p indice-lib --test replay_origin`
Expected: `json_api` FAILS; `replay_origin` passes already (the routes are app-only), which is the point of pinning it.

- [ ] **Step 3: Implement `catalog::instance`, the handler and the route.**

- [ ] **Step 4: Run the whole workspace's checks**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace --locked`
Expected: clean and PASS.

- [ ] **Step 5: Commit** message "Describe the instance as JSON at /api/".

---

### Task 6: Docs

**Files:**
- Modify: `site/src/content/docs/docs/reference/api.md`, `DESIGN.md`

- [ ] **Step 1: In `api.md`**, add sections for `GET /api/`, `/api/collections`, `/api/collections/{id}` and `/api/crawls/{id}` before `/api/search`, each with an example response taken from a real run against the test fixtures and a field list in the style of the `/api/search` section. Add a short section stating the contract: unversioned paths, `api_version` in `/api/`, adding a field is not breaking and removing or renaming one is, absent fields are omitted, timestamps ISO 8601, the error shape, and CORS on a server only. Note that `/api/search` predates these conventions: it sends `null` for absent fields and 14-digit timestamps.
- [ ] **Step 2: In `DESIGN.md`**, describe the read model (`server/catalog.rs`) and the rule it enforces: a page and its JSON show the same facts, built from one record. Name the tests that pin it (`the_crawl_page_and_its_json_agree`, `the_collection_page_and_its_json_agree`, `a_crawl_names_who_added_it_never_their_identity`, `a_local_crawl_shows_its_file_name_never_its_path`). Add the four routes wherever DESIGN lists the public routes.
- [ ] **Step 3: Build the site**

Run: `cd site && npm ci && npm run build`
Expected: builds, page count up by none (same page, longer).

- [ ] **Step 4: Commit** message "Document the read-only JSON API". The PR body closes #280 and says that its first line was wrong: `/api/search` was not the only general JSON endpoint, since `/api/annotations` also existed.
