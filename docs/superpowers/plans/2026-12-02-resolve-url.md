# Resolve a URL to its captures Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `GET /api/resolve?url=` lists every capture of one exact URL across the instance's crawls, through a resolver Memento and MCP will reuse.

**Architecture:** A new `SearchIndex::captures` reads every page document whose raw `url` term matches. `catalog::resolve` turns those hits into plain records, joined to the manifest for crawl and collection names, ordered and limited. `api::resolve_api` serializes it with #280's conventions.

**Tech Stack:** Rust, axum, Tantivy, serde, `time` (already a dependency).

**Spec:** `docs/superpowers/specs/2026-12-02-resolve-url-design.md`

## Global Constraints

- Exact match on the stored URL; no normalization of any kind.
- Page documents only (`doc_type` = `page`).
- `limit` default 100, maximum 1000; `total` exact.
- No `null` in any answer; absent values are left out (`skip_serializing_if`).
- Every URL absolute, from `AppState::origin`; timestamps ISO 8601 via `util::ts_to_iso`.
- Errors as `{"error": …}` through the existing `api_error` / `api_failure`; CORS via `with_public_cors`.
- Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked` before each commit. No lint suppressions.

## Review Focus

1. A URL captured more than 1,000 times: `total` must count all of them and nearest-first must consider all of them, not the first 1,000 Tantivy returns.
2. A URL holding `&`, `#`, `%` or spaces, sent percent-encoded in `url=`: the decoded value is what is matched.
3. A hit whose crawl is no longer in the manifest (index and manifest out of step): skipped, not a 500, and not counted in `total`.
4. A `datetime` that parses but is out of range (`99999999999999`, month 13): a `400`, never a panic.
5. A stored URL replay can't open (not http(s)): the capture is listed without `replay_url`.

---

### Task 1: `SearchIndex::captures`

**Files:**
- Modify: `crates/indice-lib/src/search/query.rs` (new method beside `pages`)
- Modify: `crates/indice-lib/src/search/types.rs` (new `CaptureHit`)
- Test: `crates/indice-lib/src/search/tests.rs`

**Interfaces:**
- Produces: `pub struct CaptureHit { pub url: String, pub timestamp: String, pub title: String, pub status: Option<u16>, pub crawl_id: String }` and `pub fn captures(&self, url: &str) -> Result<Vec<CaptureHit>>` on `SearchIndex`. Every matching page document, unordered, uncapped. `timestamp` is the stored 14-digit form.

- [ ] **Step 1: Write the failing tests** in `search/tests.rs`, indexing pages with the existing `Page` builder:
  - `captures_finds_one_url_in_every_crawl`: the same URL in crawls `c1` and `c2` (different collections) plus another URL; `captures("https://ex.test/a")` returns two hits with crawl ids `{c1, c2}`.
  - `captures_match_the_stored_url_exactly`: a page at `https://ex.test/a`; `captures` of `http://ex.test/a`, `https://ex.test/a/` and `https://EX.test/a` each return nothing.
  - `captures_are_pages_only`: an annotation document for the same URL (as `annotation_is_searchable_and_upsertable_by_id` adds one) is not returned.
  - `captures_returns_every_match`: 1,500 pages with the same URL and distinct timestamps; `captures` returns 1,500.
- [ ] **Step 2: Run** `cargo test -p indice-lib --lib captures` — Expected: FAIL, `captures` not found.
- [ ] **Step 3: Implement.** A `BooleanQuery` of the `url` term and `doc_type` = `page`, as in `pages`; collect every match (count first, or a `DocSetCollector`), then read the stored fields. `status` from the stored `u64` field when present.
- [ ] **Step 4: Run** `cargo test -p indice-lib --lib captures` — Expected: PASS.
- [ ] **Step 5: Commit** `Add an exact-URL capture lookup to the search index`.

### Task 2: The resolver and `GET /api/resolve`

**Files:**
- Modify: `crates/indice-lib/src/server/catalog.rs` (records, `resolve`, `parse_datetime`)
- Modify: `crates/indice-lib/src/server/api.rs` (`resolve_api`)
- Modify: `crates/indice-lib/src/server/mod.rs` (route `/api/resolve`, above the `/api/{*rest}` fallback)
- Modify: `crates/indice-lib/src/server/i18n.rs` (`same_for_every_language`: add `["", "api", "resolve"]`)
- Test: `crates/indice-lib/tests/json_api.rs`, `crates/indice-lib/tests/replay_origin.rs` (add `/api/resolve?url=x` to the GET list), `crates/indice-lib/src/server/tests.rs` (Vary, `parse_datetime`)

