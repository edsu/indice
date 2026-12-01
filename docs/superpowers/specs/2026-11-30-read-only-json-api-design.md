# Read-only JSON API for the instance, collections and crawls: design

Issue: #280, the first part of #329. Date: 2026-11-30.

## Why

A program, another indice instance or an LLM agent that wants to know what an instance holds has to scrape its HTML today. The only general JSON route is `/api/search` (plus `/api/annotations`, and wabac's page lists and replay manifests). #329 adds machine-readable access in steps: this JSON API, then a URL resolver (#281), Memento (#327), a `web-archive.txt` descriptor (#328) and an MCP endpoint (#282). The MCP tools will wrap the functions this work introduces, so the shapes and the code structure chosen here carry through the rest of #329.

Success: a script can list an instance's collections, read one collection and its crawls, and read one crawl's provenance, all as JSON, and every value it gets is one a visitor can already see on the corresponding HTML page.

## Goals

- `GET /api/`: the instance. Its name, indice version, API version, counts of collections and crawls, the capabilities it serves, its base URL and the URLs of the other API routes.
- `GET /api/collections`: every collection, with what the homepage card shows.
- `GET /api/collections/{id}`: one collection, with what its page shows, including its member crawls.
- `GET /api/crawls/{id}`: one crawl, with what its page shows.
- **The JSON is congruent with the HTML.** Each JSON record and its page show the same facts. A field is added to both or to neither.
- Every record carries absolute URLs (its HTML page, replay, thumbnail), so a client can open a result without knowing indice's URL scheme.
- The shapes are documented on indice.page and kept stable.
- A page on another site can read the API from a server (CORS).

## Non-goals

- Write routes. Creating collections and adding crawls stay in the workroom and the existing guarded `POST` routes.
- Resolving a URL to its captures: #281.
- The descriptor at `/.well-known/web-archive.txt`: #328. `/api/` is the live, indice-specific view underneath it.
- The search index's browse aids on the HTML pages: facet panels and the crawl-month timeline. These come from the index, not the record, and `/api/search` already returns facets.
- Per-collection visibility. indice has none: an instance is open or wholly behind forward auth, and the API follows the same rule as the pages.
- Translating the API. Like `/api/search`, it returns raw values and English keys; the pages do the formatting and translation.

## Anti-goals

- **A JSON field that shows something the page hides.** The stored `added_by`, `created_by` and `updated_by` identities, a Browsertrix source's org, item or collection ids beyond what the page shows, a file's location on the server. Any of these in the JSON is a failure even if the route works.
- **Two places deciding what is public.** If the page and the JSON compute a value separately, they will drift.
- **Tying the API to the storage format.** Renaming a field in `waczs.json` must not change the API, and the manifest's legacy aliases (`path` for `source`) must not appear in it.

## Constraints

- indice-lib stays UI-free in the AGENTS.md sense; the read model is server code (it needs the roster to resolve custody names), so it lives under `server/`.
- No new dependencies. serde and axum's `Json` are already in use.
- The routes join the public router next to `/api/search` (`server/mod.rs:826`), so they get the same request timeout, in-flight cap and per-client rate limits. A path shared with a guarded `POST` (as `/api/collections` will be) already works: `/api/annotations` has a public `GET` at `mod.rs:828` and a guarded `POST` at `mod.rs:897`.
- `AppState::public_cors` (`server/mod.rs:502`) already decides cross-site reads: `*` on a server, none on a workstation, whose archive may be private.

## Approaches

1. **One read model used by both the pages and the JSON** (chosen). A new module, `server/catalog.rs`, has functions such as `instance`, `collections`, `collection` and `crawl` that return plain `Serialize` structs holding exactly what is public, already resolved: custody as display names, the source reduced to what may be shown, raw dates and sizes. The `/api/...` handlers serialize them. `crawl_page`, `collection_page` and the homepage build their views from the same structs, adding only formatting and translation. Congruence holds by construction, and #282's MCP tools call the same functions. Cost: refactoring the page handlers, chiefly `crawl_page`'s inline provenance assembly (`server/crawl.rs:53` to `:190`).
2. **Separate JSON handlers kept in line by a test.** Smaller and leaves the pages alone, but two places decide what is public. A test can catch a field missing from one side; it cannot catch a value, such as the custody name or the source, computed differently on each.
3. **Serialize the manifest's `Wacz` and `Collection` with hidden fields skipped.** Rejected: it ties the API to the storage format (anti-goal above).

Ed chose 1.

## Decisions

### What each record holds

The rule is congruence: each record holds what its page shows, as raw values.

- **Crawl** (`/api/crawls/{id}`, mirroring `crawl_page`): id, name and original name, description, the crawl note, the collection (id, name, URL), the seed pages (title, URL, timestamp, replay URL), the provenance the page lists (software, operator, user agent, robots, host, `isPartOf`, `conformsTo`, keywords, licenses, status counts, Browsertrix host, review rating and item id, Archive-It host, collection title, crawl id and WARC count, nested WACZ count, WACZ modified time, page count), the source, size in bytes, SHA-256, crawl date, date indexed, whether the file is present, whether it is remote, the capture range, custody, and the page, replay and thumbnail URLs.
- **Collection** (`/api/collections/{id}`, mirroring `collection_page`): id, name, description, the finding aid (narrative, curator, creator, dates, rights, subjects), the aggregates the page shows (member count, total size, software, capture range, capture quality from merged status counts), created date, custody (created by), the drafted-description note the page shows (model, service, fields, when, reviewed by), annotation count, the members as summaries (below), and the page, replay and thumbnail URLs.
- **Member crawl summary** (in a collection, mirroring the page's member list): id, name, crawl date, present, remote, the one-line provenance the page shows, and the crawl's API, page and thumbnail URLs.
- **Collection summary** (`/api/collections`, mirroring the homepage card): id, name, description, crawl count, capture range, whether it has local and remote crawls, and the API, page, replay and thumbnail URLs.

### A change to the pages

Congruence runs both ways, so the pages change where the record does: **a local file's source shows its file name only, on the page and in the JSON.** `Source::describe` (`collections.rs:135`) prints the stored path, which is absolute for a WACZ indexed from outside the home folder, so a public page can show the server's directory layout today.

The crawl page already shows the capture range (`meta-capture-dates`, from `capture_range`), so the JSON's capture range needs no page change.

**Status counts are shown in full on both.** The crawl and collection pages show a capture-quality summary today (`capture_quality`, `server/util.rs:512`: the total, the share of 2xx/3xx, at most four failing codes). The JSON carries the full histogram (each status code and its count; merged across members for a collection), and each page keeps its summary line and adds the full table under it, collapsed by default. Ed's decision: one rule, the same facts on both.

### Custody

`added_by`, `created_by` and `updated_by` appear as the display name the roster resolves them to, exactly as the pages show them, never as the stored identity.

### Values

- Timestamps in ISO 8601 (UTC). The manifest's 14-digit capture timestamps are converted; RFC 3339 dates are passed through. `/collection/{id}/pages` already returns ISO 8601.
- Sizes in bytes, counts as numbers, hashes in full.
- The crawl note and the collection narrative as their Markdown source, not rendered HTML, documented as Markdown. The page renders them; a client can too, and no client is handed HTML to inject.
- A field with no value is omitted, not `null`, as the annotation DTOs do (`skip_serializing_if`). `/api/search` sends `null` instead; it stays as it is, since changing it would break its clients, and the reference page documents the difference. (My call.)

### URLs

Every URL in a response is absolute, built from `AppState::origin` (`server/mod.rs:796`): the site URL on a server, `http://localhost:{port}` on a workstation. Annotation ids already use it, so the instance has one base URL everywhere. (My call.)

### Versioning

The paths are unversioned, like `/api/search`. `/api/` reports `api_version`, starting at `1`. Adding a field is not a breaking change; removing or renaming one is, and bumps the version. The documented shapes are the contract.

### Capabilities

`/api/` lists what the instance serves, starting with `search`. #281, #327 and #282 each add their entry when they land.

### Errors

The existing routes answer errors as translated plain text, so these routes set the JSON shape: `{"error": "<English message>"}`, plus `"reference"` (the request id `error_response` already logs the cause under) on a `500`. An unknown collection or crawl id is a `404`, and a failure reading the manifest a `500`. English, like the rest of the API, so clients can match on it. (My call.)

### Cross-site reads

Each route sends `Access-Control-Allow-Origin` from `public_cors`: `*` on a server, nothing on a workstation.

### Docs

- A reference page on indice.page for the JSON API, covering these routes and the existing `/api/search`, with each shape and the stability rule.
- DESIGN.md: the read model, the congruence rule, and where the routes sit.
- #280's description says `/api/search` is the only general JSON endpoint; the PR body should correct that.

## Left to the builder

- Struct and function names in `server/catalog.rs`, and how the page handlers consume the structs.
- How the read model is shared between handlers (taking `&AppState`, or the manifest plus the roster and home).
- Test layout. The tests must pin: each route's shape against a fixture; custody as a display name, never a `SubjectId`; a local file outside the home folder showing only its file name on both the page and the JSON; the full status-count table on both pages; CORS present on a server and absent on a workstation; a `404` for an unknown id; and absolute URLs on both shapes.
- The order of the refactor. All three pages (crawl, collection, homepage cards) move onto the read model in this change; how that is split into commits is the builder's call.
