# MCP Endpoint Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Serve a stateless, read-only MCP endpoint at `POST /api/mcp` whose six tools return the same records as the `/api/` routes.

**Architecture:** A new `server/mcp.rs` holds an rmcp `ServerHandler` with six `#[tool]` methods, each calling the `server/catalog.rs` function its `/api/` route calls. rmcp's `StreamableHttpService`, in stateless JSON mode, is mounted with `route_service` in the read router, so it inherits `limit_quick`, the timeout, the CSRF guard and `loopback_only`. Search's inline JSON moves into `catalog::search` first, so both sides share one builder.

**Tech Stack:** Rust, axum, rmcp 3.13 (`server`, `macros`, `transport-streamable-http-server`), schemars (via rmcp), tokio.

**Spec:** `docs/superpowers/specs/2026-12-10-mcp-endpoint-design.md`

## Global Constraints

- rmcp `3.13`, `default-features = false`, features `server`, `macros`, `transport-streamable-http-server`. Commit `Cargo.lock`. `cargo deny check advisories` passes.
- `StreamableHttpServerConfig`: `legacy_session_mode: false`, `json_response: true`, `max_request_body_bytes: 64 * 1024`, `disable_allowed_hosts()`. No `session_store`.
- Six tools, exactly: `get_instance`, `search`, `list_collections`, `get_collection`, `get_crawl`, `resolve_url`. No `list_crawls`, no `get_page`, no write tools.
- Bounds are the routes': `search` limit default 20, max 200; `resolve_url` limit default 100, max 1000. Error messages are the routes' own English text.
- Mounted in the read router, not the management router. The CSRF guard stays in front; no CORS headers on `/api/mcp`.
- Tool names and arguments never reach the log.
- No new `#[allow(...)]` of any lint. If clippy fires, fix it or stop and raise it.
- Docs describe how indice works now. DESIGN cites tests, not issues.
- Commit trailer: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Ask Ed before every commit.

## Review Focus

1. **rmcp's own logging.** rmcp emits `tracing` events; if any at INFO or DEBUG carries a request's params, a searched query or looked-up URL lands in the log under `-v`. Expected: none does, or indice's default filter quiets `rmcp` (Task 2, `tool_arguments_stay_out_of_the_log`, run at DEBUG).
2. **A `tools/call` with no `initialize` first.** Stateless clients may skip the handshake. Expected: answered (Task 2, `a_tool_call_needs_no_handshake`).
3. **Older protocol versions.** Most clients today speak `2025-03-26` or `2025-06-18`, not `2026-07-28`. Expected: both answered statelessly (Task 2 helper sends `2025-06-18`; `the_2026_protocol_is_answered_too`).
4. **A record that `serde` and `schemars` disagree on.** A field with `skip_serializing_if` or a custom serializer can make the output schema promise a field that is absent. Expected: every tool's output validates against its own published schema (Task 3, `every_tool_output_matches_its_schema`).
5. **Unicode and odd URLs through `resolve_url`.** Expected: the same answer as `/api/resolve` for a URL with a fragment, a query and non-ASCII (Task 3, `resolve_url_matches_the_route_for_odd_urls`).

---

### Task 1: `catalog::search` and the shared checks

**Files:**
- Modify: `crates/indice-lib/src/server/catalog.rs`
- Modify: `crates/indice-lib/src/server/api.rs:21-71, 164-193`
- Modify: `crates/indice-lib/src/server/util.rs:299` (only if the message helper lands here)
- Test: `crates/indice-lib/tests/integration.rs` (existing `/api/search` tests), new unit test in `catalog.rs`

**Interfaces:**
- Produces:
  - `pub(super) struct SearchResults { total, capped, results: Vec<SearchHit>, facets: Vec<FacetGroup> }` with `SearchHit` and `FacetGroup`/`FacetBucket` holding exactly today's JSON fields, in today's order (`doc_type, url, domain, timestamp, title, author, crawl_id, crawl_name, collection, snippet, capture_count, status`; facets `field, label, buckets[{value, count}]`). `#[derive(Serialize)]`.
  - `pub(super) async fn search(state: &AppState, query: String, limit: Option<usize>) -> Result<SearchResults, Refusal>`, applying the length check and `limit.unwrap_or(20).min(200)`.
  - `pub(super) async fn resolve_captures(state: &AppState, url: String, datetime: Option<&str>, limit: Option<usize>) -> Result<CaptureList, Refusal>`, applying the empty-url check, the `datetime` check and `limit.unwrap_or(100).min(1000)`. `resolve_answer` becomes a thin wrapper.
  - `pub(super) enum Refusal { Bad(String), NotFound(&'static str), Failed(anyhow::Error) }` — what a check or lookup refuses with. `api.rs` maps it to `api_error` / `api_not_found` / `api_failure`; Task 3 maps it to tool errors.
  - `pub(super) fn query_too_long_message(q: &str) -> Option<String>`: the English text `query_too_long` sends, so `query_too_long` builds its `Response` from it and the message exists once.