**Interfaces:**
- Consumes: `SearchIndex::captures`, `CaptureHit` (Task 1).
- Produces, for #327 and #282:
  - `pub(super) struct CaptureRecord { url, timestamp, status: Option<u16>, title: Option<String>, crawl: CrawlRef, collection: CollectionRef, replay_url: Option<String> }`, with `CrawlRef { id, name, url, api_url }` shaped like the existing `CollectionRef`.
  - `pub(super) struct CaptureList { url: String, total: usize, captures: Vec<CaptureRecord> }`, fields in that order.
  - `pub(super) fn resolve(state: &AppState, manifest: &Manifest, url: &str, hits: Vec<CaptureHit>, near: Option<OffsetDateTime>, limit: usize) -> CaptureList`.
  - `fn order(hits: &mut [CaptureHit], near: Option<OffsetDateTime>)`, private to `catalog`, so the ordering is tested without an index.
  - `pub(super) fn parse_datetime(s: &str) -> Option<OffsetDateTime>`: RFC 3339 (`crate::timestamp::parse`), `YYYY-MM-DD`, or 4 to 14 digits padded from `19700101000000`'s tail (`2025` → `20250101000000`), validated as a real date and time.
  - `replay_url` from `replay_href(ReplayScope::Crawl(id), ts, url)`, made absolute.

- [ ] **Step 1: Write the failing tests.** In `json_api.rs`, with a home holding `a.wacz` in "Test Collection" and a copy of it (renamed, so a different crawl id) in "Other Collection":
  - `a_url_resolves_to_its_captures_in_every_crawl`: `total == 2`; each capture's `url` equals the one asked; `crawl.api_url` and `collection.api_url` are absolute and answer `200`; `replay_url` starts with `http://indice.test/crawl/`; timestamps are ISO; no `null`.
  - `a_datetime_in_each_form_is_accepted`: `datetime=` as RFC 3339, `YYYY-MM-DD`, 14 digits and 4 digits each answers `200` with `total == 2`.
  - `a_url_with_no_captures_is_an_empty_list`: `200`, `total == 0`, `captures == []`; also for the `http://` form of a captured `https://` URL.
  - `resolve_needs_a_url_and_a_real_datetime`: no `url`, empty `url`, `datetime=2025-13-01`, `datetime=99999999999999`, `datetime=soon` each a JSON `400` with CORS.
  - `resolve_limits_but_counts_everything`: `limit=1` gives one capture and `total == 2`; `limit=5000` is treated as 1,000.
  - `the_instance_lists_resolve`: `/api/` has `endpoints.resolve == "http://indice.test/api/resolve"`.
  - `a_server_lets_any_site_resolve_a_url`: `Access-Control-Allow-Origin: *` on the public router, none on the workstation router.
  In `server/tests.rs`: `/api/resolve` sends no `Vary: Accept-Language` (beside the existing Vary tests); `parse_datetime` unit cases for each form and each rejection; and `captures_order_oldest_first_or_nearest`, on hits with timestamps `20200101000000`, `20220101000000`, `20240101000000`: no `near` gives that order, `near` = 2023-07-01 gives 2024, 2022, 2020, and `near` = 2021-01-01 (equidistant from 2020 and 2022) puts 2020 before 2022.
- [ ] **Step 2: Run** `cargo test -p indice-lib --test json_api resolve` and `cargo test -p indice-lib --lib parse_datetime captures_order` (two runs, one filter each) — Expected: FAIL (404 from the fallback; missing function).
- [ ] **Step 3: Implement** `parse_datetime`, the records and `resolve` in `catalog.rs`: drop hits whose crawl or collection the manifest doesn't hold, set `total` from what remains, `order` them (oldest first by the 14-digit string, or by absolute distance from `near`, ties to the earlier), truncate to `limit`. Then `resolve_api` in `api.rs`: `Result<Query<ResolveParams>, QueryRejection>` mapped to `api_error`, `limit.unwrap_or(100).min(1000)`, `state.read_index(|s| s.captures(&url))`, `Manifest::open`, `api_failure` for either error, `with_public_cors`. Add `resolve` to `Endpoints`, the route, and the Vary rule.
- [ ] **Step 4: Run** `cargo test -p indice-lib --test json_api`, `--test replay_origin`, and `--lib` — Expected: PASS.
- [ ] **Step 5: Commit** `Resolve a URL to its captures: GET /api/resolve`.

### Task 3: Docs

**Files:**
- Modify: `site/src/content/docs/docs/reference/api.md` (a `GET /api/resolve` section after `GET /api/crawls/{id}`, with an example from a real run against a scratch home, using `https://archive.example.org` as the origin; add `resolve` to the `GET /api/` example's `endpoints`)
- Modify: `DESIGN.md` (routes table row; a paragraph in "The read-only JSON API" on the resolver, its exact-match rule, and why it is built on the search index, citing Task 1 and 2 test names)

- [ ] **Step 1:** Write both, stating the exact-match rule in one sentence and the redirect case (a URL captured only as an empty-bodied redirect is not found).
- [ ] **Step 2: Run** `npm run build` in `site/` — Expected: builds with no broken links.
- [ ] **Step 3: Commit** `Document GET /api/resolve`.