- [ ] **Step 1: Pin today's search fields.** Add `search_api_keeps_its_fields` to `tests/integration.rs`: GET `/api/search?q=example` on the fixture home, parse it, and assert the top-level key set is `{total, capped, results, facets}`, the first result's key set is the twelve above, and a facet group's is `{field, label, buckets}` with buckets `{value, count}`. Key *sets*, not order: today's `json!` output is alphabetical (serde_json has no `preserve_order` here) and JSON objects are unordered, so the struct may emit them in the logical order the other records use. Say so in the commit body.
- [ ] **Step 2: Run it; it passes on today's code** (it pins existing behaviour, the safety net for a refactor). Run: `cargo test -p indice-lib --test integration search_api` Expected: PASS.
- [ ] **Step 3: Move the builder** into `catalog::search` / `catalog::resolve_captures` and `Refusal` as above; `search_api` and `resolve_answer` call them.
- [ ] **Step 4: Run the search, resolve and errors tests.** Run: `cargo test -p indice-lib --test integration --test json_api --test memento --test errors` Expected: PASS, unchanged.
- [ ] **Step 5: fmt, clippy, full suite, then ask Ed and commit** `Build search results in catalog, as the other records are`.

### Task 2: `/api/mcp` with `get_instance`, and its transport

**Files:**
- Modify: `Cargo.toml` (workspace dep `rmcp`), `crates/indice-lib/Cargo.toml`, `Cargo.lock`
- Create: `crates/indice-lib/src/server/mcp.rs`
- Modify: `crates/indice-lib/src/server/mod.rs` (mount in the read router, after `/api/search`), `crates/indice-lib/src/server/catalog.rs` (`InstanceRecord`: `"mcp"` in `capabilities`, `Endpoints.mcp`; `#[derive(schemars::JsonSchema)]` on `InstanceRecord`, `Endpoints`)
- Modify: `crates/indice-bin/src/main.rs:985` only if Step 9 finds rmcp logging params
- Create: `crates/indice-lib/tests/mcp.rs`
- Modify: `crates/indice-lib/tests/limits.rs`

**Interfaces:**
- Consumes: `catalog::instance`.
- Produces:
  - `pub(super) struct Mcp { state: Arc<AppState>, tool_router: ToolRouter<Self> }` with `#[tool_router]` and `#[tool_handler]`; `get_info` returns tools capability, server name `"indice"`, version `CARGO_PKG_VERSION`, and instructions naming `site.name`.
  - `pub(super) fn service(state: Arc<AppState>) -> StreamableHttpService<Mcp, LocalSessionManager>` with the Global Constraints config.
  - `pub(super) const PATH: &str = "/api/mcp";`
  - In `tests/mcp.rs`: `async fn mcp(app: Router, method: &str, params: Value) -> (StatusCode, Value)` posting `{"jsonrpc":"2.0","id":1,method,params}` with `Content-Type: application/json`, `Accept: application/json, text/event-stream`, `MCP-Protocol-Version: 2025-06-18`, and returning the parsed JSON body; and `async fn call_tool(app, name, args) -> Value` returning `result`.

- [ ] **Step 1: Write the failing tests** in `tests/mcp.rs` (same home/router helpers as `tests/web_archive.rs`):
  - `tools_list_names_the_tools`: `tools/list` returns tools named exactly `["get_instance"]` in this task (Task 3 extends to six), each with an `inputSchema` object.
  - `a_tool_call_needs_no_handshake`: `tools/call get_instance {}` with no prior `initialize` returns a result, not an error.
  - `get_instance_is_the_instance_record`: its `structuredContent` equals the JSON of `GET /api/` on the same home, value for value, and its first `content` item is text that parses to the same value.
  - `the_2026_protocol_is_answered_too`: the same call with `MCP-Protocol-Version: 2026-07-28` and the `_meta` fields rmcp's `test_streamable_http_json_response.rs` sends is answered.
  - `the_api_index_lists_mcp`: `GET /api/` has `"mcp"` in `capabilities` and `endpoints.mcp == "http://indice.test/api/mcp"`.
  - `a_server_answers_whatever_the_host`: on the server router, `Host: internal-name:8080` is answered 200.
  - `a_workstation_refuses_a_rebound_host`: on a workstation router, `Host: evil.example` is refused (the status `loopback_only` gives other routes; assert it equals `GET /api/` with the same Host).
  - `a_cross_site_post_is_refused`: `Origin: https://other.example` on the server is 403; no `Origin` is 200.
  - `a_large_body_is_refused`: a 65 KiB body is 413.
  - `identity_headers_change_nothing`: the `get_instance` result is the same with and without `X-Forwarded-Email` plus the secret.
  - `get_is_not_a_tool_call`: `GET /api/mcp` returns 405 (if rmcp's stateless GET answers otherwise, pin what it answers and say why in the test's doc comment), and is never 200.
  - `tool_arguments_stay_out_of_the_log`: with a global `tracing` subscriber at DEBUG writing to a buffer (as `tests/errors.rs` does), call `tools/call get_instance` with an extra argument `{"marker":"zz-secret-marker-zz"}`; assert the buffer never contains the marker.
  - In `tests/limits.rs`, `mcp_is_limited_like_other_reads`: as `the_descriptor_is_limited_like_other_reads`, but POSTing a `tools/list` body.
- [ ] **Step 2: Run; all fail** (404 or compile errors on missing `PATH`). Run: `cargo test -p indice-lib --test mcp --test limits mcp` Expected: FAIL.
- [ ] **Step 3: Add rmcp** and measure: `cargo tree -p indice-lib -e normal | grep -c .` before and after, and `cargo deny check advisories`. Record the counts for the PR body.
- [ ] **Step 4: Implement `mcp.rs`** and mount with `.route_service(mcp::PATH, mcp::service(state.clone()))` in the read router, plus the `catalog::instance` fields.
- [ ] **Step 5: Run the tests.** Expected: PASS except possibly the log test.
- [ ] **Step 6: Check rmcp's logging.** `grep -rn 'tracing::\(info\|debug\|trace\)!' ~/.cargo/registry/src/*/rmcp-3.13.0/src/transport/streamable_http_server ~/.cargo/registry/src/*/rmcp-3.13.0/src/service*` and read what each prints. If any prints params or bodies, add `.add_directive("rmcp=warn".parse().unwrap())` in `indice-bin`'s default filter with a comment saying why, and make the test's subscriber use the same directive by moving the directive list into a `pub fn` in `indice-lib` that both call. If none does, say so in the test's doc comment.
- [ ] **Step 7: fmt, clippy, full suite, then ask Ed and commit** `Serve an MCP endpoint at /api/mcp`.

### Task 3: The other five tools

**Files:**
- Modify: `crates/indice-lib/src/server/mcp.rs`, `crates/indice-lib/src/server/catalog.rs` (`JsonSchema` derives on `SearchResults` and its parts, `CollectionSummary`, `CollectionRecord`, `CrawlRecord`, `CaptureList` and everything they contain)
- Test: `crates/indice-lib/tests/mcp.rs`

**Interfaces:**
- Consumes: Task 1's `catalog::search`, `catalog::resolve_captures`, `Refusal`; `catalog::collections`, `catalog::collection`, `catalog::crawl`.
- Produces: argument structs `SearchArgs { query: String, limit: Option<usize> }`, `IdArgs { id: String }`, `ResolveArgs { url: String, datetime: Option<String>, limit: Option<usize> }`, each `Deserialize + JsonSchema` with a `#[schemars(description = …)]` per field; `list_collections` returns `{ "collections": [...] }` (the route's wrapper struct, moved to `catalog` as `CollectionList`).
- A `Refusal` becomes a tool error: `CallToolResult` with `isError: true` and one text item holding the message; `Refusal::Failed` logs as `api_failure` does and says `internal error` plus the request reference when there is one.

- [ ] **Step 1: Write the failing tests:**
  - Extend `tools_list_names_the_tools` to exactly the six names.
  - `each_tool_matches_its_route`: for each pair, `structuredContent` equals the route's JSON: `search {"query":"example"}` ↔ `/api/search?q=example`; `list_collections {}` ↔ `/api/collections`; `get_collection {"id":"test-collection"}` ↔ `/api/collections/test-collection`; `get_crawl {"id": <a.wacz id>}` ↔ `/api/crawls/<id>`; `resolve_url {"url": <a fixture page URL>}` ↔ `/api/resolve?url=<encoded>`.
  - `limits_are_the_routes`: `search {"query":"example","limit":1000}` returns no more results than `/api/search?q=example&limit=1000`.
  - `refusals_are_tool_errors`: `get_crawl {"id":"nope"}` → `isError: true`, text `crawl not found`; `get_collection {"id":"nope"}` → `collection not found`; `resolve_url {"url":"x","datetime":"soon"}` → `datetime is not a date`; `resolve_url {"url":""}` → `url is required`; `search` with a query over the length limit → the same text as `/api/search` sends. The JSON-RPC response itself has no `error`.
  - `every_tool_output_matches_its_schema`: for each tool, take its `outputSchema` from `tools/list` and check every key in `structuredContent` is in the schema's `properties` and every `required` key is present (recursively for objects; enough to catch a serde/schemars mismatch without a validator crate).
  - `resolve_url_matches_the_route_for_odd_urls`: `resolve_url` and `/api/resolve` agree for `http://example.com/a?b=1#c`, `http://例え.jp/ü` and a URL with a trailing space.
- [ ] **Step 2: Run; they fail.** Run: `cargo test -p indice-lib --test mcp` Expected: FAIL on the new tests.
- [ ] **Step 3: Implement the five tools**, each a few lines calling catalog and returning `Json<T>` or a tool error. Descriptions say what the record holds and how it relates to the others (e.g. `resolve_url` takes an exact URL, `search` takes words; `get_collection` lists the collection's crawls).
- [ ] **Step 4: Run.** Expected: PASS.
- [ ] **Step 5: fmt, clippy, full suite, then ask Ed and commit** `Give the MCP endpoint the API's other records`.

### Task 4: Fuzz `/api/mcp`

**Files:**
- Create: `fuzz/fuzz_targets/mcp.rs`; modify `fuzz/Cargo.toml` (`[[bin]] mcp`), `fuzz/seed.sh`, `fuzz/README.md`
- Modify: `crates/indice-lib/src/fuzz.rs` (`pub fn mcp(data: &[u8])`), `crates/indice-lib/src/server/mcp.rs` or `util.rs` (`pub(crate) fn fuzz_mcp`)
- Modify: `.github/workflows/fuzz.yml` (`paths:` gains `crates/indice-lib/src/server/mcp.rs` and `crates/indice-lib/src/server/api.rs`; the target matrix gains `mcp`)

**Interfaces:**
- `pub fn mcp(data: &[u8])`: builds once (`OnceLock`) a current-thread tokio runtime and a server router over an empty temp home with a roster, then posts `data` as the body of `POST /api/mcp` with the helper's headers. Asserts the status is never 5xx and the call returns (no panic). Also asserts `loggable_path("/api/mcp") == "/api/mcp"`, so a future change that logs more of it is caught.

- [ ] **Step 1:** Write the target and three seeds in `seed.sh`: a `tools/list` body, a `tools/call search` body, and a `tools/call resolve_url` body with a long non-ASCII URL.
- [ ] **Step 2:** Run it 60 seconds: `cargo +nightly fuzz run mcp -- -max_total_time=60`. Expected: no crash. Note the exec/s for the PR body (a slow target may need its `-max_total_time` lowered in the workflow).
- [ ] **Step 3: Ask Ed and commit** `Fuzz the MCP endpoint`.

### Task 5: Docs

**Files:**
- Modify: `site/src/content/docs/docs/reference/api.md`, `DESIGN.md`, `README.md` (only if it lists the API's routes)

- [ ] **Step 1: API reference.** A `POST /api/mcp` section after the Memento routes: what it is, the six tools with their arguments and the route each shares, that it is stateless and needs no handshake, how to point a client at it (an HTTP MCP client config naming the URL), that a private instance's proxy login keeps agents out, and a real `tools/list` request and trimmed response captured with `curl` from a local `indice serve --bind 127.0.0.1:9123`. Add `mcp` to the `GET /api/` example's `capabilities` and `endpoints`.
- [ ] **Step 2: DESIGN.** The route in the routes table; a paragraph on MCP wrapping the catalog functions rather than standing beside them, why rmcp's `Host` check is off and what guards cover it, and why the CSRF guard stays in front, each citing its test from Tasks 2 and 3.
- [ ] **Step 3:** Build the site's docs check if one exists (`grep -n '"check\|"build' site/package.json`), else skip and say so.
- [ ] **Step 4: Ask Ed and commit** `Document the MCP endpoint`.
