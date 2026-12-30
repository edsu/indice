# indice - Design Document

indice is a minimal, high-performance web archive server written in Rust. It provides full-text search over WACZ collections and serves them for in-browser replay via the ReplayWebPage/wabac.js service worker in **WACZ-direct mode** - the mode where the browser reads the archive directly, without a server-side proxy interpreting individual resource requests.

A guiding design goal is **range**: indice should serve small, local, and private use - an individual indexing a handful of their own WACZ files on a laptop, with nothing sent to a hosted service - and use the same model to scale up toward institutional collections. Peer tools like SHINE and SolrWayback assume the infrastructure of a large web archive (a Solr cluster); indice deliberately does not, so it fits both ends of that range. This is why it ships as one binary with an embedded index, and why the two-level collection model (below) is built to serve both a solo curator and an institution reorganizing TBs of WARC.

Scope:
- Index WACZ files into a local full-text search index
- Serve WACZ files with byte-range support so wabac.js can read them directly
- Implement full-text search with hit-highlighted snippets
- Surface WACZ metadata (title, description, crawl date, seed pages) on the homepage
- Ship as a single self-contained binary (no Solr, no Elasticsearch, no separate database server)

---

## Architecture Overview

```
indice index <files>                  indice serve
       │                                       │
       ▼                                       ▼
  [Indexing pipeline]               [Axum HTTP server]
       │                                       │
       ├── HTML text ──► Tantivy              ├── GET /             → homepage
       ├── WACZ metadata ──► Tantivy          ├── GET /search?q=    → search results
       └── manifest ───► waczs.json           ├── GET /api/search   → search JSON
                                              ├── GET /api/…        → instance, collection, crawl JSON
                                              ├── GET /files/{id}   → WACZ byte-range
                                              └── GET /crawl/{id}/{ts}/{url} → viewer
                                                     │ frames
                                                     ▼
                                     [replay listener, its own origin]
                                              ├── GET /replay-frame → replay frame
                                              ├── GET /replay/*     → ReplayWeb.page
                                              └── GET /files/{id}   → WACZ byte-range
```

Replay is handled entirely by the wabac.js service worker running in the browser. The service worker reads the WACZ file from `GET /files/{id}` using HTTP byte-range requests, extracts the CDX index from `indexes/index.cdx.gz` inside the ZIP, loads it into browser IndexedDB, and fetches individual WARC records by offset - all without making per-resource requests back to the indice server. indice's job during replay is purely to serve bytes efficiently.

---

## Cargo Workspace Layout

```
indice/
├── Cargo.toml               (workspace root with [workspace.dependencies])
├── crates/
│   ├── indice-lib/        (all logic - importable in tests)
│   │   └── src/
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── index/       - Indexing pipeline (ingest/), reindex, locks, manifest writes
│   │   │   ├── search/      - Tantivy schema, queries, facets, text extraction
│   │   │   ├── server/      - Axum routers and HTTP handlers, auth, limits
│   │   │   ├── views/       - HTML templates
│   │   │   ├── collections.rs - Manifest (waczs.json) and finding aids
│   │   │   ├── warc.rs      - WARC record iteration
│   │   │   ├── wacz.rs      - WACZ ZIP handling, datapackage.json, CDX reader
│   │   │   ├── wacz_build.rs - Packaging WARCs into a WACZ
│   │   │   ├── browsertrix.rs, archiveit.rs - Importers
│   │   │   ├── thumbnail.rs - Representative-image thumbnails (og:image → cached JPEG)
│   │   │   └── http_range.rs - Read+Seek over HTTP range requests (remote streaming)
│   │   └── static/replay/   (ReplayWebPage assets - embedded at compile time)
│   └── indice-bin/        (thin CLI entry point)
│       └── src/main.rs      - Clap CLI, subcommand dispatch, tokio::main
```

---

## CLI Interface

```
indice index          [--home <DIR>] [--name <NAME>] --collection <NAME> [-f|--from-file <FILE>] [--download] [--concurrency <N>] [-v|--verbose] <PATH|URL>...
indice reindex        [--home <DIR>] [--concurrency <N>] [-v|--verbose]
indice optimize       [--home <DIR>] [--max-segments <N>] [-v|--verbose]
indice serve          [--home <DIR>] [--bind <ADDR>]
indice collection set [--home <DIR>] <NAME> [--description <TEXT>] [--curator <TEXT>] [--creator <TEXT>] [--dates <TEXT>] [--rights <TEXT>] [--subject <SUBJECT>]... [--narrative <MD> | --narrative-file <FILE>] [--thumbnail <FILE>]
indice collection list[--home <DIR>]
indice crawl set      [--home <DIR>] <CRAWL_ID> [--image <FILE>] [--note <MD> | --note-file <FILE>]
indice crawl list     [--home <DIR>] [<COLLECTION>]
indice search-url     [--home <DIR>] <URL>
indice verify         [--home <DIR>]
indice import browsertrix [--home <DIR>] [--host <URL>] [--org <SLUG>] [--public] [--collection <ID|SLUG>] [--crawl <ID>] [--into <NAME>] [--include-unreviewed] [--min-review <N>] [--limit <N>] [--concurrency <N>] [--dry-run] [--stream] [--force] [-v]
indice import archive-it [--home <DIR>] [--host <URL>] [--collection <ID>] [--crawl <ID>] [--into <NAME>] [--crawl-time-after <DATE>] [--crawl-time-before <DATE>] [--limit <N>] [--dry-run] [--include-deleted] [--force] [-v]
indice wacz build     [--home <DIR>] --collection <NAME> [--name <NAME>] [--title <T>|--title-file <FILE>] [--description <D>|--description-file <FILE>] [--creator <TEXT>] [--software <TEXT>] [--main-page-url <URL>] [--keyword <K>]... [--license <L>]... [--yes] [-v] <WARC>...
```

Every command takes `--home <DIR>` (default `.`). The home directory holds
`<home>/archive/` (WACZ files) and the derived `<home>/index/` (Tantivy index +
`waczs.json`), alongside the git-committable curatorial `<home>/collections/`
crawl notes under each collection's `crawls/` (see *Collection Management*). Keeping them
together makes a home folder portable - move it to another disk or machine and
it still resolves.

- `index`: indexes one or more `.wacz` files or `http(s)://` URLs - at least one argument is required. **CDX-guided extraction is the default** for every WACZ (local or remote), reading only the records the CDX lists; a remote URL is read over HTTP range requests with no download, a local file straight from disk (see *Indexing Pipeline*). It falls back to a full WARC scan only when a WACZ can't be CDX-guided (deflated WARCs, or no readable CDX). `--download` fetches a remote WACZ into `<home>/archive/<collection-slug>/` for a durable local copy instead of streaming it in place. A local WACZ may live anywhere: indice files it into `<home>/archive/<collection-slug>/` — **moving** it if it already sits under `archive/` (reorganizing within its own space), **copying** it otherwise (leaving the original intact) — and stores the source relative to home, so the home directory stays self-contained and the archive is browsable by collection. A directory or a non-`.wacz` file is an error with guidance; index several at once with a shell glob. Extracts searchable page text (HTML, rendered `urn:text` or `pages/*.jsonl` text, PDFs), reads `datapackage.json` + `warcinfo` for provenance, records the SHA-256 of each local WACZ, and updates the manifest. **`--collection <NAME>` is required** — every crawl belongs to a curated collection (created if new); there are no auto singletons. Indexing a glob into one collection (`indice index archive/*.wacz --collection "…"`) makes that a decide-once cost. `--from-file <FILE>` (or `-f -` for stdin) reads a newline-delimited list of files/URLs, ignoring blank lines and `#` comments, and combines with any positional args. Progress is shown as a bar on an interactive terminal; `-v`/`--verbose` replaces it with `DEBUG` logs (see *Indexing Pipeline → Progress reporting*). (A bare `index` with no arguments prints guidance pointing to `index archive/*.wacz` and `reindex`.)
- `reindex`: rebuild the full-text index from the sources already recorded in the manifest, preserving collection membership and metadata. Unlike `index`, this re-indexes every registered source - including remote URLs, which are re-fetched - and recreates the Tantivy index from scratch, so a schema change is picked up. It is *resilient*: a source that can't be indexed - a missing local file, or a remote source still failing after the retry budget - is skipped with a warning rather than aborting the whole rebuild, so one bad source can't torch a long reindex over many. The skipped source's manifest entry is preserved, the mostly-rebuilt index is still committed (usable), and if anything was skipped the command exits non-zero with a summary count - so a partial rebuild is visible to a human *and* to cron/CI, and re-running once the cause is fixed picks the skipped sources back up. Like `index`, it takes `--concurrency <N>` (records fetched at once per source) and shows the same per-WACZ progress bar on an interactive terminal (`-v`/`--verbose` swaps it for `DEBUG` logs) - welcome here since a full reindex re-streams every source. This is the intended way to migrate the index after a schema change (see below).
- `optimize`: compacts the full-text index in place by **merging Tantivy segments** down toward `--max-segments` (default 8), **without re-reading any sources** — far cheaper than `reindex`. Every query (and `facet_overview`, and URL-grouping) fans out across *all* segments, so an index that has fragmented into hundreds/thousands of tiny segments — which happens when Tantivy's background merges fail (classically, on a full disk, since a merge needs transient ~2× space) — makes every search slow. `optimize` merges smallest-first in bounded batches, waiting for each merge before the next, so peak transient disk stays ~one batch rather than a second copy of the whole index; a smaller `--max-segments` compacts more but raises that peak (~index size / target). Needs a writer (takes the write lock) and some free disk; reports `before → after` segment counts. (`SearchIndex::segment_count()` exposes the health signal.) You rarely run it by hand: `index` and the server's bulk import **auto-compact** at the end of a run when they detect the index has fragmented past `FRAGMENTED_SEGMENT_THRESHOLD` (`index::optimize_if_fragmented`), so a big batch leaves a tidy index without the operator remembering — `index --no-optimize` opts out (and instead logs a reminder), and a healthy index or a single incremental add stays under the threshold and is left untouched. `serve` warns at startup if the index it opens is fragmented. (Running out of disk mid-ingest is *not* a correctness problem — Tantivy's commit is atomic, so an uncommitted WACZ simply re-indexes on re-run; the only symptom is a valid-but-fragmented index, which the auto-compaction and warnings surface. A free-space preflight and segment-creation throttling were considered and deliberately dropped as premature.)
- `serve`: opens Tantivy read-only (so `index` can run concurrently), starts Axum. Defaults: `127.0.0.1:8080`. **Every index read runs on the blocking pool** (`AppState::read_index`), never inline on the async runtime: Tantivy is synchronous and CPU-bound, so a handful of concurrent expensive queries would otherwise occupy every tokio worker and stop the whole server, `/health` included. Writes follow the same rule. Requests that should be quick carry a 30-second timeout answering `503`, and on a server they are also limited per client and in total (`server::limits`: a token bucket per client, keyed by IP and by /64 for IPv6, with `X-Forwarded-For` believed only from a peer on this machine or network and read from the right; curators and admins exempt; `/files` limited by open streams held for the body's lifetime rather than by rate, because one replay makes hundreds of ranged reads; `/health` outside every limit so a busy server is not restarted by its orchestrator). A refusal is logged once when it starts, naming the address the limit charged and which limit, and once when its 60-second window ends, with the count; the per-request log line for a refused request is `debug`. A line per refusal would name the proxy rather than the client, not say which limit fired, and turn a flood the limits correctly refuse into a flood of log lines; `/files/{id}`, the SSE progress stream, the upload and the import browse endpoints are deliberately outside it, and are separate `Router`s rather than a list of exempt paths so the two cannot drift apart.
  - **The write surface** is always mounted on top of the read-only site. Whether you may use a route is an authorization question, answered by typed `Curator`/`Admin` extractors and `users.yaml`, so an anonymous caller gets `403` rather than `404`. Forward-auth wraps only the management routes, so a path with no route is a `404` to anyone, with or without the proxy's headers (`an_unknown_path_is_not_found_under_forward_auth` in `tests/manage.rs`). There is no read-only shape: a server you cannot write to sends you back to the command line the first time you need to fix a finding aid.
    - `POST /api/archives` — reuses the exact `index::Ingest::index_location` path the CLI uses to add a crawl to a collection (a local path is copied into `archive/`; an `http(s)://` URL is streamed in place). **Over HTTP the location must be a URL.** A path on the server's own disk is refused in both shapes: on a server it would let an approved stranger make the machine read any `.wacz` it can reach and file it into a collection they can read back, and on a workstation it buys nothing, since the file is already on the disk and `indice index` is a shorter route than a web form. The CLI takes a path, which is how a mounted archive volume is accessioned, and a curator uses the upload endpoint, which carries the bytes rather than naming someone else's file. **A URL must also resolve to a public address** once an auth proxy is configured, so a curator cannot point the server at the operator's internal network, cloud metadata at 169.254.169.254 included; `--allow-internal-fetch` opts back in for a site that serves WACZs from an internal host. That check lives in the resolver (`http_range::PublicOnlyResolver`) rather than before the request, so there is one DNS lookup and no rebinding window between validating a name and connecting to it. It also **ignores any proxy in the environment**: when ureq has a proxy it hands the connector an empty address list and lets the proxy resolve the target, so the resolver would never see the address being guarded, while the proxy's own address would be checked instead. A site that can only reach the internet through an egress proxy therefore needs `--allow-internal-fetch`, which is the honest trade against a guard that quietly does nothing on exactly the networks it was written for. Runs on a blocking thread (returns a job id immediately), streams progress over Server-Sent Events at `GET /api/archives/{id}/events`, and on success **hot-reloads** the read-only searcher (held behind an `RwLock<Arc<SearchIndex>>`, swapped for a freshly-opened index) so new results appear without a restart. The server still never holds Tantivy's write lock itself — the ingest opens its own short-lived writer, exactly as the CLI does.
    - `POST /api/archives/upload` — same as above but for a **browser file upload** (multipart/form-data): the `.wacz` bytes are streamed to a temp file under `<home>/tmp`, indexed exactly like a local path (copied into `archive/`), then the temp is deleted. axum's 2 MB default body limit is replaced on this route by `uploads.max_mb` plus room for multipart framing, or lifted when that is unset (see *Operator config*). Reuses the same job + SSE + reload machinery as `/api/archives`.
    - `POST /api/collections` — create/edit a collection finding aid (wraps `index::set_collection`); form-encoded, POST-redirect-GET. No searcher reload needed (the homepage re-reads the manifest per request).
    - `POST /api/crawls/{id}/delete` · `POST /api/collections/{id}/delete` — remove content (wraps `index::delete_crawl` / `delete_collection`). A crawl delete drops its documents from Tantivy (delete-by-`crawl_id` term + commit), removes its manifest entry and — for a `File` source, when no other entry references the file — its local WACZ + thumbnail, then hot-reloads the searcher. Order is docs → files → manifest entry so a crash mid-delete is safe to re-run. A collection delete removes the grouping (empty by default; `with_crawls` also deletes every member crawl). Takes the same write lock as an add; a red *danger zone* on the crawl/collection pages gates it behind expand-then-confirm. Also `indice crawl delete <id>` / `collection delete <id|name> [--with-crawls]` on the CLI (with a `--yes`-skippable prompt). A delete only tombstones the docs, so the index doesn't shrink immediately; `indice optimize` reclaims the space by rewriting any segment that carries deletes (an expunge pass that runs regardless of `--max-segments`, since the count-based merge alone skips a small-but-tombstoned index).
    - **Edit-in-place UI.** There is no separate management area: for a caller who may write, the ordinary pages become an editable *workroom*, marked by a manila header band and manila edit actions; reading content keeps the reading accent for a curator too, so reading never looks like editing, and manila stays well clear of the error red. The homepage collection list gains **+ New collection** and per-card **Edit**; each collection page gains **Edit collection** and **+ Add crawls**. Only the two multi-step accessions have dedicated pages — the finding-aid form (`GET /manage/collections/new`, `GET /manage/edit/{id}`) and the add-crawls desk (`GET /manage/add?collection=…`, with source tabs: upload, URL, and the Browsertrix and Archive-It browse-and-import wizards). One design system: tokens by role in `static/assets/tokens.css` (shared with the replay viewer, split into a layer an operator theme may override and a fixed semantic one), the reading accent an archive box's blue-grey, the workroom accent manila; the system serif for the archive's own words and the sans for the chrome; one outline button whose colour says whether it reads or edits; no separate stylesheet.
    - **Authorization.** Authentication answers *who*; a separate, small model answers *what they may do*. Three **ordered** roles — `Reader` (anonymous, or authenticated but not on the roster), `Curator`, `Admin` — so every check is one comparison and each role contains the one below it. Communicated as one line: **curators add and describe; admins remove, moderate, and act as the instance.** Curators accession and describe (create collections, add crawls by URL or upload, edit finding aids, annotate), and may undo their own work: delete a crawl **they** accessioned, and edit/delete their own notes. Admins additionally delete any crawl, delete a collection, moderate anyone's notes, and import from Browsertrix and Archive-It. Imports are an admin's because the line is *whose credentials are spent*, not *whether something is added*: they act through the instance's own accounts, and the browse endpoints would let a curator enumerate those accounts even though they write nothing. The accession desk shows a curator only the Upload and URL tabs. Custody is recorded on the object — `Wacz.added_by`, `Collection.created_by`/`updated_by`, all additive so existing manifests and finding aids load unchanged — and stores the `SubjectId`, never a display name, since those pages are public; names resolve through `users.yaml` at render time. Crawl custody is recorded by the ingest itself (`Ingest::actor`), so each crawl is attributed as it is written and a part-way failure attributes exactly what committed; `record::upsert` prefers any custody already on the entry, which both preserves it across a reindex and means re-indexing someone else's crawl cannot transfer it. An unattributed crawl is nobody's, so only an admin may remove it. Ownership deliberately governs *leaves* and not *containers*: "delete what you created" breaks the moment someone else adds crawls to your collection, and a rule needing that exception is no longer explainable. Roles come from a committable `<home>/users.yaml` (id, display name, role, prior-address aliases); **absent file ⇒ every authenticated user is an admin**. That default is reachable only on a workstation: a server **refuses to start** without a roster rather than hand the delete button to the first stranger its identity provider admits, and there is deliberately no flag to opt out, since an opt-out would mostly be found by whoever wanted the error to stop. The roster is re-read when the file changes (`Roster`, a `(mtime, len)` stamp checked per resolution), so approving a colleague is an edit rather than a restart; a reload that comes back malformed, or finds the file deleted, keeps the last good roster and logs, because both failures would otherwise widen access to that same permissive default. Moderation is tracked as a capability *separate* from the role rather than derived from it, precisely because those come apart here: deriving it would let the permissive default quietly grant every signed-in user power over other people's notes. An empty-but-present roster means "nobody" and is honored. Enforcement is by axum extractor: `Curator`/`Admin` are also *witness types* whose field is private to `server::auth`, so one cannot be fabricated — a handler declares its privilege in its own signature, and the privileged helpers take a `&Curator`/`&Admin` they can't be called without, making a forgotten gate a compile error rather than a silent exposure. A third type, `Evidence` (`Loopback`/`Proxy`/`Cookie`), makes "the display cookie renders chrome but never authorizes a write" a compiler-checked rule instead of a comment.
    - **Auth.** [`Access`](crates/indice-lib/src/server/mod.rs), one of two:
      - **Local** (`Access::local`, a workstation): every caller is trusted, so the operator is the admin and there is no login; `users.yaml` is not consulted. The constructor refuses a non-loopback address, and `serve_on_listeners` re-checks against the real socket, because only the bound listener knows what it actually got. A loopback bind is where the promise stops: it keeps indice off the network, and it says nothing about who reaches the port. Another account on the machine, a second shell, `ssh -L`, `tailscale serve`, all of them get the operator's rights, so this is a claim about the machine and not about a person; *Threat Model* says why inspecting `Host` cannot narrow it. On every request, read or write and on both listeners, the `Host` (or HTTP/2 authority) must be a loopback name when there is one, and a write that carries an `Origin` must match it; a request with neither is not a browser, and passes. That is a browser-only rule aimed at DNS rebinding rather than at tunnels: it refuses a browser reaching the port through `tailscale serve`, and lets `curl -H 'Host: localhost'` through the same tunnel.
      - **Forward-auth** (`--auth-proxy-header <HEADER> --auth-proxy-secret <SECRET>`): for running as a service. indice sits behind an authenticating reverse proxy that performs the real login (SSO/OIDC/SAML) and injects the authenticated user in `<HEADER>` (e.g. `X-Forwarded-Email`). Management routes are wrapped in middleware that allows a request only if it carries a non-empty identity in that header **and** the shared `SECRET` in `X-Indice-Auth-Secret` (a static header the proxy adds — *not* the IdP). Requiring the secret is what makes trusting the identity header safe: a client that forges the identity header, or a request that skipped the proxy, lacks the secret and gets 403. indice stores no passwords and speaks to no IdP: the proxy owns *login*, and `users.yaml` owns *privilege*. The signed-in user is shown in the workroom strip on every management page. The public read-only site is *not* gated (its read handlers only render the workroom controls to an authenticated admin). Deploy note: bind indice to loopback and have the proxy reach it there, and ensure the proxy strips any client-supplied copy of the identity header.
      - **Why indice authenticates nobody, and what that costs.** Login is delegated so that one
        mechanism covers every identity system an operator might already run. A campus has
        Shibboleth and SAML, a company has Entra or Okta, a hobbyist has whatever their proxy
        speaks; indice reads two headers and does not care which produced them. The cost is that
        *something* has to turn a login into those headers, so the shipped server stack carries a
        third container (oauth2-proxy) whose only job is brokering OIDC. A Shibboleth SP, Authelia, Pomerium
        or a cloud load balancer replaces it without indice changing.

        The alternative, an OIDC client inside indice, was weighed and rejected. It would drop a
        container, but it puts discovery, JWKS handling, signature validation and session cookies
        into this codebase, and it would not remove the header contract anyway, because SAML sites
        still need it. That leaves two authentication paths to maintain instead of one. Revisit it
        only if the extra container turns out to cost more than the duplicate path would.
    - **Browsertrix import** (a source tab on the accession desk): browse endpoints (`GET /api/browsertrix/orgs · collections · items`) list what the configured credentials can see; `POST /api/browsertrix/import` streams the selected crawls into a collection via the shared job/SSE/reload machinery (`Source::Browsertrix` + the replay resolver). Credentials **and the target host** stay in the binary — a `BrowsertrixProvider` (the lib/bin boundary, like `SourceResolver`) builds authenticated clients from `BROWSERTRIX_*` / `BROWSERTRIX_HOST`; the host is *never* taken from the request, so a client can't redirect the server's token elsewhere. It downloads a durable copy by default; `download: false` streams the crawl, index-only.
    - **Archive-It import** (a source tab on the accession desk): the same shape as Browsertrix. Browse endpoints (`GET /api/archiveit/collections · crawls?collection=<id>`) list what the configured credentials can see, marking crawls already imported; `POST /api/archiveit/import` downloads the selected crawls' WARCs, builds one WACZ per crawl, and indexes them via the shared job/SSE/reload machinery — reusing `archiveit::import_crawls`, the same orchestrator the CLI drives. Credentials **and host** stay in the binary behind an `ArchiveItProvider` (`ARCHIVEIT_*` / `ARCHIVEIT_HOST`), never taken from the request. Both providers are bundled into a `server::Providers` value threaded through `serve`/`build_routers`, so a new import source adds a field rather than a parameter to every constructor.
- `collection set` / `collection list`: create/update a collection's finding-aid metadata / list collections and their members. `collection set` writes the structured front-matter fields (`--creator`/`--dates`/`--rights`/`--subject`, plus `--description`/`--curator`), the narrative body (`--narrative[-file]`), and an optional `--thumbnail` to a committable `collections/<slug>/README.md` (+ `thumbnail.jpg`); a curator can also just hand-edit those files (see *Collection Management*). (WACZ→collection membership is set at index/import time via `index --collection`.)
- `crawl set`: set curator-controlled crawl properties — `--image` pins a representative thumbnail (`collections/<slug>/crawls/<id>.jpg`), `--note[-file]` writes a committable Markdown note to `collections/<slug>/crawls/<id>.md`.
- `crawl list [<COLLECTION>]`: list crawls (id, page count, capture date, name) grouped by collection, optionally filtered to one (matched by name or slug). Reads the manifest; the ids feed `crawl set`/`crawl delete`. (`collection list` is collection-level only, so this is how you find a crawl's id from the CLI.)
- `search-url`: opens each indexed WACZ, reads its internal `indexes/index.cdx.gz`, and prints all CDX records matching the given URL. Useful for debugging - does not require the CDX to be separately indexed.
- `verify`: re-hashes every WACZ in the manifest and compares against the stored SHA-256, reporting each as `OK`, `MODIFIED`, or `MISSING`. Exits non-zero on any failure so it can run unattended (cron/CI). This is the fixity check for the archive.
- `import <source>`: a group of importers that pull content from external web-archiving services (each source is its own subcommand, since their auth and selection differ; grouped so sibling sources are not new top-level verbs). `import archive-it` pulls from an [Archive-It](https://archive-it.org/) account (credentials from `ARCHIVEIT_USER`/`ARCHIVEIT_PASSWORD` in the environment, never argv). Unlike Browsertrix, Archive-It serves **WARC files**, not WACZ, over two Basic-auth APIs on one host: the **Partner API** (`/api/collection`, `/api/crawl_job` — collections, descriptive metadata, and crawl status/dates) and **WASAPI** (`/wasapi/v1/webdata` — the WARC file records, with download `locations`, checksums, and each file's `crawl` id + `crawl-time`; cursor-paginated via `next`). Selection is **crawl-centric**: WASAPI lists the WARCs and `--collection <ID>` (numeric) / `--crawl <ID>` / `--crawl-time-{after,before}` are filters; files are grouped by crawl (`plan_crawls`), and **one WACZ is built per crawl** (bundling that crawl's WARCs) via the shared `wacz_build::build_wacz`, then indexed as a durable local (File) source under `<home>/archive/<slug>/`. So there is **no new `Source` variant and no resolver** — the download yields a plain local WACZ (Archive-It's WARC URLs are durable, not expiring presigned ones like Browsertrix's). Downloads stage under `<home>/.import-tmp/<crawl>/` (same volume as `archive/`, so the build files in place; a per-crawl `DirGuard` cleans it up even on error, and `import_crawls` sweeps the whole `.import-tmp` at the start of a run so a hard-killed (Ctrl-C) prior run self-heals instead of leaking partial downloads). Only **finished, non-deleted** crawls are imported — WASAPI has no status, so the Partner API's `crawl_job` (`status` / `test_crawl_state` / `type`) is the source of truth; `--include-deleted` overrides. **Incremental:** an `ArchiveItRef` provenance on each crawl (`archive_it` in the manifest: host, collection id, crawl id, WARC count, collection title) lets a re-run skip already-imported crawls unless `--force`. Each built WACZ also embeds an **allowlisted** subset of the source crawl+collection records in its `datapackage.json` under an `archiveit` object (allowlist, not denylist, because every collection record carries a per-collection `private_access_token` secret plus operator PII — copying only named descriptive fields means a new upstream field can never leak into a shareable WACZ). Metadata seeds the finding aid (`collection_fields`: the collection title/description, and `topics` humanized into a subject — descriptive `metadata` is empty account-wide in practice, so the **title** is the useful signal, also surfaced in the crawl display). Grouping mirrors Browsertrix: an Archive-It `--collection` maps to an indice collection of the same name, `--into <NAME>` overrides (and reaches crawls in no Archive-It collection); `--dry-run` lists WARC files without downloading. The HTTP client (`archiveit.rs`) is transport-abstracted for testing (like `browsertrix.rs`). `import browsertrix` authenticates to a [Browsertrix](https://browsertrix.com/) instance (credentials from `BROWSERTRIX_USER`/`BROWSERTRIX_PASSWORD` or `BROWSERTRIX_TOKEN` in the environment, never argv), resolves the org, and for each selected archived item **downloads** the WACZ into `<home>/archive/<item-id>/` (a per-item subfolder, so two items can't clash on a shared resource filename) via its presigned `replay.json` URL and indexes it as a durable local (File) source. Downloading (rather than streaming in place) is the default because Browsertrix presigned URLs expire in ~48h, so a naive streamed source would break replay. **`--stream`** opts into an index-only footprint instead: the manifest stores a `Source::Browsertrix { host, org, item, resource }` (stable identity, encoded `browsertrix|…`), not a URL, and a fresh presigned URL is re-resolved on demand — at index/reindex time, and at replay time by the server, which lists the fresh URL in the crawl's replay manifest so wabac.js reads it directly (`serve_file` also 307-redirects to it; see *Crawl replay across a crawl's files*). Resolution is done by a bin-provided `index::SourceResolver` (the library never touches credentials); `serve` builds one from the same `BROWSERTRIX_*` env vars, so streamed crawls replay only when the server has credentials (503 otherwise). Selection: `--collection <ID|SLUG|NAME>` (resolved to the collection UUID the API requires) or `--crawl <ID>`; default is the whole org. **QA filter:** by default only crawls a reviewer has QA'd in Browsertrix (`reviewStatus` set) are imported; `--include-unreviewed` / `--min-review <1-5>` adjust this, and a single named `--crawl` is always included. **Incremental:** provenance recorded on each crawl (`browsertrix` field in the manifest: host, item id, resource hash) lets a re-run skip already-imported items unless `--force`. Importing a `--collection` groups its crawls into a indice collection of the same name (`--into <NAME>` overrides, and groups org-wide/single-crawl imports); `--dry-run` lists without downloading. **`--public`** imports a collection an org has published openly, with **no credentials at all**: it uses Browsertrix's unauthenticated public API (`/api/public/orgs/{slug}/collections`, then each collection's `/api/orgs/{oid}/collections/{id}/public/replay.json`) rather than login → org → items. It needs `--org <slug>` (the public org slug); `--collection` picks one, else all the org's public collections are imported. Public streaming stores a `Source::BrowsertrixPublic { host, org, collection, resource }` (encoded `browsertrix-public|…`), re-resolved via the *collection*-scoped public replay.json — so replay needs no server credentials either. (`--crawl` isn't supported in public mode; the public API is collection-scoped.) The HTTP client (`browsertrix.rs`) is transport-abstracted for testing (mirrors `http_range::RangeFetch`). See *Indexing Pipeline*.
- `wacz build <WARC>...`: the "I have WARCs, not WACZs" on-ramp — packages one or more `.warc`/`.warc.gz` files into a WACZ under `<home>/archive/` and indexes it (**`--collection` required**). It is a **native Rust** builder (no py-wacz/js-wacz/Node runtime — the single-binary goal holds) that deliberately **mirrors Webrecorder's own tools** so the output is exactly what ReplayWeb.page/wabac.js expect: the CDX matches `warcio.js`'s `CDXIndexer` and the packaging matches `browsertrix-crawler`'s `WACZ` class. Design points (see `wacz_build.rs`): (1) **WARC bytes are packaged verbatim** — each input is stored *uncompressed* (`CompressionMethod::Stored`) as `archive/<basename>`, byte-for-byte identical to the source (indice packages the crawl data, it never re-serializes it; digests are preserved), and the CDX offsets are *read* from the originals via `warc.rs` — exactly the read model indice already uses. (2) The **CDX** (`indexes/index.cdxj`, sorted) is generated to match `warcio.js` line-for-line: `<surt> <14-digit-ts> {url,mime,status,digest,length,offset,filename}`, where `surt` is a verbatim port of warcio's `getSurt` (so replay-time URL canonicalization matches), `digest` is the WARC payload digest with its `algo:` prefix stripped, and `request`/`warcinfo` records are excluded. (3) **`datapackage.json`** takes the browsertrix shape (`resources[]` with `sha256:<hex>` hashes, `wacz_version`, `software`, `created`, …) plus the descriptive fields indice reads for finding-aid seeding, with a `datapackage-digest.json`; a minimal `pages/pages.jsonl` carries seed pages. (4) Each input is **sniff-tested** first (must parse as a WARC with ≥1 indexable record) so a bad file fails fast rather than yielding a broken WACZ. Metadata comes from flags, or is prompted for on an interactive terminal (`--yes` skips prompting). The headless library entry point (`wacz_build::build_wacz`) is the reusable building block for the Archive-It importer (which downloads WARCs via WASAPI, not WACZs). **Fidelity is pinned by a dev/CI reference-oracle test** that diffs our CDXJ against `warcio.js`'s own `cdx-index` on the fixture WARCs (gated on a warcio CLI; skipped otherwise so plain `cargo test` needs no Node). Byte-identical-to-Browsertrix output is a non-goal (nondeterministic zip mtimes / `created` / gzip); line-for-line CDX conformance is the guarantee that matters, since replay is driven by the CDX. POST fuzzy-match keying, ZipNum-clustered CDX for large indexes, HTML-`<title>` page titles, and WACZ signing are tracked follow-ups.

---

## Web Server Routes

| Route | Handler |
|---|---|
| `GET /` | Homepage: search box, browse-by-facet entry points, and the collection overview |
| `GET /health` | Liveness/readiness probe (200 + `ok`); un-gated, for a reverse proxy / orchestrator |
| `GET /.well-known/web-archive.txt` | The web-archive.txt descriptor, when `config.yaml` has a complete `web_archive:` section (see *The read-only JSON API*) |
| `GET /search?q=...&page=N` | Server-rendered results with a facet sidebar, month timeline, snippets, and pagination |
| `GET /collection/{id}` | Collection detail: metadata, a scoped facet overview, and member crawls |
| `GET /crawl/{id}` | Crawl detail: provenance, file metadata, a scoped facet overview, and seed pages (a crawl is one WACZ) |
| `GET /api/search?q=...` | Full-text search → JSON (results, `total`, `capped`, `facets`) |
| `GET /api/` | The instance as JSON: name, versions, counts, capabilities, and the other routes' URLs (see *The read-only JSON API*) |
| `GET /api/collections` | Every collection as JSON, as the homepage's cards show them. Shares its path with the guarded `POST` that creates one |
| `GET /api/collections/{id}` | One collection as JSON, as its page shows it, with its crawls |
| `GET /api/crawls/{id}` | One crawl as JSON, as its page shows it |
| `GET /api/resolve?url=` | Every capture of one exact URL across the instance's crawls, oldest first or nearest `datetime=` (see *The read-only JSON API*) |
| `GET /api/timemap/link/{url}` · `/api/timemap/json/{url}` | A URL's Memento TimeMap, in link format or JSON (see *The read-only JSON API*) |
| `GET /api/timegate/{url}`, `/api/timegate/{datetime}/{url}` | A URL's Memento TimeGate: `302` to the capture nearest the path's time, else `Accept-Datetime`'s, else the newest |
| `POST /api/mcp` | A stateless Model Context Protocol endpoint whose tools return the records above (see *The read-only JSON API*) |
| `GET /thumb/{id}` | A crawl's cached representative-image thumbnail (small JPEG); 404 when it has none |
| `GET /files/{id}` | Stream a registered WACZ file with byte-range support |
| `GET /collection/{id}/replay/{version}.json` | wabac multi-WACZ manifest for replaying a whole collection, at its current version only (see *Collection (multi-WACZ) replay*) |
| `GET /collection/{id}/pages` | Collection page list + exact-URL→WACZ resolution (wabac `pagesQueryUrl`), from the index |
| `GET /crawl/{id}/replay.json` | wabac multi-WACZ manifest of every WACZ one crawl was written into (see *Crawl replay across a crawl's files*) |
| `GET /crawl/{id}/pages` | The same page lookup as a collection's, over that crawl's files |
| `GET /assets/*` | Embedded site assets (the shared `app.css` stylesheet) |
| `GET /crawl/{id}/{ts}/{url}` | The replay viewer on one page of a crawl, as captured at `ts`: banner, notes panel, and the replay frame (see *Replay Viewer*) |
| `GET /collection/{id}/{ts}/{url}` | The same, replaying the whole collection's crawls as one |
| `GET /collection/{id}/annotations/{key}` | One note: a page, or with `Accept: application/ld+json` the note as a W3C Web Annotation whose `id` is this URL (see *Annotations as provenance*) |
| `GET /replay/annotations.{js,css}` | The viewer's notes panel. Nothing else under `/replay/` is served on this origin |

The replay listener, on its own origin (see *Replay Viewer*), serves only these:

| Route | Handler |
|---|---|
| `GET /replay-frame` | Replay frame: mounts `<replay-web-page>` and the annotation agent. Must stay outside `/replay/` |
| `GET /replay/` | ReplayWeb.page's app shell, for its inner frame |
| `GET /replay/{ui,sw,agent}.js` | ReplayWeb.page, its service worker, and the frame's agent |
| `GET /files/{id}`, `GET /collection/{id}/replay/{version}.json`, `GET /crawl/{id}/replay.json`, `GET /{collection,crawl}/{id}/pages` | Replay data, as on the app listener |
| `GET /health` | Liveness, as on the app listener |

### The read-only JSON API

`server/catalog.rs` is the read model: it turns the manifest and the roster into plain
records of the instance, a collection, a collection's summary and a crawl. The `/api/`
routes serialize those records, and the crawl page, the collection page and the homepage's
cards are built from the same ones, adding only formatting, translation and the index's
browse aids (facets, the crawl-month timeline). A fact reaches a page and its JSON through
one function or reaches neither, so the two cannot show different things
(`the_crawl_page_and_its_json_agree`, `the_collection_page_and_its_json_agree`).

The records are what is public, already resolved. Custody (`added_by`, `created_by`, the
reviewer of a drafted finding aid) is the display name `users.yaml` gives the stored
`SubjectId`, never the identity itself, including for a subject the roster no longer lists
(`a_crawl_names_who_added_it_never_their_identity`,
`an_unknown_curator_is_still_not_shown_by_identity`,
`a_drafted_finding_aid_names_its_reviewer_never_their_identity`). A local file is its file
name: the stored path is relative to the home, or absolute for a WACZ kept outside it, and
either would show a stranger how the server's disk is laid out
(`a_local_crawl_shows_its_file_name_never_its_path`,
`the_crawl_page_shows_a_file_name_never_a_path`). A remote URL loses any `user:pass@` and
its query, where a presigned signature lives (`http_range::without_secrets`,
`a_url_source_is_shown_without_its_secrets`); wabac.js still reads the full URL, through
the `/files/{id}` redirect, to replay it. A Browsertrix host is its host alone, without a
scheme or path. The crawl page words its source line from the record's `source`, so the
page cannot show more of it than the JSON does
(`a_browsertrix_host_reads_the_same_on_the_page_and_in_the_json`). The records are their
own structs rather
than the manifest's `Wacz` and `Collection` with fields skipped, so a change to
`waczs.json` does not change the API.

Values are raw: ISO 8601 timestamps, sizes in bytes, the full status-code histogram (each
page lists it too, collapsed under its capture-quality summary), Markdown source for a
note or narrative. An absent field is omitted rather than `null`
(`absent_fields_are_omitted_not_null`). Every URL is absolute, from `AppState::origin`;
the pages strip it back off (`util::on_site`) to link within the site. Errors are
`{"error": …}`, with the request id as `reference` on a `500` and the cause only in the
log (`a_failure_is_json_and_names_nothing_on_the_server`); an id that can't be decoded, or
an `/api/` path no route matches, gets the same shape
(`an_api_path_no_route_matches_is_still_json`). Each route sends
`Access-Control-Allow-Origin` from `AppState::public_cors`, like the archive bytes: `*` on
a server, nothing on a workstation (`a_server_lets_any_site_read_a_crawl`,
`a_workstation_does_not_let_other_sites_read_a_crawl`). None of these routes is on the
replay origin (`the_replay_origin_has_no_write_or_page_routes`).

`catalog::resolve` answers "what captures of this URL does the instance hold?", for `GET
/api/resolve` and for Memento's TimeMap and TimeGate. It is built on `SearchIndex::captures`, an exact term query on
the page documents' `url` field in every collection, which reads every match rather than
the top few, since ordering by nearness to a time has to see all of them
(`captures_returns_every_match`). The URL is matched as the crawler recorded it, because
the index stores it that way: no scheme, slash or case folding, so `http://` and
`https://` are different URLs (`captures_match_the_stored_url_exactly`,
`a_url_with_no_captures_is_an_empty_list`). That covers pages only, as the search index
holds them, and one capture per URL per WACZ, since ingest collapses a WACZ's repeat
captures of a page into one document at its latest page capture; a lookup over every
resource, keyed by SURT with payload digests, or every repeat capture, would need a URL
index built from each WACZ's CDX at index time, which nothing keeps today. The resolver
returns plain records, so such an index could replace what is underneath it without
changing what it answers. Captures at the same second go by crawl id, since the index
returns matches in no fixed order (`captures_at_the_same_time_are_ordered_by_crawl`), and
a hit whose crawl the manifest no longer lists is dropped and not counted
(`a_capture_whose_crawl_is_gone_is_not_counted`).

Memento (RFC 7089) is that answer in the shape web-archive tools read, in `server::memento`:
the TimeMaps at `/api/timemap/link/{url}` and `/api/timemap/json/{url}`, and the TimeGate at
`/api/timegate/{url}`, all under `/api/` so its conventions and `robots.txt` cover them.
Memento clients build these addresses by appending a URL to a prefix, so `{url}` is the raw
path tail and its query, read from the request's `Uri` rather than axum's `Path`, which
would decode the URL's own escapes; only a `//` folded after the scheme is repaired. It is
then matched exactly, as `/api/resolve` matches (`a_timemap_url_is_matched_as_sent`,
`a_timemap_for_an_uncaptured_url_is_a_404`). A capture replay can't open has no URI-M and
is left out (`a_capture_with_no_replay_address_is_left_out`). A stored URL is written into
links percent-encoded where a URI can't hold it, a `%` that starts no escape included
(`memento::uri_escape`). In a link to a route, whose path holds the URL, its `#` is encoded
too, or a client would cut the link there and ask about a different URL
(`a_fragment_stays_inside_the_url_a_route_link_names`). `Accept-Datetime` is read only as
an IMF-fixdate
(`accept_datetime_is_read_only_as_an_http_date`). The TimeGate also takes its time in the
path, `/api/timegate/{datetime}/{url}`, which is what a URL template such as
web-archive.txt's can express. The time comes first because a URL starts with its scheme,
or at least a host with a dot, while it can end in digits or hold them anywhere, so
reading a first segment of bare digits never takes a URL's own
(`memento::timegate_target`, `a_path_time_leaves_a_url_ending_in_digits_alone`). It is
read as `/api/resolve` reads `datetime=` digits, and one that is no date is a `400`. A path
time wins over the header, which is then not read at all, and only the header form sends
`Vary: accept-datetime` (`a_path_time_wins_over_accept_datetime`). A URI-M is the crawl replay page,
`/crawl/{id}/{ts}/{url}`, whose body is the viewer: replay happens in the browser, so
indice can mark the page as a memento but cannot serve the archived bytes under it. The
page sends `Memento-Datetime` and `Link` only when `SearchIndex::page_urls_at` finds a page
in that crawl at that exact second whose stored URL replays at this address, since the
headers claim a capture and the replay page accepts any time and URL
(`a_replay_page_at_an_invented_time_is_not_a_memento`,
`a_memento_matches_its_url_as_replay_writes_it`). A short time names the capture nearest
it, which can change as crawls are added, so it gets none
(`a_replay_page_with_a_short_time_is_not_a_memento`). An index that can't be read costs the
headers, not the page (`a_memento_page_still_serves_when_the_index_is_unreadable`). A
capture stored with no time has no datetime and so is no memento either
(`a_capture_with_no_time_is_not_a_memento`). The log cuts the three routes' paths to the
route, and any other path under `/api/timemap/` or `/api/timegate/` to that prefix
(`loggable_path`), since the rest is the URL someone looked up.

`/.well-known/web-archive.txt` (`server::web_archive`) describes all of this for programs
that discover web archives: a web-archive.txt v0.1 descriptor in TOML, built on each
request from the checked `web_archive:` settings (see *Operator config*), the manifest and
the origin, so it can't go stale (`a_configured_server_publishes_its_descriptor`). It
publishes the Memento routes as templates, and its `[replay]` template is the TimeGate,
which redirects to the nearest capture's replay page, since indice's replay addresses need
a crawl id that a client holding only a URL and a time doesn't have. Coverage comes from
the manifest's capture dates, so the index isn't read, and is left out when any crawl it
spans lacks them, because a range over the dated ones alone could understate what is held
(`coverage_is_left_out_when_a_crawl_has_no_dates`). The TOML is written by hand, every
value through `toml_string`, so a name holding quotes or newlines stays valid
(`toml_strings_escape_what_toml_requires`). The route is limited like the other reads, not
left beside `/robots.txt`, since each request reads the manifest and the finding aids
(`the_descriptor_is_limited_like_other_reads`), and the homepage and `GET /api/` point at it with
`Link: rel="service-desc"` only when it is served
(`without_a_web_archive_section_there_is_no_descriptor`).

`POST /api/mcp` (`server::mcp`) serves the same records as Model Context Protocol tools,
so an AI agent can use an archive without scraping it: `get_instance`, `search`,
`list_collections`, `get_collection`, `get_crawl` and `resolve_url`. Each tool calls the
`catalog` function its route calls and returns that record, so a tool and its route cannot
answer differently (`each_tool_matches_its_route`, `get_instance_is_the_instance_record`).
Search's results are a `catalog::SearchResults` record for the same reason, and the checks
a route makes before looking anything up (an empty `url`, a `datetime` that is no date, an
over-long query), and the search the index cannot run (`search::UnsearchableQuery`), are
judged in `catalog::search` and `catalog::resolve_captures`, returning a
`catalog::Refusal` that each surface words in its own shape: JSON or plain text on the
routes, a tool error with the same message for MCP (`refusals_are_tool_errors`). The
records derive `schemars::JsonSchema`, so each tool publishes the schema of what it
returns, and that schema is checked against what it does return
(`every_tool_output_matches_its_schema`). rmcp, the protocol's own SDK, handles the
JSON-RPC and the protocol versions, which have changed under clients more than once.

It is stateless, so it keeps nothing per client: each POST stands alone and needs no
`initialize` first (`a_tool_call_needs_no_handshake`), and the protocol's 2026-07-28
version, which has no sessions, is answered alongside the older ones
(`the_2026_protocol_is_answered_too`). It is mounted among the reads rather than in the
management block, whose POSTs are curators' writes, so it has their rate limits and
timeout (`mcp_is_limited_like_other_reads`), and its tools read nothing a proxy's identity
headers change (`identity_headers_change_nothing`). rmcp's own check of `Host`, which by
default accepts only loopback names against DNS rebinding, is turned off: a workstation's
`loopback_only` already refuses a rebound `Host` on every route
(`a_workstation_refuses_a_rebound_host`), and a server never trusts `Host`, since a proxy
may rewrite it, so a second, narrower list would make this the one route that breaks behind
such a proxy (`a_server_answers_whatever_the_host`). The server-wide same-origin guard stays
in front of it, as of every POST: a browser page on another site is refused, while an
agent's HTTP client, which sends no `Origin`, is answered (`a_cross_site_post_is_refused`).
Letting other sites' pages call it would be the guard's first exception, and nothing needs
it yet. A body is capped at 64 KiB (`a_large_body_is_refused`). What an agent asks is in
the body, which the request log never records. rmcp writes some of it into its own events:
the JSON-RPC `id`, which a client may make any string with newlines in it, at DEBUG and, when
a call fails, at WARN, and the client's description of itself at INFO. So the default filter
(`LOG_DIRECTIVES`, shared by the binary and the tests) keeps only rmcp's ERROR events, which
are about its own transport; anything less would let a stranger write text, and whole forged
lines, into the log (`tool_arguments_stay_out_of_the_log`, which runs under that filter at
DEBUG with a forged `id` and an unknown tool and method). The `mcp` fuzz target posts
arbitrary bodies under the same filter and fails on any log event that isn't one line free
of control characters. `RUST_LOG` replaces the filter, so the binary's log format also
escapes every control character in a span's or an event's fields: whatever a filter lets
through, an event is one line and no escape reaches the terminal
(`log_fields_hold_no_control_characters`). For that, every log event indice writes is one
line; the `web_archive:` section to paste in is printed by `indice config`
(`config_offers_the_web_archive_section`). An internal failure quotes the request's id, read when rmcp builds
the handler for the request, since rmcp runs the tools on tasks of its own where the id's
task-local can't be read (`an_internal_failure_quotes_its_reference`).

---

## Threat Model

Every security judgement indice makes rests on a premise about who is on the
other end, and this section records which premise is in force. Without it, the
same code reads as right or wrong depending on who is assumed. An arbitrary local
filesystem path in `POST /api/archives` is a *feature* for a staff member with a
NAS mount and a server-side file read for a stranger. An error message carrying
a path is *helpful* when the reader is the operator. "No `users.yaml` means every
authenticated user is an admin" is the documented default, argued for in the code
as upgrade safety. None of those are defects on a laptop, all of them are defects
on the open web, and a review cannot tell which it is looking at without being
told.

So this section names the premises. Each guarantee below is stated with the test
that pins it, which is what makes an unpinned guarantee visible as a gap rather
than as prose.

**What this covers:** who may reach indice and what they may do. The two
deployment shapes, the principals in each, the write surface, and the
forward-auth contract.

**What it leaves out, deliberately:** the Browsertrix and Archive-It credentials
and what a curator can make the server do with them; the audit log's contents as
a privacy artefact; the index's own integrity against a writer. Each is a real
trust question and each wants its own treatment. Folding them in here produces a
document nobody rereads, which is the failure mode this section exists to avoid.

### The two shapes

|  | **Workstation** | **Server** |
|---|---|---|
| bind | loopback, enforced by `Access::local` | external, proxy in front |
| requires | nothing | an identity provider, a roster, its own public URL (`--site-url`) and a replay hostname (`--replay-url`) |
| who may read | whoever reaches the port | anyone |
| who may write | whoever reaches the port | roster-listed users |
| `users.yaml` | not consulted | authoritative |
| login | none | the proxy's |

There is no third shape. A non-loopback bind with no `--auth-proxy-header`
refuses to start, and a read-only public instance is a roster with nobody in it
rather than a mode.

### Principals

**On a workstation** there are two principals. The first is whoever reaches the
port, and it is broader than it sounds. It includes every other
account and every other process on the machine, anyone at the far end of an
`ssh -L`, and every peer of a tailnet when `tailscale serve` is pointed at the
port. A second shell can `curl -X POST .../api/collections/x/delete` and the
collection is gone.

indice does not try to narrow that, because **header inspection cannot
authenticate a caller**. A check on `Host` holds against a browser, where script
cannot set that header, and falls to `curl -H 'Host: 127.0.0.1:8080'` through
any Host-preserving proxy, which is what Go's `httputil.ReverseProxy` and
therefore `tailscale serve` is. As a rule about *who* may use the workstation,
a check that refuses the honest tunnel while admitting the dishonest one is
worse than none, because it reads as a boundary.

What a `Host` check is good for is the browser itself, and that is the one use
a workstation makes of it. DNS rebinding is a browser pointed at the port under
the attacker's name, so a workstation answers only to loopback names (see *The
browser is not a trusted intermediary* below). A browser through `tailscale
serve` is refused by the same check, since indice cannot tell it from a
rebound one, and a client that sets its own `Host` is not.
`manage.rs::a_workstation_serves_a_tunnelled_caller_under_a_loopback_name` pins
both halves, so adding a guard against tunnelled callers means changing this
section first.

The promise a workstation makes is therefore: **a loopback bind keeps indice off
the network, and makes no claim about any person.** It is the right tool when the
machine is yours. Share the archive and you want the server shape.

The second principal is **a capture you indexed**, and it is easy to miss because
it is not a person and it never reaches the port. Archived JavaScript runs when
you replay it, on the replay listener's origin rather than indice's, so it can
neither write as you nor read `/api/search`, `/api/annotations` or any HTML
page, which carry no CORS header. What it can read is what the replay origin
holds: every capture this browser has replayed, since they share that origin's
service worker and storage, and `/files/{id}`, which any page can read (see *Not
defended*).

For a laptop of public-web captures that is close to theoretical. It stops being
theoretical when some of the captures are not public: a Browsertrix browser
profile records an authenticated session, and an intranet or embargoed crawl
holds material the capture's author never meant to publish. One hostile WACZ
replayed in the same browser can read those.

**On a server** there are six:

| Principal | Holds | May |
|---|---|---|
| anonymous reader | nothing | read everything the site serves |
| authenticated stranger | an IdP session | the same; the roster leaves them a `Reader` |
| curator | a roster entry | accession, describe, annotate, undo their own work |
| admin | a roster entry | all of that, plus delete any crawl or collection, plus moderate notes |
| the proxy | the shared secret | assert who the caller is |
| the operator | the filesystem | everything, by editing `users.yaml` or the archive directly |

The operator is listed because they are outside the model, not inside it.
Anything that can write `<home>` can grant itself any role, so the roster is a
control over users of the web interface and not over users of the host.

Four things vary independently within the Server shape, and none of them is a new
shape: whether the roster is present, whether reads are gated at the proxy as
well as writes, whether the proxy forwards identity on every path or only on some,
and whether the curators are colleagues under an acceptable-use policy or
approved strangers. That last one is the only one that changes which risks
matter, and it is the one indice cannot detect.

### Guarantees, and the tests that pin them

**Authentication is the proxy's, and indice checks the proxy's work.**

- A forwarded identity is trusted only when the shared secret arrives with it, so
  a client that forges the identity header, or a request that bypassed the proxy,
  gets 403. `manage.rs::forward_auth_gates_management_routes`
- Either header arriving twice makes the caller anonymous, so a proxy that adds
  its header after a client's copy cannot be made to vouch for the client's.
  `manage.rs::a_duplicated_identity_or_secret_is_anonymous`
- The local operator identity cannot be claimed by a remote caller.
  `identity.rs::the_local_operator_is_not_claimable_by_a_remote_user`
- `Access::local` refuses a public bind at construction, and `serve_on_listeners`
  re-checks against the real sockets, the replay listener's included.
  `server/tests.rs::local_access_refuses_a_public_bind`,
  `replay_origin.rs::a_workstation_refuses_a_replay_listener_off_loopback`

**Authorization is indice's, and it is checked by type.** `Curator` and `Admin`
are witness types whose field is private to `server::auth`, so a handler that
mutates cannot be written without one and a forgotten gate is a compile error.

- Every management route demands the privilege it should.
  `authz.rs::every_management_route_demands_the_right_privilege`
- An anonymous caller gets 403 from all of them, which matters because the
  routes are always mounted. `manage.rs::anonymous_is_refused_from_every_management_route`
- A display cookie renders chrome and authorizes nothing.
  `authz.rs::a_display_cookie_alone_cannot_write`
- A curator deletes their own crawls and not a peer's.
  `authz.rs::a_curator_deletes_their_own_crawl_but_not_a_peers`,
  `identity.rs::a_curator_deaccessions_only_their_own_crawls`
- Notes are author-gated, and only a rostered admin moderates anyone's.
  `authz.rs::notes_are_author_gated_but_admins_moderate`,
  `authz.rs::without_a_roster_notes_stay_author_only`
- An empty roster means nobody, and a malformed one is an error rather than a
  shrug. `identity.rs::an_empty_roster_is_not_the_same_as_no_roster`,
  `identity.rs::a_malformed_roster_is_an_error_not_a_shrug`
- Crawlers may list only indice's own pages, and may fetch all but what is
  expensive to serve; the replay origin lists nothing.
  `security_headers.rs::crawlers_list_only_indices_own_pages_and_skip_what_is_costly`
- The request log keeps a request's path, never its query string or the
  client's address. `errors.rs::the_log_keeps_no_search_terms_and_no_addresses`
- A replay path or a path under the Memento prefixes is logged cut to its crawl,
  collection, route or prefix, since the rest names the page someone read or
  looked up.
  `server::tests::a_replay_path_is_logged_without_the_page`
- A job that fails, an add or an import, is logged as a warning with who
  started it, what it was asked to do and why, and each URL in the warning is
  cut to its scheme, host and path, so a password or a presigned signature in
  it is not. A failed fetch names its URL the same way, in the error and in
  the indexer's warning for a record it skips.
  `errors.rs::a_failed_add_is_in_the_log`,
  `errors.rs::a_failed_import_is_in_the_log`,
  `http_range.rs::a_url_in_the_log_loses_its_secrets`,
  `http_range.rs::a_host_that_stalls_is_given_up_on_once`
- A failure tells a public caller only that something went wrong, with a request
  id, and logs the whole error under that id. The helper that answers with the
  detail is reachable only through `Curator::error_response` and
  `Admin::error_response`, so a public handler cannot use it. A handler that
  formats an error into its own response by hand is not caught by the type;
  only gated handlers do that today (the import tabs' `502`s, the upload quota,
  job progress).
  `errors.rs::a_public_failure_answers_with_a_reference_and_logs_the_cause`,
  `errors.rs::a_curator_is_told_what_failed`,
  `errors.rs::an_admin_is_told_what_failed`,
  `errors.rs::a_failure_on_the_replay_origin_has_a_reference_too`,
  `errors.rs::an_unreachable_browsertrix_is_named_but_not_described`

**The browser is not a trusted intermediary.**

- A cross-site POST is refused on every management write, on a workstation too.
  `manage.rs::cross_site_post_is_rejected_on_every_management_write`,
  `manage.rs::local_manage_mode_is_csrf_protected_too`,
  `manage.rs::sec_fetch_site_cross_site_is_rejected_without_origin`
- A server compares a write's `Origin` with its `--site-url`, never with `Host`
  or `X-Forwarded-Host`, and will not start without one; a workstation compares
  with its own loopback `Host`.
  `server/tests.rs::a_server_compares_with_its_site_url_whatever_the_headers_say`,
  `authz.rs::a_server_without_its_site_url_refuses_to_start`
- A request to a workstation by DNS rebinding is refused, read or write, on both
  listeners: a workstation answers only to a loopback `Host`.
  `server/tests.rs::local_mode_refuses_a_rebound_non_loopback_authority`,
  `replay_origin.rs::a_workstation_refuses_a_rebound_name_on_both_listeners`,
  `manage.rs::a_workstation_serves_a_tunnelled_caller_under_a_loopback_name`
- The CSRF layer is outermost, so a cross-site request is refused before
  forward-auth looks at credentials and the caller learns nothing about whether
  a forged identity would have been accepted.
  `manage.rs::csrf_guard_runs_before_forward_auth`
- On a server, `/files/{id}` and a note's JSON-LD are readable cross-origin and
  never with credentials. On a workstation no other site may read them: its
  archive may be private, a WACZ's id is a hash of its path and so guessable,
  and its own replay reads `/files` from the replay origin itself.
  `authz.rs::files_allows_anonymous_cross_origin_reads_only`,
  `authz.rs::a_workstation_lets_no_other_site_read_its_files`,
  `manage.rs::a_workstation_lets_no_other_site_read_its_notes`

**Archived pages cannot act as the person replaying them.** Replay runs on an
origin of its own, so the browser keeps a capture's script away from indice.

- A hostile capture that escapes wombat to ReplayWeb.page's own window cannot
  create a collection, by a relative URL or by the app's, and cannot reach the
  viewer's page. `browser.rs::a_hostile_capture_cannot_write_as_the_reader`
  (a browser test, run with `--ignored`)
- The replay listener has no write route and no page, and resolves no identity.
  `replay_origin.rs::the_replay_origin_has_no_write_or_page_routes`,
  `replay_origin.rs::the_replay_origin_resolves_no_identity`
- Nothing on the app origin boots ReplayWeb.page.
  `replay_origin.rs::the_app_origin_serves_nothing_that_replays`
- Opened on its own, the replay frame refuses to replay: ReplayWeb.page's
  `requireSubdomainIframe` holds it to a cross-origin frame.
  `browser.rs::the_replay_frame_refuses_to_replay_unframed`
- A server will not start without a replay origin.
  `replay_origin.rs::a_server_without_a_replay_origin_refuses_to_start`
- The replay origin replays only this server's own archives, and only in
  indice's replay frame, so nobody can show their own WACZ under its hostname.
  A guard served ahead of ReplayWeb.page in `/replay/ui.js` checks the source,
  and that the shell is framed by `/replay-frame`, in every page that loads
  the player, including the shell the service worker serves without asking the
  server. Who may embed the frame is `frame-ancestors`'s question, below.
  `browser.rs::replay_plays_only_its_own_archives`,
  `replay_origin.rs::the_replay_origin_serves_the_frame_and_replayweb`

**The browser is told what indice's pages may do.** One policy per origin, in
`server::headers`: the app's runs only indice's code, the replay origin's says
only who may frame it.

- The app origin allows script, style and images from itself alone, frames
  only the replay origin, and is framed by nothing; a refusal carries the
  policy too. Framed by nothing because of clickjacking: a hostile page that
  frames the workroom under a decoy turns a curator's click into a Delete, and
  the CSRF check cannot see it, since that click is on indice's own page.
  `security_headers.rs::the_app_origin_allows_only_its_own_code`,
  `security_headers.rs::a_refusal_carries_the_headers_too`
- Every page indice serves works under that policy, which a browser checks by
  reporting nothing but a probe of the test's own.
  `browser.rs::every_page_runs_under_its_content_security_policy`
- An operator's analytics snippet (`analytics:` in config.yaml, checked by
  `analytics::Analytics`) is the one addition. It goes as written into the
  `<head>` of every app page, the viewer's included, and the app's policy adds
  its origins to `script-src`, `connect-src` and `img-src` and a `sha256-`
  hash for each of its inline scripts, never `'unsafe-inline'`. The operator
  is trusted with what the snippet does, as with `users.yaml`; indice keeps
  the policy's shape and keeps the snippet off the replay origin. Unset, the
  policy is unchanged. An origin that can't be a policy source stops the
  server.
  `security_headers.rs::an_analytics_snippet_is_let_in_on_the_app_origin_only`,
  `security_headers.rs::an_analytics_origin_a_policy_cant_name_stops_the_server`,
  `browser.rs::an_analytics_snippet_runs_beside_replay`
- Replay may be framed only by itself and the site, when the site is known.
  `security_headers.rs::the_replay_origin_says_only_who_may_frame_it`,
  `security_headers.rs::a_workstations_replay_may_be_framed_only_by_its_viewer`

**A curator-supplied WACZ cannot take the indexer's memory.**

- No WACZ member is inflated past the limit, whatever its zip header says: page
  lists, the CDX at both compression layers, and WARC records.
  `wacz.rs::a_pages_bomb_is_refused`,
  `wacz.rs::a_gzipped_cdx_bomb_is_refused_while_it_inflates`,
  `wacz.rs::a_record_that_inflates_past_the_limit_is_refused`
- A WACZ that asks for more is refused whole, naming the member and the setting.
  `integration.rs::a_wacz_bomb_is_refused_and_not_added`
- A WACZ whose zip lists the same bytes under more than one name is refused
  before anything is read, so a crawl cannot be indexed, or a WARC scanned,
  once per name. `ingest/tests.rs::a_wacz_whose_entries_share_bytes_is_refused`
- A record that many CDX lines point at is fetched by the first page to list
  it, and by another only when the record holds that page's own URL, so it is
  not extracted, or written as a page, once per line.
  `pages.rs::a_record_many_pages_point_at_is_fetched_once`
- Indexing does not hold the crawl's text: a page's sources are merged a page at
  a time, and each source still wins where it should.
  `ingest/tests.rs::each_source_wins_where_it_should_on_both_paths`
- Only one large record inflates at a time, and a record whose CDX length is past
  the limit is not fetched. `wacz.rs::only_a_large_record_takes_the_shared_lock`,
  `pages.rs::a_cdx_length_past_the_limit_is_not_fetched`
- A record of a few MiB is read, and its text extracted, alone.
  `pages.rs::a_multi_megabyte_record_is_read_alone`
- No more than `index.max_extract_mb` of a page is read for text, and a larger PDF
  is not parsed. A PDF whose record the CDX already shows is longer than that,
  with `PDF_RECORD_HEADROOM` for its headers and gzip's overhead, is not fetched
  either: it is indexed by its file name from the CDX, since fetching it would
  only hold it in memory to throw it away.
  `pages.rs::a_pdf_longer_than_the_extract_limit_is_indexed_by_name_unfetched`,
  `pages.rs::a_record_within_the_headroom_or_not_a_pdf_is_still_fetched`,
  `pages.rs::a_pdf_past_the_extract_limit_is_indexed_by_name_unread`,
  `pages.rs::text_past_the_extract_limit_is_not_read`,
  `integration.rs::text_past_max_extract_mb_is_not_indexed`
- A response recorded as it was sent, compressed (`Content-Encoding` gzip,
  deflate or br), is read for text decoded (`http_body::decode`), as a browser
  reads it, and so is one framed `chunked`, though only when its body starts
  with a chunk-size line: a crawler may unframe the body and keep the header.
  No more than `index.max_extract_mb` is inflated, which the limit on a PDF
  counts too, and never more than `index.max_member_mb`, so "no limit" on text
  is not no limit on memory. A body that inflates past `SMALL_RECORD` takes the
  large-record lock first, as a record that large as stored does. A body that
  won't decode, as one a crawler decoded but kept the header of, is read as it
  was before its `Content-Encoding` and named in a warning.
  `http_body::tests::no_more_than_the_limit_is_inflated`,
  `http_body::tests::a_body_marked_chunked_that_is_not_is_left_framed_as_it_is`,
  `http_body::tests::a_body_that_cannot_be_decoded_falls_back_unframed`,
  `pages.rs::a_compressed_body_inflates_no_further_than_the_record_limit`,
  `pages.rs::a_body_inflating_past_a_small_record_waits_its_turn`,
  `pages.rs::a_compressed_page_is_read_as_its_text`,
  `pages.rs::a_page_its_header_wrongly_calls_compressed_is_read_as_stored`,
  `pages.rs::a_compressed_pdf_past_the_limit_once_inflated_is_unread`,
  `integration.rs::compressed_pages_are_indexed_as_their_text`
- HTML is read without building its tree, and reading stops past 512 elements
  held open at once (`search::MAX_OPEN`), which bounds both the memory a page
  can make the parser hold and the time it spends looking through them.
  `search::tests::reading_stops_past_max_open_elements`
- A PDF is read for text in a child process, one at a time, under
  `index.pdf_memory_mb` (Linux) and `index.pdf_timeout_secs`; one stopped at
  either is indexed by name and the ingest carries on.
  `indice-bin/tests/pdf_child.rs::a_pdf_past_its_memory_limit_is_indexed_by_name`,
  `pdf_child.rs::each_way_a_child_ends_is_told_apart`
- A remote host that answers a range with more than was asked is refused.
  `http_range.rs::a_range_longer_than_asked_for_is_refused`
- A remote host that stalls is given up on, so it cannot hold the index lock
  that every other ingest and deletion waits for: a fetch waits at most 30s for
  the name to resolve and to connect, and 60s for headers or any read, and fails
  once a minute brings less than 64 KiB. The first timeout fails the ingest; it
  is not retried, and no later record goes back to that host. The Archive-It and
  Browsertrix clients have the same timeouts.
  `http_range.rs::every_agent_has_timeouts`,
  `http_range.rs::a_body_that_trickles_is_stopped`,
  `http_range.rs::a_host_that_stalls_is_given_up_on_once`,
  `pages.rs::a_stalled_host_fails_the_crawl_where_a_bad_record_is_skipped`,
  `archiveit.rs::the_real_transport_has_timeouts`

**Curator-supplied content does not become executable or escape its directory.**

- Note HTML is sanitized. `manage.rs::annotation_note_html_cannot_carry_executable_markup`,
  `markdown.rs::raw_html_is_escaped_not_passed_through`
- An upload whose name is too long to be a file is refused with a 400 before
  any of it is read, and a WACZ is filed under a name that fits, a suffix for a
  name already taken included. `manage.rs::an_upload_whose_name_is_too_long_for_a_file_is_refused`,
  `acquire.rs::every_filed_name_fits`
- A hostile timestamp cannot escape the events directory.
  `events.rs::a_hostile_timestamp_cannot_escape_the_events_directory`
- The public annotation API never discloses a login address.
  `manage.rs::public_annotation_api_never_exposes_a_login_address`

**Is a curator-supplied WACZ trusted input?** On a workstation, yes: you chose the
file. On a server, no. Zip entries are read by name or index and never extracted
to a path taken from the archive, so zip-slip is structurally impossible. A WACZ
can still ask for far more than it holds, since a zip entry inflates to a
thousand times its size. Two things bound what it can cost. Indexing goes a page at
a time (see *Indexing Pipeline*), so memory does not grow with the crawl's text. And
no member is inflated past `index.max_member_mb` (default 1024 MiB): metadata, the
page lists and the CDX (at both its compression layers) are read through
`wacz::Limited`, and an entry whose header already declares more is refused unread.
Past the limit on those, the ingest fails and the crawl is not added. A single WARC
record over it, by its CDX length or what it inflates to, is skipped with a warning
and the crawl is indexed without it, as warcinfo is skipped. Records inflate in
parallel only up to 2 MiB; past that a worker waits its turn, so one large record
is in memory, and being read for text, at a time. No more than
`index.max_extract_mb` (default 50 MiB) of a page is read for text, since a PDF's
text costs many times its size. The limit applies on a workstation too, because it protects
the indexing machine whoever started the ingest. What a WACZ costs on *disk* in temp files (a URL
downloaded because it can't be streamed, a remote WACZ's page lists, a
deflated WARC or inner WACZ inflated to be read) is bounded for a curator's
accession by the archive's room under `uploads.max_total_gb` (`wacz::Scratch`,
set through `Ingest::scratch_limit`), counted across every temp file one WACZ
makes; the CLI, like the upload limits, is not bounded. Replay,
where hostile input would otherwise matter most, isolates every capture alike; see
*Guarantees*.

### Assumptions

| Assumption | What breaks if false |
|---|---|
| The proxy strips a client-supplied copy of the identity header | A forged identity still needs the secret, so nothing breaks. This is belt and braces, and the shipped `Caddyfile` does both |
| The shared secret stays secret | Anyone who has it is every user at once. Keeping it so is the operator's job |
| ~~The operator meant the roster default~~ | Closed: a server refuses to start without `users.yaml`, and a roster that goes malformed or missing keeps the last good one |
| Writers are not hostile to the host | Closed. Adding by reference over HTTP takes a URL only, in both shapes, and on a server that URL must resolve to a public address (`--allow-internal-fetch` opts back in). The CLI still takes a path. The Browsertrix and Archive-It hosts stay unrestricted on purpose: they are operator configuration read from the environment, never request input |
| Writers are not hostile to the disk | Configurable: `uploads.max_mb` and `uploads.max_total_gb` bound one WACZ and `archive/` with `tmp/`. Unset is unlimited, so an operator taking curators they do not know must set them. Archive-wide, so one curator can still use everyone's share. A failed ingest takes back the file it filed (`a_failed_ingest_removes_the_copy_it_filed`, `manage.rs::an_upload_that_fails_to_index_leaves_nothing_behind`) |
| Readers are not hostile to availability | Closed for one client, bounded for many. A query is capped at 2 KiB, index reads run on the blocking pool, quick routes time out at 30s, and a server caps quick requests in flight (256), each client's rate (a burst of 100, then 20/s), and open `/files` streams (64 per client, 512 in all). Many clients together are bounded by the global caps, not refused one by one, so a large enough crowd degrades the site to `503` for everyone |
| ~~Error text is read by the operator~~ | Closed: a public route answers a failure with a request id and logs the cause under it; only a curator or admin is told what went wrong |
| ~~A browser will apply sensible defaults~~ | Closed: indice sets a policy per origin (`server::headers`). The app origin allows only its own script, style and images, frames only the replay origin and is framed by nothing; both origins refuse sniffing and send `Referer` only to themselves. The proxy sets HSTS. What is left loose is listed under *Not defended* |
| ~~The reader is a person~~ | Closed: crawlers may list only indice's own pages (`X-Robots-Tag: noindex` on the rest) and may fetch all but `/files/`, `/search`, `/api/` and `/manage/` (`robots.txt`), per origin in `server::headers::CrawlPolicy`. A crawler that ignores both is bounded by the rate limits, which never refuse `/robots.txt` |
| ~~Logs are not a privacy artefact~~ | Closed: indice logs a request's path, never its query string or the client's address; the one address it logs is a client a limit refused. The shipped stack turns off oauth2-proxy's per-request log and rotates container logs |
| ~~Curators supply well-formed WACZs~~ | Closed for memory: no WACZ member is inflated past `index.max_member_mb`, and a remote range is read no further than was asked. Closed for disk where `uploads.max_total_gb` is set: what a curator's WACZ inflates to temp files is bounded by the archive's room (`manage.rs::an_upload_may_not_inflate_past_the_archives_room`) |
| ~~Archived captures do not script their host~~ | Closed: replay runs on an origin of its own, with no write route and no identity, and a server will not start without one. A capture's script still runs there and can forge the frame's messages to the viewer, which move the banner or pre-fill a note the reader must still save |

A future premise change, a PaaS deployment, a multi-tenant host, or the
federation work, gets checked against this table rather than re-derived.

### Not defended

Saying so here is what stops these being re-litigated.

- **indice authenticates nobody.** Credential stuffing, password policy, MFA and
  session lifetime belong to the proxy. The gain is that one header contract
  covers Shibboleth, OIDC, and whatever an operator already runs; the cost is
  that indice cannot tell a compromised account from its owner.
- **Archived script runs, on the replay origin.** That is replay's job, and the
  origin is what contains it. Within that origin it is unconstrained: one
  capture's script can read every other capture this browser has replayed,
  since they share the replay origin's service worker and storage. On a
  subdomain of the site, the replay origin is also *same-site* with it, so its
  script can set cookies on the parent domain; indice's own cookie is host-only
  and authorizes nothing, but other services on that domain may care. A
  separate registrable domain for replay removes that, which is why the deploy
  guide mentions it.
- **On a server, `/files/{id}` sends `access-control-allow-origin: *` on
  purpose,** so any page can replay a public archive. It never sends
  credentials with it. A workstation sends no such header.
- **The host.** Anything with write access to `<home>` owns the instance.
- **Availability under a determined attacker with many addresses.** Each client
  is limited, and the global caps keep the process alive, but a crowd large
  enough to exhaust them makes the site answer `503` to everyone until it
  passes. Distinguishing that crowd from real readers is a CDN's or a WAF's
  job, not a web archive's.
- **Authenticity of the archived capture.** indice records a SHA-256 per WACZ and
  verifies it on demand, which detects a changed file. It says nothing about
  whether the capture was honest when it was made. WACZ signing is a tracked
  follow-up.

---

## Tantivy Schema (Full-text Index)

Two document types share the same index, distinguished by `doc_type`.

| Field | Type | Stored | Indexed | Fast | Notes |
|---|---|---|---|---|---|
| `doc_type` | STRING | ✓ | exact | - | `"page"` or `"collection"` |
| `crawl_id` | STRING | ✓ | exact | - | Per-crawl (per-WACZ) hash, e.g. `e02536ec`; scoped by the `crawl:` filter |
| `crawl_name` | STRING | ✓ | - | - | Human-readable crawl (WACZ) name |
| `collection` | STRING | ✓ | exact | ✓ | Curated collection slug the crawl belongs to, for `collection:` filtering + faceting |
| `url` | STRING | ✓ | exact | - | Page URL (empty for collection docs) |
| `timestamp` | STRING | ✓ | - | - | 14-digit crawl timestamp |
| `title` | TEXT | ✓ | BM25 | - | Page title or collection name |
| `body` | TEXT | - | BM25 | - | Page body text (or collection description + seed URLs); indexed for search but **not stored** — the snippet copy is `body_snip` |
| `body_snip` | text | ✓ | - | - | Capped (~16 KiB) prefix of `body`, stored (not indexed) for snippet highlighting; the cap is the `stored_body_cap_kb` frugality knob |
| `description` | TEXT | ✓ | BM25 | - | Page `<meta description>` / og:description; shown as a snippet fallback |
| `headings` | TEXT | - | BM25 | - | Page `<h1>`/`<h2>` text; boosted at query time |
| `keywords` | TEXT | - | BM25 | - | `<meta name=keywords>`; searchable via default fields |
| `author` | TEXT | - | BM25 | - | `<meta name=author>` / `article:author`; also `author:name` |
| `domain` | STRING | ✓ | exact | ✓ | Exact host of the page URL, for `domain:` filtering + results display |
| `site` | STRING | ✓ | exact | ✓ | Registrable domain (eTLD+1, via the PSL), for the cross-subdomain `site:` filter + the Site facet |
| `url_tokens` | TEXT | - | BM25 | - | URL host + path split into words, so URL words are searchable as ordinary terms |
| `year` | u64 | ✓ | numeric | ✓ | Four-digit crawl year, for `year:2021` / `year:[2020 TO 2023]` + the Year facet |
| `month` | u64 | ✓ | numeric | ✓ | Six-digit crawl month `YYYYMM`, for `month:202103` / ranges + the results timeline |
| `type` | STRING | ✓ | exact | ✓ | Coarse media type (`html` or `pdf`), for `type:pdf` filtering + facet |
| `lang` | STRING | ✓ | exact | ✓ | Primary language subtag (`en`); from `<html lang>`, else detected from body text; `lang:en` filtering + facet |
| `status` | u64 | ✓ | numeric | - | HTTP status code, for `status:200` / `status:[200 TO 299]` |
| `modified` | u64 | ✓ | numeric | - | Year from the HTTP `Last-Modified` header, for `modified:2015` |

The capped body prefix (`body_snip`) and `description` are stored so Tantivy's `SnippetGenerator` can produce hit-highlighted excerpts without re-reading the source files, and so a result can show the description when the query didn't match the body. The full `body` is indexed for search (recall is unaffected by the cap) but **not stored** — only its capped prefix is, which bounds the doc store (see the size/scale model). `headings`, `keywords`, `author`, and `url_tokens` are indexed but not stored. Positions (for phrase queries) are kept on every phrase-useful field — `title`, `body`, `description`, `keywords`, `author` — and dropped only on `headings` (whose text is duplicated into `body`) and `url_tokens` (URL words are never phrase-searched).

The facet dimensions (`collection`, `site`, `type`, `lang`) and the numeric `year`/`month` are **fast** (columnar) fields. Fast storage is what lets them back Tantivy *terms aggregations*, which compute the per-value counts for the facet sidebar and the timeline. The string facet fields use the `raw` tokenizer so each field value is a single term (one bucket), rather than being split into words. Note the **Site facet is the registrable domain (`site`)**, not the raw host — so a whole site groups across subdomains; `domain:` remains available for exact-host filtering. `lang` is taken from the declared `<html lang>` when present, else detected from the body text with `whatlang` (single dominant language, only when confident); the code is normalized to a 639-1 subtag so declared and detected values unify.

### Query behavior

`SearchIndex::search_faceted(query, limit, offset)` runs one query and returns a page of
results, the total, facet counts, and the month timeline together (see *Faceted, temporal
discovery* below). `SearchIndex::search` is a thin wrapper returning just the hits.
`SearchIndex::facet_overview()` runs only the aggregation over a match-all query (the
homepage browse entry points); `facet_overview_scoped(FacetScope)` does the same restricted
to one collection (`collection`) or crawl (`crawl_id`) — this backs the **scoped facet
overview on the collection and crawl detail pages**, where each value (top sites, years,
types, languages) links into a search already scoped to that collection or crawl. The
crawl-scoped links use a `crawl:<id>` filter - a short alias rewritten to the `crawl_id`
field before parsing. Since the id is opaque, the search page resolves it to the crawl's
name for the active-filter chip.

Each facet lists at most its 50 busiest values (`FACET_SIZE`), and its group's `capped`
says when there are more, so a client never takes a cut list for the whole. The index is
asked for one more bucket than is listed, because a crawl's own record, and a page whose
URL has no registrable domain, store an empty value, which would otherwise take one of the
50 places and push a real value out; the empty bucket is dropped (pinned by
`a_facet_listing_every_value_is_not_capped` and
`a_facet_with_more_values_than_it_lists_says_so`). A collection's record carries its Site
facet as `sites` and `sites_capped`, read with the same scoped aggregation its page uses,
once per page view (`a_collection_lists_its_sites_as_search_counts_them`).

Queries go through Tantivy's `QueryParser`, configured in `search_faceted`:

- **Default fields** are `title`, `headings`, `body`, `description`, and `url_tokens`, so a bare word matches any of them. Other fields are reachable with explicit `field:` syntax (`title:climate`, `domain:example.com`).
- **AND by default** (`set_conjunction_by_default`): `climate policy` requires both terms. Users can still write `OR`, `-`, `+`, `"phrases"`, `(groups)`, and `^boost`.
- **Field boosts** (`set_field_boost`): title matches rank highest, headings next, then body/description/URL.
- **Lenient parsing** (`parse_query_lenient`): a malformed query (stray quote, empty `field:`) yields a best-effort query rather than an error, so the search box never returns a 500 while a user experiments with syntax. A query that parses but that the index cannot run, `field:*` on a field that is not a fast field or that the index doesn't have, is a 400 in indice's own words (`search::UnsearchableQuery`). Only the query the reader typed is checked for this, before indice's own clauses and collectors join it, so a schema error in indice's own part of a search is still a 500 and is logged. `server/tests.rs::a_search_the_index_cannot_run_is_the_readers_mistake`

The `<details>` "Search tips" panel on the homepage and results page documents this syntax for end users; its examples must stay in sync with this configuration.

### Schema changes and migration

Tantivy persists the schema inside the index directory (`index/full_text/meta.json`) and reuses it when the index is opened. Changing the schema — adding a searchable field or making fields *fast* for faceting — therefore makes an index built by an older binary *stale*. To avoid writing/querying against a mismatched schema, `SearchIndex::open` compares the stored schema to the current one and, if they differ, returns an error telling the user to run `indice reindex` rather than proceeding (which would otherwise panic on a missing field).

`indice reindex` performs the migration: it reads the manifest (`waczs.json`), builds a fresh index (with the current schema) from every registered source (files and remote URLs), and swaps it in for the old one. The manifest and collection names are preserved. The rebuild is **atomic**: the new index is built into a sibling `index/full_text.new` and promoted with rename swaps only once it completes, so a crash/kill/disk-full mid-rebuild leaves the existing `index/full_text` untouched (a running `serve` keeps reading it until the swap), and a crash *between* the two swap renames is recovered on the next `reindex` from the parked `full_text.old`. The cost is transient: old + new coexist on disk (~2×) until the swap. A partial rebuild (some sources skipped, above) is still swapped in — usable and no worse than the old index — while the command exits non-zero.

### Collection documents

One document per WACZ is indexed at `indice index` time. Its `body` concatenates the collection description and seed page titles and URLs from `datapackage.json`. This makes the collection itself searchable: a query for "attar" returns both individual pages from that site and the collection whose metadata mentions it.

### Page documents

One document per HTML response in the WACZ. `body` is extracted from the `<body>` element with `<script>`, `<style>`, and `<noscript>` removed.

### Index footprint & the size/scale model

indice's identity is small→institutional (a laptop's handful of WACZs up to an institution's TBs), so index footprint is a first-class concern. `indice stats` reports the on-disk size broken down by Tantivy segment-file type, the live doc count, bytes-per-doc, and projections to 1M / 100M docs — re-run it after any change to measure the effect (this is the "measure-first" model; deeper tuning is tracked under the *Scale* epic).

The file types and what drives them:

- **`store`** — the stored fields returned for results, dominated by the page **`body`** text kept for snippets. This is the largest, **corpus-linear** cost (≈64% on a measured 21.7k-doc / 118 MB corpus). It is compressed with **zstd** (set via `IndexSettings.docstore_compression` at index-create time; tantivy's default is lz4, which compresses text markedly worse). A `reindex` migrates an older lz4 index to zstd.
- **`pos`** — term positions, needed for phrase queries; dominated by `body` (~20%). Positions are kept on the phrase-useful fields (`title`/`body`/`description`/`keywords`/`author`) and dropped only on `headings` (its text is in `body`) and `url_tokens` (never phrase-searched) — the `.pos` win is small because `body` dominates it, so the short metadata fields keep positions rather than silently breaking phrase recall.
- **`term`/`idx`** — the inverted index; intrinsic to search (~16%).
- **`fast`** — columnar values backing facets/sorting (`year`/`month`, `site`/`domain`/`media_type`/`lang`); small.
- **`fieldnorm`**, **`del`** (deletes), **`meta`** (JSON bookkeeping) — minor.

The dominant costs are attacked directly: zstd doc-store compression (`qw5.2`), capping stored `body` text with a snippet fallback (`qw5.3`), and dropping term positions on `headings`/`url_tokens` (`qw5.4`) — all applied on a fresh index or `reindex`. The stored-body cap is operator-configurable (`qw5.8`, see below), so a laptop can keep generous snippets while an institution dials it down. Faceted search is sub-linear (bounded by `CANDIDATE_CAP`) and stays under 100 ms at 1M docs; see the `scale_bench` example and the [scale guide](https://indice.page/docs/guides/scale/). Every such change should be chosen from an `indice stats` before/after, not intuition.

### Distribution & object storage (future, not yet needed)

The scale model says one node is comfortable to ~10M docs (`qw5.7` closed: no sharding needed yet; revisit at ~10 GB index or when facet/phrase latency exceeds budget). When that ceiling is reached, the options — weighed against indice's single-binary, *mutable*-data identity (crawls are deleted/re-collected; finding aids are edited) — are, in preference order:

1. **Local sharding** — several Tantivy indexes (per collection or time bucket) with query-time fan-in. Stays one binary on one machine; buys parallelism and caps per-index build/merge RAM. A stepping stone, not cross-machine.
2. **Object-storage-backed index + read replicas** — the natural "distribute" that keeps the ethos. Tantivy can open an index over a custom `Directory`, so the `index/` could live in an S3-style bucket with a local NVMe read-through cache: one writer publishes an immutable, versioned index; N stateless read-only `serve` replicas mirror shards on demand (cf. the `tantivy-object-store` crate; ~4 s cold / ~20 ms warm in published tests). Swapping `MmapDirectory` for an object-store directory is a contained change (`Index::open(directory)`), not a rewrite. Deletes stay workable via versioned rebuilds (readers pin a version).
3. **Quickwit** — a distributed search engine built *on* Tantivy (splits on object storage, petabyte scale). Deliberately excluded from the core: it's append-only/immutable-split (deletes are expensive and delayed — a poor fit for indice's routine deletes/re-collection) and a multi-component cluster, the opposite of one self-contained binary. An escape hatch only if indice ever pivots toward log-scale, append-only workloads.
4. **Federation** — a different axis: independent indice instances that cross-search/cross-link, distributing by *node* (e.g. per institution) rather than sharding one logical index.

A related idea: the **`archive/` directory itself** (the WACZ store) could optionally be object-storage-backed too. WACZs are already served over HTTP range reads at `GET /files/{id}`, so backing that with an S3-style bucket (serve_file range-proxying or redirecting to presigned URLs) is a natural fit and pairs with (2) — an entirely object-storage-resident home (`archive/` + `index/`) for a cloud deployment.

### Operator config (`<home>/config.yaml`)

An optional, hand-editable home-level config, committable alongside the archive, in the same YAML as the finding aids. It is deliberately forgiving: the file is optional, every field defaults, and unknown/missing keys are ignored, so it can grow (CSS override, theming, …) without breaking older or newer homes. `indice config` shows the resolved settings and the file path. It carries index tuning, the upload limits and the site text:

```yaml
index:
  # Bytes of page body text STORED per document for snippets, in KiB. The full
  # body is always indexed (search recall is unaffected); this only bounds the
  # stored copy used to render snippets. 0 = store the full body; omit for the
  # 16 KiB default. Applied on index/reindex — measure with `indice stats`.
  stored_body_cap_kb: 8
  # Tantivy indexing-buffer budget in MiB — the RAM ceiling / throughput knob for
  # building the index. Higher = faster bulk ingest, more RAM; omit for 50 MiB.
  writer_heap_mb: 256
uploads:
  # The largest single browser upload, in MiB, and the most the archive may
  # hold, in GiB. Both unset = unlimited; 0 is refused rather than read as that.
  max_mb: 2048
  max_total_gb: 200
site:
  # The archive's name, and what it holds in Markdown on the homepage.
  name: Riverside Library Web Archive
  tagline: Local news and community sites since 2019. Email [us](mailto:archive@example.org) to curate.
```

**The site text** is resolved once at startup into `views::Site` (defaults filled in, a blank value treated as unset, the tagline rendered by `markdown::render`), held in `AppState` and carried to every page by `views::Chrome`. `layout` takes the page's own title and appends the name, so no view spells "indice". The tagline appears only on the homepage, so anything an operator wants every visitor to read first, such as that the archive is a demo or whom to email for a curator's account, goes there. A role refusal of a browser page load (`GET`, `Accept: text/html`) answers 403 with `views::access_denied` rather than plain text (`Denied::for_page`), while API calls keep the plain refusal `manage.js` shows. The replay viewer is a static template, so `server::assets::viewer_html` fills its slots (the replay origin, `{{site_name}}`, the page's language and strings, and what to replay) in one pass over the template: it copies the template up to the earliest slot, writes that slot's value, and carries on after it, never looking inside a value it has written. A site name or a translation that contains the text of another slot therefore stays as written and cannot set the origin the viewer checks messages against (`viewer_strings_cannot_fill_slots`).

**The upload limits** bound the browser write surface only; the CLI is the operator at the machine. `max_total_gb` limits the size of `<home>/archive/` and `<home>/tmp/` on disk, measured by walking both (`index::archive_bytes`, symlinks not followed) rather than from the manifest. The manifest records only what indexed successfully, and `place_local_wacz` files an upload into the archive *before* it is parsed. A failed ingest takes that file back (`acquire::Placement::undo`: a copy is removed, a move is renamed back, a file used in place is left), and a Browsertrix download or Archive-It build is removed by the code that wrote it (`index::NewArchiveFile`). A crash between filing and recording still leaves a file with no entry, though, and a manifest-derived total would never see it. The walk counts what is actually there, including a Browsertrix download still being written as a `.part` file. URL and streamed Browsertrix sources store nothing locally and so add nothing, but a full archive refuses them too (`manage.rs::a_full_archive_refuses_a_url_too`), since indexing one writes temp files: the rule is that a full archive accepts nothing new. What indexing an accession writes to temp files (a download of a URL that can't be streamed, a remote WACZ's page lists, a WACZ whose WARCs are compressed, a compressed nested WACZ) is held to the room left as well (`admit` returns it; `scratch_room` when nothing is filed): those files are not in the archive and go once the WACZ is indexed, but a zip entry can inflate a thousandfold, and the archive limit is the one number that says how much disk an accession may cost. They are written under `<home>/tmp` (`index::scratch_dir`) rather than the system temp directory, so the limit is counted on the volume it measures, not a tmpfs that may be far smaller, and a staged upload is filed with a rename (`a_staged_upload_is_moved_into_the_archive`). `tmp/` is counted with `archive/`: a staged upload is already in the figure when its job is admitted (so `admit` is passed `0` for it), and a file a crash leaves there keeps counting rather than filling the volume unseen. Nothing sweeps them, because a CLI `indice index` on the same home may be using its own. Running the volume to `ENOSPC` is worse than a refused upload: the manifest survives it, since it is written atomically, but a Tantivy commit that fails mid-merge does not leave a tidy state.

Each accession is checked twice. A cheap check when the request arrives (`accession_budget`) refuses a full archive before a curator waits for a body, and a declared `Content-Length` past the budget before any of it is read. The check that holds the limit is the second one (`admit`), made inside the job after it takes the write lock, with the exact size by then known. The lock serialises every job that files into the archive, so uploads that each passed the first check while queued behind a long import cannot all spend the same room. An Archive-It import is admitted under the lock against the summed size of its WARCs. A Browsertrix download is admitted per resource, just before it downloads: those downloads deliberately run outside the lock, but each is a `.part` file under `archive/` while it runs, so each check counts the others. The overshoot left is two Browsertrix downloads admitted at the same instant, and a resource whose size Browsertrix does not report.

An upload is bounded as it streams, too. The route's `DefaultBodyLimit` follows `max_mb` plus 64 KiB for framing; it counts frames, so it stops a chunked body, but it never reads `Content-Length`, which is why the request-time check does. `stream_field_to_file` counts the file exactly and enforces the archive's remaining room, which can be tighter than `max_mb` and which the body limit knows nothing about. The `collection` and `name` text fields are capped at 4 KiB each whatever the config says, since `Field::text` would otherwise buffer an arbitrarily large field in memory. A URL that cannot be streamed and falls back to a temp download is bounded by `max_mb` the same way (`Ingest::download_limit`), since the response is whatever its host chooses to send. Over `max_mb` answers `413`; past the archive's room answers `507`, because the request is not too large in itself and a smaller file may still fit. A server refusing a body the client is still sending closes the connection, and a client that only reads after it has finished writing sees a broken pipe rather than the refusal, so the accession desk carries both limits and refuses a file that will not fit before sending it.

`Config::load` stays forgiving, because every ingest calls it and the command line must not stop over a setting it does not use. The server checks the `uploads:` section strictly at startup instead (`Config::check_upload_limits`), refusing anything that would quietly mean no limit: an unknown key, a key with no value, or `0`. It reads the file without a type, so a value elsewhere that YAML would take for a float too big to hold, as a generated archive id such as `20e496` can be, is read as text rather than stopping the server (`the_upload_check_reads_a_huge_number_elsewhere_as_text`). It logs the limits in force beside `access:` and `roles:`.

**`web_archive:`** holds what the web-archive.txt descriptor needs and indice can't derive (`config::WebArchiveConfig`): the archive's id, the organisation's type and details, how it crawls and on what authority. The descriptor is served only when `WebArchiveConfig::missing` is empty, and a blank value counts as missing, as does an `organisation:` with every line under it commented out, which YAML reads as null (`blank_web_archive_values_count_as_missing`). The values the specification's schema constrains (the id's pattern, a four-digit `established`, the email, the organisation's website) are checked by `WebArchiveConfig::check` when the server starts, and a wrong one stops it (`web_archive_values_the_schema_constrains_are_refused`, `a_bad_archive_id_stops_the_server`): a descriptor that fails the schema is worse than none. As with the upload limits, the check is the server's, not `Config::load`'s.

**The starter file.** `indice serve` writes `config::starter_config` to a home that has no `config.yaml` (`Config::write_starter`, called from `serve_on_listeners`): every setting commented out at its default, and a live `web_archive:` section with a generated id and guessed type, crawl and authority, so the descriptor is published from the first start and the log names the guesses to check (`serving_a_home_without_config_writes_the_starter`). It opens the file with `create_new`, so an existing file, the operator's or one indice wrote earlier, is never touched (`write_starter_leaves_an_existing_config_alone`). The id is stored because it must be stable: one generated on each start would make the archive a new one each time. `router()` doesn't write it, since tests and embedders build routers over homes that aren't theirs to change. A home it can't write to gets a warning and serves with the descriptor off. `the_starter_names_every_setting` fails when a `Config` field is added without a line in `config_starter.yaml`.

### Drafting descriptions with a language model

Optional, and off unless `config.yaml` has an `llm:` section. `llm.rs` is a generic client for any OpenAI-compatible chat completions endpoint (hosted, or local such as Ollama), so indice needs only an HTTP client and the operator chooses the model and whether text leaves the machine. It sets connect and overall timeouts and asks for JSON mode, retrying once without it for a server that refuses the parameter. The key comes from `INDICE_LLM_API_KEY`, read in the binary. The config is split by purpose: `llm:` says which model, and each use gets its own section (`describe:`), so later uses share the model.

`describe.rs` is the first use. `gather` collects what indice already knows about a collection: the finding aid's existing fields, each crawl's provenance and seed pages, `facet_overview_scoped`, and `SearchIndex::sample_pages`, which leads with the seed pages and then deals pages round-robin across sites from the stored `body_snip`, so no WACZ is re-read and every source works. `user_message` lays that out within `describe.max_input_chars`, sends a site's shared opening (its menu) once at most, and fences each page between `<<<PAGE n` and `PAGE n>>>`, breaking those markers inside page text. Archived pages are untrusted input: the prompt tells the model to ignore instructions in them, and the answer can only become draft text a curator reviews. `Draft::from_answer` accepts only `description`, `narrative`, `subjects` and `dates`, whatever the prompt asked for, and `Draft::fill_empty` applies a draft only where the curator left a field empty. Saving records `Collection::drafted` (model, service as the endpoint's host, fields, time) in the finding aid's front matter. The record lists the fields that hold a model's text word for word: `CollectionFields::merge_drafted`, run on every edit whatever its source, keeps an earlier draft's fields the edit left unchanged, adds the ones the edit sets to drafted text, and drops a field someone rewrote; an empty record is removed. In the browser, the editor's **Draft a description** button posts the form as it stands to `POST /manage/edit/{id}/draft` (`Curator`), which writes nothing: it re-renders the form with the draft filling empty fields and offered beside written ones (a "use the draft instead" checkbox), and hidden fields carrying the model, service, time and the drafted text of each field. On Save, `CollectionForm::take_draft` counts a field as drafted only if its text still matches that drafted text. On **Draft again**, fields still holding the earlier draft's text count as empty, so the new draft replaces them and the prompt doesn't present them as the archivist's. The route lives with the other management routes that call out (no request timeout); the bound is the client's `llm.timeout_secs`. Each request is audited (`Action::CollectionDraft`, with model and service). The server resolves `llm:`/`describe:` strictly at startup and logs the model, warning about plain `http://` to a public host. The provenance a curator posts is trusted as theirs to make: it describes their own finding aid.

### Ingesting large corpora

`index` accepts many WACZs at once (globs, or `--from-file`), and builds the
index to be practical at TB scale:

- **Incremental & resumable.** Each WACZ is committed and the manifest saved as
  it finishes, so an interrupted run (OOM, crash, Ctrl-C, power) keeps every
  completed crawl. Re-running the same `index` command **skips sources already
  indexed** into the collection and continues from where it stopped; `--force`
  re-indexes them. (Streaming, local-file, and Browsertrix sources resume this
  way. A `--download` remote URL is stored under its local archive path, whose id
  differs from the URL's, so a re-run re-fetches it rather than skipping —
  idempotent, but not skipped.)
- **RAM ceiling.** `index.writer_heap_mb` sets the Tantivy indexing buffer
  (default 50 MiB), the main lever on build-time memory vs. throughput; Tantivy
  splits it across indexing threads and merges segments in the background.
- **Measuring a run.** Time and peak RSS aren't instrumented in-process; measure
  a build with the OS, e.g. `/usr/bin/time -l indice index …` (macOS) or
  `/usr/bin/time -v` (GNU), and track the resulting footprint with `indice stats`.

---

## Snippets and Hit Highlighting

Search results include a `snippet` field generated by Tantivy's `SnippetGenerator`. The generator:

1. Re-tokenizes the stored `body` text
2. Locates the window with the highest density of matched query terms
3. Returns the window as a string with matched terms wrapped in `<b>` tags

The server renders these `<b>` tags in the search results HTML; CSS applies a highlight background color.

---

## Collection Metadata

`datapackage.json` inside each WACZ (WACZ spec §4) is read at index time and stored on the
WACZ's manifest entry.

Fields extracted:
- `title` - WACZ display name (falls back to filename stem)
- `description` - free-text description
- `created` / `modified` - ISO 8601 crawl / packaging dates
- `software` - crawler/packager software (also enriched from the WARC `warcinfo`)
- `keywords` / `licenses` - Frictionless Data Package extension fields (WACZ spec-blessed),
  surfaced as crawl keywords and a license/rights signal
- `warcinfo` `isPartOf` / `hostname` / `conformsTo` - stored on the crawl record
- Seed pages - first entries from the `pages` array (url, title, timestamp)
- **Capture-quality histogram** - HTTP status codes tallied from the CDX at index time (every
  capture, including the bodyless 4xx/5xx that never become search documents), stored compactly
  as `status_counts` on the crawl. Surfaces the 404/403/504 "absences" a clean-looking crawl can
  hide (a derived DACS *Appraisal* signal); no per-capture index bloat.

The crawl detail page shows this per crawl; the collection page aggregates it across members.
All fields are conditional, and the crawl-level ones populate on **reindex**.

---

## Collection Management

The manifest splits into a **git-committable curatorial layer** (the finding aids) and a
**derived index** (rebuildable from the WACZs). The line is: *curatorial = committed prose;
derived = rebuildable index.*

```
<home>/
  collections/<slug>/       # curator source of truth — commit this
    README.md               #   the finding aid (dir name identifies the collection)
    thumbnail.jpg           #   optional collection-level representative image
    crawls/<id>.md          #   optional per-crawl curator note
    crawls/<id>.jpg         #   optional curator-pinned crawl thumbnail
  archive/<slug>/…          # local WACZ files, organized by collection (browsable)
  index/                    # mostly derived — but see waczs.json below
    waczs.json              #   NOT derived: the only record of which crawls exist
    full_text/              #   the Tantivy index (rebuildable: `indice reindex`)
    thumbs/                 #   auto-selected representative-image cache (rebuildable)
    .index.lock             #   advisory lock serializing the index writers (empty of state)
    .manifest.lock          #   advisory lock serializing manifest read-modify-writes
```

Recommended for a curator keeping their home in git: `echo '/index' >> .gitignore` and
`git add collections/`. Everything a curator authors — prose, pinned images — lives under
`collections/<slug>/`.

**`index/waczs.json` is the exception, and it is not rebuildable.** Everything
else under `index/` can be reconstructed by re-indexing, which makes it easy to
treat the whole directory as throwaway — and it is not. `waczs.json` holds the
only copy of:

- **which crawls exist at all**, and which collection each belongs to;
- **where a remote crawl came from** — the URL, or the Browsertrix org/item —
  since nothing else records it;
- **crawl custody** (`added_by`), which decides who may delete what;
- **import provenance** (`browsertrix`, `archive_it`), which is also how an
  incremental re-import knows what it already has.

Lose it and local WACZs under `archive/` survive, finding aids survive, and the
index can be rebuilt — so it looks recoverable. What is actually gone is every
remote crawl (nothing remembers where to fetch it), every custody record, and
the ability to re-import without re-downloading. So back it up, or commit it.

Committing it works and diffs reasonably, with one thing to weigh first: it
stores `added_by` as a `SubjectId`, derived from a login address. That is
deliberate everywhere else — the crawl page is public, so names resolve through
`users.yaml` at render time rather than being baked in — but a *public* git
repository would publish those identifiers in its history, where they are
awkward to remove later. A private repo, or a backup outside git, avoids the
question.

(The two `.lock` files hold no state — they exist to be locked — but neither
should be deleted while indice is running: see the note on inode stability
below. Removing one out from under a running process leaves it holding an
orphaned inode while the next process locks a fresh one, which is two
"exclusive" holders and no error.)

**Every crawl belongs to a collection** (there are no auto "singleton" collections): `import`
supplies it; hand-`index` requires `--collection` (see *Two-level collection model*).

### Finding aids (`collections/<slug>/README.md`)

Each collection's descriptive metadata is a Markdown file with YAML **front-matter** (the short
structured fields) and a Markdown **body** (the narrative). The file is the source of truth:
`indice collection set …` writes it, and a curator can equally hand-edit and commit it; the id
is the collection **directory** name.

```markdown
---
name: SUCHO Ukraine
created: 2026-07-01T00:00:00Z
creator: Saving Ukrainian Cultural Heritage Online   # DACS Name of Creator / EAD <origination>
dates: 2022–2023                                      # coverage statement / EAD <unitdate>
rights: See individual sites; archived for research  # access & use / EAD <userestrict>
subjects: [ukraine, cultural heritage]               # access points / EAD <controlaccess>
---
## Scope and Content
Why this was archived… (EAD <scopecontent>)

## Custodial History and Appraisal
How it was acquired, why these seeds, and what is *absent* (EAD <custodhist>/<appraisal>).
```

The fields are framed against **DACS** / **EAD** (see *Discovery, Provenance & Collections*
below) rather than flat Dublin Core: the collection is described richly once (the `archdesc`),
and Scope & Content / Custodial history / Appraisal collapse into the one narrative body (a
finding aid is a prose document with sections, not a set of columns). The body is rendered to a
**safe HTML subset** (`markdown.rs`: raw HTML escaped, link/image schemes restricted to
http/https/mailto, images neutralized to alt text) since curator- and importer-supplied content
is untrusted. Curator/importer edits merge with a *fill gaps, curator wins* policy
(`CollectionFields`): an importer sets a field only when it is still empty, so hand edits survive
re-sync. A legacy `index/collections.json`, or an earlier flat `collections/<slug>.md`, is
migrated to the `collections/<slug>/README.md` form on open/save.

The DACS front-matter fields are **scaffolded as empty blanks** rather than omitted when unset —
a freshly-created finding aid writes `creator: ""`, `dates: ""`, `rights: ""`, `description: ""`,
`subjects: []` — so a curator opening the file sees exactly what to fill in (fill-in-the-blank,
not a guess-the-schema). The blanks are a *display scaffold only*: `parse_finding_aid` maps a
blank back to unset, so ingest still seeds it (fill-gaps) and the collection page's "Still needed"
prompt still fires. `curator` (the instance/repository operator, not a per-collection gap) stays
omitted when unset, and the narrative body is left un-templated so the Scope & Content nudge isn't
fooled by placeholder prose.

Per-crawl notes live in `collections/<slug>/crawls/<id>.md` (plain Markdown), for documenting a
single crawl's context or absences without repeating the collection-level description (DACS
multilevel inheritance). Curator-pinned crawl thumbnails sit alongside as
`collections/<slug>/crawls/<id>.jpg`, and a collection-wide image as
`collections/<slug>/thumbnail.jpg` — all committable; auto-selected thumbnails stay in the
derived `index/thumbs/` cache.

### Derived index (`index/waczs.json`)

`waczs.json` is the authoritative **registration ledger** — the list of sources and each one's
collection membership (recoverable only here, since `Url`/`Browsertrix` crawls have no local
file to scan) — plus the extracted/derived provenance cache. It's machine-owned and never
hand-edited; `reindex` rebuilds the extracted fields from the registered sources.

```jsonc
// waczs.json - one entry per WACZ member
[
  {
    "id": "e02536ec",
    "collection": "demo",                       // -> collections/demo/README.md; authoritative membership
    "source": "archive/attar.wacz",
    "name": "Attar Silas",
    "date_indexed": "2026-07-01T00:00:00Z",
    "file_size": 104857600,
    "sha256": "e3b0c44298fc1c149afbf4c8996fb924...",
    "crawl_date": "2026-02-24T00:00:00Z",
    "software": ["browsertrix-crawler 1.0.0"],
    "seed_pages": [ { "url": "https://www.attarsilas.fr/", "title": "Attar Silas", "ts": "20260224005439" } ]
  }
]
```

- `source`: a local file path (stored relative to `<home>` when under it, e.g. `archive/attar.wacz`; absolute otherwise) or an `http(s)://` URL. Relative paths resolve against `<home>` at serve time, so the whole home folder is portable.
- `id`: first 8 hex chars of SHA-256 of the source string - relative sources give IDs that are stable across moves. Collection ids are slugs of the collection name.
- Re-indexing the same source upserts its WACZ entry. Every crawl belongs to an explicitly named collection (no singletons).
- Collection descriptive metadata lives in `collections/<slug>/README.md` (above), not in the index. An older single-file `collections.json` (flat, per-WACZ with a `source` key), a `collections.json` groups file, or a flat `collections/<slug>.md` is detected and **migrated** on open/save.
- For a **file** source, `GET /files/{id}` streams the registered file with byte-range support; only registered files are served, so arbitrary filesystem access is not possible.
- For a **URL** source, replay points wabac.js directly at the remote URL (the host must provide range + CORS); `GET /files/{id}` just redirects there. indice never proxies remote bytes.
- For a streamed **Browsertrix** source, a replay manifest lists a presigned URL for the file, and `GET /files/{id}` redirects to one, both from `server::presigned`.

---

## Discovery, Provenance & Collections

Discovery in indice is search-first and faceted, over a two-level collection model, with
provenance surfaced rather than buried. This section explains that design and the reasoning
behind it; the *Planned* subsection at the end lists what is deliberately not built yet.

### Why (grounded in the literature)

- **Needs are mostly navigational and temporal.** Costa & Silva's query-log study of the
  Portuguese Web Archive found web-archive needs are ~53-81% *navigational* (see a page/site
  as it was, or how it changed over time), 14-38% *informational* (find information on a
  topic from the past), 5-16% *transactional*. So **time is a first-class axis**, and both
  known-item lookup (URL + date + versions) and topical full-text search matter.
- **Faceted "slice and dice" scales navigation better than clever ranking.** SHINE (UK Web
  Archive) and SolrWayback (Royal Danish Library), both built on the UK Web Archive's
  warc-indexer, offer facets for content-type, domain, crawl year, links, and public suffix.
  Facets are the established answer to a growing, unwieldy list. indice follows this
  lineage directly — SolrWayback pairs the same faceted full-text search with in-browser
  replay — but swaps their Solr backend for a single embedded Tantivy index, so the same
  faceted search fits a private laptop archive as readily as an institutional one.
- **Provenance is essential and usually buried.** Maemura, Worby, Milligan & Becker, *If
  These Crawls Could Talk* (JASIST 2018): to trust and interpret an archive you must be able
  to evaluate its provenance, scope, and absences (curatorial intent, seeds/scope, crawler
  software/parameters, operator, dates).

### Two-level collection model

indice uses a **two-level model** (see *Collection Management* above for the on-disk form):

- **Collection** - a curated grouping with *curatorial* provenance (the finding aid: scope,
  creator, dates, rights, subjects). The primary unit users browse and facet by; its
  descriptive metadata is the git-committable `collections/<slug>/README.md`.
- **WACZ members** - each carries *technical* provenance (crawler software, operator,
  user-agent, crawl date range, seeds, page counts, fixity). Stored in `waczs.json`, each
  pointing at its collection.

**Every crawl belongs to a collection — no singletons.** Import supplies the collection
automatically (the Browsertrix collection name, else the org name); hand-`index` **requires
`--collection <NAME>`**. That requirement is deliberate friction, not an oversight: indice's
Maemura-grounded thesis (below) is that curatorial context is worth the small cost of pausing to
ask "what is this a part of, and why keep it?" — so the tool asks at ingest, the same way the
empty-state nudge asks on the collection page (index a glob into one collection to decide once).
Membership lives in the manifest (`waczs.json`), not the filesystem, because remote/streamed
crawls have no local file; `archive/<slug>/` is a browsable *placement* convention for the WACZs
indice downloads, not the source of truth. **Nesting** (collections of collections, à la
EAD/DACS fonds→series) is intentionally deferred: indice ships flat, single-level collections,
with the slug/on-disk form kept so an optional `parent` can be added later without a migration.

This model serves both audiences: an **individual** self-hosting WACZs made with wget
or browsertrix-crawler gets context with no hosted-service dependency; an **institution**
(e.g. TBs of WARC behind pywb) can reorganize crawls into navigable, provenance-bearing
collections. It is also the structural fix for the "long list" problem.

**Vocabulary (UI vs. data model).** WACZ is a *packaging format* - a technical container -
which most users don't think in terms of; they think in **crawls**. So the web UI presents
each WACZ member as a "crawl" (the `/crawl/{id}` detail page, the "Crawls" count on
collections). "WACZ" is kept only where the file/format is genuinely what's meant - the
`index`/`reindex` CLI, `/files/{id}` byte-range serving, replay source, and fixity. The
data model (`Wacz`, `waczs.json`, `wacz_by_id`) stays WACZ-named, since there it *is* the
file; the rename is a presentation-layer relabel.

### Provenance

indice distinguishes **curatorial** provenance (who/why/scope, at the collection level) from
**technical/derived** provenance (how it was captured, at the crawl level), and presents both
**prominently** rather than tucking them away.

**Curatorial** provenance is the finding aid (*Collection Management* above), framed against
**DACS** and its EAD encoding rather than flat Dublin Core — because DACS supplies the *shape*
archivists expect: multilevel description with inheritance (describe the collection richly once;
a crawl adds only a differentiating note), and an emphasis on Creator, Scope & Content, and
access conditions. The collection page reads like a finding aid: an "About this collection"
front-matter (rendered narrative + a curatorial `Creator`/`Dates`/`Rights`/`Subjects` table)
above the facets, set apart from the derived aggregates. When those fields are empty the page
shows a muted nudge naming the DACS single-level *minimum* curatorial elements — Creator, Scope
& Content, Access — so the prompt carries archival authority.

**Ingest pre-seeds the finding aid.** So a collection isn't blank on arrival, both ingest paths
populate `CollectionFields` and apply them *fill-gaps* (`Manifest::seed_fields` — set only
still-empty fields, so a curator's edit or an earlier seed is never overwritten; distinct from
the CLI's authoritative `apply_fields`). Sources: the **WACZ `datapackage.json`** on `index`
(`description`→narrative, `keywords`→subjects, `created`→dates, Frictionless
`contributors`/`organization`→creator, `licenses`→rights) and the **Browsertrix API** on `import`
(collection `description`→narrative, `caption`→abstract, `tags`→subjects, `dateEarliest`/
`dateLatest`→dates, org name+site→creator; `access` is deliberately *not* mapped to rights, since
replay visibility ≠ a reuse license). The model is the union target for Browsertrix and Archive-It,
so both map cleanly.

**Technical/derived** provenance is extracted from the WACZ/WARC and shown in the crawl page's
provenance panel plus a compact line on collection member listings. Sources used:

- **`datapackage.json`** (WACZ 1.1.1): `title`, `description`, `created`, `modified`, `software`,
  and the Frictionless extension fields `keywords` / `licenses`.
- **WARC `warcinfo` record** (`application/warc-fields`, one per WARC, read by `warc.rs`):
  `software`, `operator`, `http-header-user-agent`, `robots`, `isPartOf`, `hostname`,
  `conformsTo`.
- **Timestamps**: capture date range (earliest/latest) and page counts.
- **Capture quality** (a derived DACS *Appraisal* signal): the HTTP status histogram tallied
  from the CDX (see *Collection Metadata*), surfacing failed/blocked captures. Plus the
  Browsertrix QA `reviewStatus` (1–5, Excellent→Bad) carried onto imported crawls — the machine
  and human sides of "documenting absences".

Fixity is verifiable with `indice verify` (re-hashing each WACZ against the stored
SHA-256). Signature-based authenticity (`datapackage-digest.json`, the WACZ auth spec) is
*Planned* (below).

### Faceted, temporal discovery

The results page is search-first and faceted, implemented in `search_faceted` +
`views.rs`:

- **Facet sidebar** with live counts for collection, year, site (registrable domain),
  content type, and language. Each value is a link that toggles a `field:value` filter on
  the query; applied filters show as removable chips. Counts come from Tantivy *terms
  aggregations* over the fast fields, computed in the **same query pass** as the results, so
  they always reflect the current query. Beyond the faceted fields, results can also be
  filtered by `author:`, `domain:` (exact host), `status:` (HTTP status), and `modified:`
  (Last-Modified year).
- **Month timeline** - a chronological histogram (a terms aggregation on `month`) above the
  results; each bar toggles a `month:` filter.
- **Repeat-capture grouping** - multiple captures of the same URL collapse into one result
  showing "captured N times". Tantivy has no native field collapsing, so grouping is done
  over the top `CANDIDATE_CAP` scored captures per query (`SearchResponse.capped` flags when
  more matched).
- **Pagination** over the grouped results (`?page=N`).
- **Search-first homepage** - a prominent search box, "browse by year"/"top sites" entry
  points (from an archive-wide facet overview), then the collection cards.

A key distinction: **facet and timeline counts count captures and are exact over the whole
match set; the result total counts distinct URLs and is bounded by `CANDIDATE_CAP`.** They
measure different things, so a facet count is generally larger than the number of grouped
results it yields.

### Annotations as provenance

indice already treats provenance as part of the record and renders collections as finding
aids; **page-level annotations** extend that from the collection down to the individual
capture. The design is grounded in Light & Hyry's *Colophons and Annotations* (2002): the
finding aid conventionally presents one seemingly-objective view and hides the archivist's
mediating hand, so they propose making that hand visible — a **colophon** (the processor's
own account of appraisal / arrangement / description decisions) and **annotations** (many
voices adding perspectives, corrections, and re-readings over time, so the finding aid
becomes an accumulating, living record — in their words, "the center for the accumulation
of knowledge about a collection").

indice carries that *annotations* idea into web archives: any signed-in member attaches a
freeform Markdown note to a **specific capture** (page URL + timestamp) — whole-page, or a
highlighted passage anchored with a W3C **TextQuoteSelector**. Notes are **public,
attributed, and discoverable**, so a later reader meets others' context serendipitously —
the second user story: not only depositing traces to re-find a document, but harvesting
others' through search and browse. Each note is a small colophon (who, when, what
observation), and the committed JSONL's git history is its audit trail.

**Model.** Display is public (same pattern as finding aids and crawl notes: public read,
gated write); authoring is authenticated (any curator), and edit/delete is own-only, with
admins able to moderate anyone's note. A note records a normalized **subject id** (compared,
never shown) separately from a **display name** (shown, never compared) — annotations are
world-readable and the JSONL is committed, so publishing a raw login identity would put
contributors' addresses into git history. Author matching canonicalizes the *stored* key, so
notes written before identities were normalized stay editable by their authors without a
migration.
Stored as W3C Web Annotation JSON-LD, one per line, at `collections/<slug>/annotations.jsonl`,
keyed by URL + timestamp so annotations survive reindexing. Surfaced beside the replay (with
the passage highlighted), on crawl/collection pages, in search (a distinct annotation result
type), and in a per-collection annotations index.

Each note has a URL of its own, `/collection/{id}/annotations/{key}`, where `key` is the hex
of its stored `urn:indice:annotation:` id; stored ids stay URNs, and the URL is built from the
site's origin (`--site-url`, or `http://localhost:{port}` on a workstation, the address its
browser opens) when the note is served. A note whose id indice did not mint has no URL, rather
than one that cannot find it. By content negotiation it is a page for a browser, or, for an
`Accept` that ranks JSON-LD or JSON above HTML by q-value, the note as a Web Annotation, served
as the Protocol's `application/ld+json; profile="http://www.w3.org/ns/anno.jsonld"` with
`Vary: Accept` and, on a server, `Access-Control-Allow-Origin: *`. Reading the store happens in
`spawn_blocking`, since crawlers may fetch every note. The
JSON-LD is built field by field (`server::collection::annotation_json_ld`) rather than
serialized from the stored record, whose `creator.id` may be a login address: its `id` is
the note's URL, its `creator` only the display name, and its target's capture a `TimeState`
(`sourceDate` from the timestamp, `cached` the collection-replay URL). The page embeds the
same JSON-LD in a `<script type="application/ld+json">`, with `<` escaped so no note can
close it, and links (`rel="alternate"`, in the page and a `Link` header) to
`/collection/{id}/annotations/{key}.jsonld`, which serves the JSON-LD without negotiation.
Its `id` stays the URL without the suffix: that is one way to fetch the note, not another
name for it. Each note links to its page ("Link to this note") on the Annotations page and in the viewer's panel,
and the page is listable by crawlers like the Annotations page, though a replay `noindex`
pattern would catch its shape (`CrawlPolicy::listed`).
`manage.rs::a_note_has_a_url_of_its_own`

The panel beside the replay
(`annotations.js`, in the viewer) makes every API call; an agent in the replay frame
(`agent.js`) reaches into ReplayWeb.page's nested frames to report the curator's selection
and draw highlights with the CSS Custom Highlight API, and talks to the panel only by
`postMessage` (see *Replay Viewer*). That traversal is coupled to RWP internals, so it must
be re-tested on RWP upgrades.

**Search.** Each note is its own Tantivy document (`doc_type = "annotation"`, keyed by the
annotation id in an `annotation_id` field) whose body is the note text — so notes are
found by full-text search and rendered as a distinct "Note by …" result linking to the
annotated page. Create/edit/delete upsert or drop that one document by id and reload the
searcher, so search tracks notes live; `reindex` re-adds every collection's notes from its
JSONL.

The governance questions Light & Hyry raise — who may comment, abuse, verification — are
answered for v1 by authenticated authorship, edit-own-only, and flat (unthreaded) notes.
Cryptographic signing of annotations (cf. the COLLATE project they cite, and indice's own
fixity/authenticity work) is a natural later step; a self-conscious per-collection
**colophon** — the other half of their proposal — is a complementary future extension that
indice's finding aid plus crawl provenance already lean toward.

### Planned / not yet built

- **Authenticity**: verify `datapackage-digest.json` signatures (WACZ auth spec), surfaced
  alongside fixity.
- **Search enrichment**: outbound-link fields, held back over index size, and a `crawler` facet.

### References

- Costa & Silva, *Understanding the Information Needs of Web Archive Users*, IWAW 2010.
- Maemura, Worby, Milligan & Becker, *If These Crawls Could Talk: Studying and Documenting
  Web Archives Provenance*, JASIST 2018.
- Light & Hyry, *Colophons and Annotations: New Directions for the Finding Aid*,
  The American Archivist 65:2 (Fall/Winter 2002): 216–230.
- SHINE (`github.com/ukwa/shine`) and SolrWayback (`github.com/netarchivesuite/solrwayback`),
  both on the UK Web Archive's warc-indexer / webarchive-discovery
  (`github.com/ukwa/webarchive-discovery`).
- WACZ 1.1.1 and the WACZ auth spec; the WARC 1.0 format specification.

---

## Replay Viewer

Replay is two pages, one inside the other, on two origins.

The viewer (`static/replay/viewer.html`, `assets::replay_page`) is the page every replay link
opens. Its address says what is being read and nothing else: `/crawl/{id}/{ts}/{url}` for a
page of one crawl, `/collection/{id}/{ts}/{url}` for a page of a whole collection, in the
manner of Wayback-style archives. `ts` is as many digits of the capture time as are known (or
left out), and the archived URL follows, scheme and query included, as a browser would request
it: `url_in_path` serializes it by the URL standard, which encodes what a link can't hold and
resolves `.` and `..` segments, and drops the fragment. Resolving dot segments is a security
rule, not tidiness: a browser resolves them in a link before requesting it (`%2e%2e` too), so
one left in the tail would climb out of the replay path to any address on the site
(`an_archived_url_cannot_climb_out_of_its_replay_address`). For the same reason the viewer
moves its address only within its own crawl or collection. The server reads the archived URL
from the raw path and query (axum's extractors would decode its escapes and drop its query),
looks up the crawl or collection, and fills the page with what the viewer needs as JSON in a
`<script type="application/json">`: the `source` ReplayWeb.page loads (the crawl's
`/files/{id}`, or a `replay.json` for a collection or a crawl in several files), the page and time, and the names for the
banner. A link therefore can't name a source of its own. The viewer renders the banner and the
annotations panel, embeds the replay frame, covers the frame while a page loads, and keeps its address following the page in view
(`history.replaceState`), so the address bar always opens what the reader sees. The loading cover is opaque and is the only loading indicator the reader sees: it hides ReplayWeb.page's own and a page half drawn without its stylesheets. The frame's agent reports `loading` when ReplayWeb.page starts a page, and `loaded` once a new document is complete (stylesheets included), or at once when ReplayWeb.page reports the page isn't in the archive (`a_page_not_in_the_crawl_is_not_covered`); the cover comes back for every page, not only the first (`browser_renders_archived_page`). The agent watches for the new document itself rather than waiting for ReplayWeb.page to say the page has finished, which it never does for a page reached by a link that isn't HTML (`following_a_link_to_a_text_capture_uncovers_it`). After 8 seconds the cover says the page is slow and offers to show it, since a navigation can start and never finish, as a link to a download does (`the_reader_can_show_a_page_that_is_slow_to_load`). Archived script can send the agent's messages too, and covering a page gives it nothing it lacks, since it already draws everything in the frame; but a page that never reports `loaded` must not stay hidden, so the cover gives up 90 seconds after it went up and stays down for the rest of the visit, and its timers start only when it goes up, so a page repeating `loading` can't reset them (`a_page_that_keeps_saying_loading_is_uncovered_after_the_time_limit`). A link to a
note names it in the fragment (`#note={id}`), since the query belongs to the archived URL. The
viewer does not load ReplayWeb.page. The request log records a replay path only as far as the
crawl or collection (`loggable_path`), as it records a search's path and not its query.

`GET /replay-frame` (`static/replay/frame.html`) mounts the `<replay-web-page>` component with
the given `source`, `url` and `ts`, and loads `agent.js` beside it. Archived pages run their
own JavaScript in this frame, so the frame makes no API calls of its own.

The frame is served by a second listener, the **replay listener**, and so from an origin of
its own (`server::ReplayOrigin`). Archived script in it can reach neither the viewer's page
nor indice's API as the reader: its requests to the app carry the replay origin and are
refused, and the replay listener has no write route to send them to. On a server the
operator gives replay a hostname (`--replay-url`) and the proxy points it at the replay
listener (`--replay-bind`); a server will not start without one. On a workstation the
replay listener binds the next loopback port and needs no configuration.

The app listener serves the viewer and nothing that boots ReplayWeb.page: no frame, no
service worker, no `ui.js`, no shell. If it did, a stranger's page could frame it with a
`source` of their choosing and run archived script on indice's origin again, whatever the
viewer does. The viewer learns the replay origin from the server, in a `<meta>` filled in
when it is served, and checks every message against it. The frame is told its parent's
origin in its query string, which is safe because nothing the frame receives grants
anything. ReplayWeb.page's `requireSubdomainIframe` makes the frame refuse to replay unless
another origin frames it, and the replay origin's `frame-ancestors` names which: the
site, and itself, because `/replay-frame` frames ReplayWeb.page's shell at `/replay/` and
the directive checks every ancestor (without `'self'` the first visit's race refuses the
shell).

Two placement rules keep replay working, and the multi-WACZ browser test
(`browser_collection.rs`) fails without either:

- The frame lives at `/replay-frame`, *outside* the service worker's `/replay/` scope. A
  page inside that scope is itself controlled by the worker, and on the next load the
  worker misses or fails ReplayWeb.page's inner frame. wacz-exhibitor hosts its embed
  outside the worker scope for the same reason.
- `GET /replay/` serves ReplayWeb.page's app shell (`static/replay/index.html`).
  `<replay-web-page>` frames `/replay/?source=…`, and on a first visit that request can
  reach the server before the worker controls the page. The shell boots ReplayWeb.page,
  which waits for the worker; anything else stays in the frame.

The two pages talk only by `postMessage`, each checking the other's origin and window. From
the frame: `ready`, `url {url, ts}` (from ReplayWeb.page's `rwp-url-change` event, which
drives the banner), and `selection {selector}`. From the viewer: `highlight {notes}`,
`focus {id}`, and `clear-selection`. A `note=<id>` parameter on the viewer URL, which the
annotations index and note search results add, makes the viewer send `focus` for that note
once the frame is `ready` and the note is on the page; the agent keeps the focused note
across redraws. A note on the whole page has no passage, so the link only marks it in the
panel, which needs no frame (`browser.rs::a_note_is_made_and_highlighted_through_the_viewer`). Everything the frame sends is untrusted, since archived
script shares its origin and can forge any of it. A message can move the banner or pre-fill
the note composer; saving a note takes a click in the viewer, whose composer names the page
URL and the quoted passage.

In WACZ-direct mode the component reads the WACZ from `/files/{id}` via byte-range requests, loads the internal CDX into browser IndexedDB, and serves all resources from WARC bytes without making per-resource calls to indice. All URL rewriting, wombat.js injection, fuzzy matching, and redirect handling are performed client-side by wabac.js.

### Collection (multi-WACZ) replay

A whole collection can be replayed at once (the "Replay collection" affordance on the homepage card and the collection page), not just a single crawl. The viewer points wabac.js at `GET /collection/{id}/replay/{version}.json` — a wabac multi-WACZ manifest (`{ resources: [{ name, path, hash, crawlId }], metadata }`) listing every member crawl, each `path` reusing the same `/files/{id}` byte-serving as single-WACZ replay (so File/Browsertrix members work identically, remote-URL members point at their URL). A generic whole-collection entry opens on a default landing page (the first member's first seed page); a specific-context entry (a crawl's Replay button, a search result) carries its own `url`/`ts` instead.

The manifest also names `pagesQueryUrl`: `GET /collection/{id}/pages`, answered from the Tantivy index (`SearchIndex::pages`). It sits at the manifest's top level, not under `metadata`, because that is where wabac's `loadFromJSON` reads it. With it, wabac asks indice which member holds a page before opening anything, and opens only that member. Without it, wabac opens and indexes every member WACZ before it can show any page, which for a collection of streamed crawls is hundreds of remote reads: replaying one page of a 9-crawl collection opened all 9 WACZs in 152 reads without it, and 3 in 88 with it (the others hold the page's own stylesheets and scripts). `collection_replay_opens_only_the_member_holding_the_page` in `tests/browser_collection.rs` pins it from the server's request log. The response is wabac's shape (`{ total, items: [{ url, ts, title, filename }] }`), where `filename` is the member WACZ id (`== resources[].name`) and `ts` is ISO 8601 (the index stores a 14-digit timestamp). wabac tries the members in the order given, so an HTTP 2xx capture is boosted in the query itself and comes first across the whole result set, ahead of an archived 404 of the same URL; wabac's lookup carries no timestamp to choose by. The exact-URL mode is a direct term query on the raw `url` field, with no URL collapsing, so totals are exact; a page list stops at `MAX_PAGES_OFFSET`.

**The manifest's address names the collection's members.** ReplayWeb.page stores a collection under its name in IndexedDB the first time it reads the manifest, and on later visits replays from the stored file list, reading the manifest again only when a stored path stops working. A member added since would be named by `pagesQueryUrl` but missing from that list, and its pages reported not found until the reader cleared the site's data. So the version in the address is the first 16 hex digits of a SHA-256 of the members, each by its id, its file's hash and, for a member that shares its crawl with other members, that crawl (below), in id order, and of whether the collection searches every file (below) (`collection_replay_version`), and the replay frame stores each version under a name of its own, `coll_{id}_{version}` (`guard.js`), since ReplayWeb.page goes by the name, not the address. The file's hash is in it because wabac never rereads a file it already holds under a name, so a file replaced under the same id needs a new version too, and the crawl because wabac keeps a file's `crawlId` from the manifest it first read. A member alone in its crawl adds nothing for it, so a collection without shared crawls keeps its version. Adding, removing or replacing a member gives a new address and a fresh read; the same members reuse what the reader has stored. The server answers only at the current version's address and 404s any other, so a browser never stores one member list under another's name; a viewer opened before a change fails to load once, and a reload gives it the new address. A reader's store keeps every older version's records until the browser clears them. `a_collections_replay_source_changes_when_a_member_is_added` and `only_the_current_manifest_is_served` in `tests/collection_replay.rs`, `a_member_added_later_replays_in_the_same_browser` in `tests/browser_collection.rs` and `each_source_is_stored_under_a_name_from_its_path` in `tests/browser.rs` pin it.

**Resolution is scoped to the collection.** A link from one member crawl to a page archived in *another member of the same collection* resolves and lands on that crawl's capture. This is *within-collection* only: there is no archive-wide or cross-collection resolution, and no explicit "open in another crawl" prompt — within-collection resolution is accepted as-is. Page **sub-resources** (images/CSS/JS) are looked up by the page that asked for them: wabac sends `pagesQueryUrl` the referring page's URL, not the resource's, and searches the members that hold that page, taking the capture nearest the page's timestamp. That keeps a page together in time (the ODU/WS-DL temporal-violation concern) as far as the page's own crawls hold its resources. A resource none of them has is looked for next in the seed files of the page's crawl, if the lookup has named them (below), and otherwise in the collection's first three members (wabac's `maxFallbackLookups`), which can be another crawl, so it can come from a different time.

**A collection can search every file instead.** For a page whose crawl is one file, the three members wabac falls back to are the first by id, in effect any three, so in a collection of many files a page's stylesheet is often in none of them, as when one site's captures are split across crawls by host. A collection whose finding aid sets `replay_search_all` (the Edit form's "Search every file when replaying") is served without `pagesQueryUrl`. wabac then opens every member before showing a page and looks for a missing resource in all of them, as LIL's own EPA archive viewer does. Everything is found, and the first page costs every member's index: about 20 s for the 14 WACZs of LIL's EPA archive on source.coop, against about the same to show the page unstyled with the lookup. It's a setting, not a rule from the number of files, because that cost grows with the files and the operator can see which collections replay badly. It's off by default and written to the finding aid only when on. `a_collection_that_searches_every_file_has_no_pages_lookup` in `tests/collection_replay.rs` and `a_collection_that_searches_every_file_finds_a_stylesheet_in_any_of_them` in `tests/browser_collection.rs` pin it.


### Crawl replay across a crawl's files

Browsertrix writes a long crawl into several WACZs, starting a new one as each grows, and fetches each URL once per crawl. What every page shares (stylesheets, scripts, fonts) is fetched on the crawl's first pages and lands in its first file, so a page in a later file usually has its sub-resources in another. Replaying that page from its own `/files/{id}` alone leaves it unstyled.

So a crawl's replay loads every file the crawl was written into. `Manifest::crawl_files` finds them: the WACZs in the same collection with the same `BrowsertrixRef` host and item id, which both Browsertrix import paths record and all of one crawl's files share. Files in another collection are a separate import and are left out. A crawl from anywhere else (an upload, a URL, an Archive-It import, which builds one WACZ per crawl) is its one file. For a crawl of several files the viewer's `source` is `GET /crawl/{id}/replay.json`, the same manifest shape as a collection's with `crawl_files` as its resources, and `pagesQueryUrl` set to `GET /crawl/{id}/pages`, the collection lookup scoped to those files (`PagesScope::Crawls`). A crawl of one file keeps `/files/{id}`.

Being given the files is not enough for wabac to look in the right one. For a resource that isn't in the page's own file, it falls back to the first three files by name in sorted order, which is the order it reads them back from IndexedDB whatever order the manifest lists them in, and it puts a name that looks like an integer before all the others (a WACZ id is eight hex digits, sometimes all digits). On the demo, the three ids that sorted first in a 28-file crawl held none of its stylesheets. So a crawl's manifest names each file by its place in `crawl_files`, zero-padded, then its id (`00-6bdd2cb1`, `01-…`; `crawl_file_names`), and its pages endpoint answers with the same names. The files then sort in the crawl's own order, earliest first, and the first three are the crawl's first files, where it fetched the stylesheets and scripts every page shares. A collection's manifest names files by their ids, so its first three files are in effect any three, usually of other crawls. Instead, a collection tells wabac which files a page's crawl shares its resources in. For a resource that isn't in the page's own file, wabac tries the seed files of the page's crawl before the first three: the files of the items it has seen marked `isSeed`, with a `crawl_id` equal to the page's file's `crawlId` in the manifest. It learns them only from such items, in a manifest's `initialPages` or a lookup answer, and keeps them in memory. So in a collection's manifest the files of a crawl written into several share the crawl's `crawlId`, the id of its earliest file (`Manifest::shared_crawls`), and a file that is a crawl on its own keeps its id. And the collection's answer to a URL lookup names, after the pages it found, a page in each of the first three files of each such crawl those pages are in, the files a crawl's own replay tries, marked `isSeed` with the crawl's id (`seed_pages`). wabac records every item in an answer, but takes as the files holding the page only the leading items whose URL starts with the one looked up, so a seed page is never one of those and comes after them; `total` counts only the pages found. A page-list search is answered as before. Measured on CDC, a cold visit to a page in the last file of a 42-file crawl replayed unstyled with the lookup alone and styled with a seed page of its crawl in each answer; Browsertrix's own `initialPages`, which list a collection's first pages rather than each crawl's seed, made no difference there. `a_collection_names_a_crawls_files_by_the_crawl` and `a_collection_lookup_names_the_first_files_of_the_pages_crawl` in `tests/collection_replay.rs` and `a_collection_replays_a_crawls_page_with_a_stylesheet_from_its_first_file` in `tests/browser_collection.rs` pin it.

A streamed Browsertrix file has no lasting URL, only presigned S3 URLs that Browsertrix gives out for 48 hours. A replay manifest lists one as the file's `path`, so wabac reads S3 directly; through `/files/{id}` every range read would first take a redirect, and a page takes hundreds of them. A streamed crawl of one file therefore also replays from its `replay.json`. `server::presigned` caches the URLs by source, from one `SourceResolver::resolve_all` that returns those of the whole Browsertrix collection or item. A crawl's manifest covers one item or collection, so it makes one lookup at most. A collection's may span hundreds of items, a lookup each, so it makes none: it lists the URLs already cached and `/files/{id}` for the rest, which resolves a file, and caches its item, when wabac opens it. The resolve is a blocking HTTP call, so it runs on a blocking thread, which also caches what it returns, so a request that gives up doesn't lose it. A URL stops being handed out 12 hours before its `expireAt`, or a quarter of its remaining time before if that is less (`MARGIN`), measured by the wall clock, since the expiry is a wall-clock time and a monotonic clock stops while the machine sleeps. A file whose URL can't be had falls back to `/files/{id}`. The manifest is sent `Cache-Control: no-store`. wabac stores a file's path, and the records it has read, in IndexedDB, and replays later visits from what it stored; when a read from a stored path fails on a file it has opened, it fetches the manifest again and takes the fresh paths from it, which `a_streamed_crawl_replays_from_a_fresh_url_on_a_later_visit` in `tests/browser_collection.rs` pins. It does not recover from a URL that stops working during a visit, before it has opened the file: it gives up on the file then, rather than fetch the manifest again. So `MARGIN` is how long a reader can keep a replay open.

ReplayWeb.page caches a source under the collection name the frame gives it (`guard.js`). A crawl's manifest is cached as `crawl_{id}`, apart from the `{id}` its single file is cached under, so a reader who replayed the file alone before does not keep that cache for the whole crawl. Collection slugs and crawl ids hold no `_`, so the name can't be another source's. `a_crawls_page_replays_with_a_stylesheet_from_another_of_its_files` in `tests/browser_collection.rs` pins both: a page whose stylesheet is in the crawl's first file, whose id sorts after the other four, is styled, in a browser that has replayed it unstyled as one file first.

---

## WACZ CDX Reader (`wacz.rs`)

`indice search-url` reads WACZ CDX files on-the-fly without a separate CDX store. The implementation:

1. Opens the WACZ as a ZIP
2. Reads and decompresses `indexes/index.cdx.gz`
3. Parses each CDXJ line (space-separated SURT + timestamp + JSON fields)
4. Matches lines by URL equality or SURT prefix

This is intentionally lazy - no persistent CDX index is maintained by indice. The WACZ's built-in CDX is authoritative; indice simply reads it when asked.

---

## Indexing Pipeline

```
Input WACZ
  └── Open as ZIP
       ├── Read datapackage.json ──► WaczMetadata (title, description, crawl date, seed pages)
       │    └── Index as collection document in Tantivy
       │    └── Write to waczs.json
       ├── Read the CDX ──► the records that can become a page, grouped by page
       ├── Stream pages/pages.jsonl + extraPages.jsonl once ──► which pages have
       │    rendered text there (URLs, first title, first timestamp; no text)
       ├── For each page, in parallel: fetch its records and merge them
       │    ├── HTML response        ──► title (<title>) + scraped body text
       │    ├── urn:text: resource   ──► fully rendered (post-JS) page text
       │    └── application/pdf resp ──► extracted PDF text (title from filename)
       │    └── No page-list text: write the page document now
       │        Page-list text: keep only its metadata, for the next pass
       └── Stream the page lists again ──► each page's last line, merged with
            its waiting metadata, written (body prefers page-list text, then
            urn:text, then PDF text, then scraped HTML; title from HTML)
                 └── Derive domain/year/month/type/lang, then write the page
                     document to Tantivy (see the schema table above)
```

Indexing goes **a page at a time** (`index_pages`). A page's search document draws
on up to three sources that arrive apart: its HTML response record, a `urn:text:`
record of Browsertrix's rendered text (often in a different WARC from the HTML), and
a line of `pages/pages.jsonl` or `pages/extraPages.jsonl` carrying rendered text and
a title. Many crawls, including this era of SUCHO WACZs, store the fully rendered,
post-JS text only in the page lists, so without them JS-rendered content would be
visible in replay but unsearchable. Tantivy writes a document once, so a page's
sources have to meet before it is written. They meet like this, without holding the
crawl:

- The CDX's page records (HTML and PDF responses, `urn:text:` records) are grouped
  by page, with each `urn:text:` record joining its page, and each page's records are
  fetched and merged together by one worker. Within a page, CDX order is capture
  order, so a later capture's fields win.
- The page lists are streamed once beforehand to learn which pages have text there.
  Such a page's body would lose to that text anyway, so after the merge it keeps only
  its metadata, and a second stream of the page lists merges each page's last line
  (the one that wins) with it and writes the document. Every other page is written
  as soon as its records are merged.

So memory holds the CDX, the listed URLs, the waiting pages' metadata, and a page
per worker. It does not hold the crawl's text, which for a large crawl is gigabytes
and for a hostile one is whatever it asks for. Measured on Linux with 4 workers, a
20,000-page, 120 MB crawl indexes in 371 MB; a 12 MB WACZ whose 40 records inflate to
4 GB of HTML indexes in 733 MB. A page's metadata fields are capped (64 KiB of
headings, 8 KiB of description, 2 KiB of title) since it may wait in memory, and no
more than `index.max_extract_mb` (default 50 MiB) of any page is read for text.
HTML is read in one pass without building its tree (`search::read_html`, a
`TreeSink` that keeps a few flags per open element), so it costs about the
size of the text it finds: 100 MiB of paragraphs peaked at 100 MiB over the
page, and 100 MiB of markup at 7 MiB. The parser looks through the open
elements on many tags, so reading stops at 512 of them (`search::MAX_OPEN`,
Chrome's nesting limit; the most any of 41,148 real pages held was 196). With
no limit, 50 MiB of stray `</p>` 4,000 deep took 100 s, and 50 MiB of nested
`<q>` 2 GB; under it the worst found is 8 s. A PDF's cost barely follows its size (a
3.3 MB PDF peaked at 750 MB to extract, a 33 MB one at 107 MB). HTML and rendered
text past the cap are not indexed; a PDF can't be read in part, so a larger one is
indexed by its file name alone, and one the CDX already shows is larger is not
fetched. Below the cap the body is indexed in full.

A size cap cannot bound a PDF, though: an 8.3 MB CDC report peaked at 2.2 GB
because one page draws a chart in 3.4 million path operators and `pdf-extract`
decodes them all at once, and a 3.8 MB one at 1.3 GB on a structure tree `lopdf`
parses eagerly. So PDFs are read in a child process (`pdf::PdfExtractor`, which
the binary installs process-wide with `pdf::set_extractor`; `indice-bin`'s
`pdf_child` is the implementation). The binary re-runs itself as the hidden
`indice extract-pdf`, the PDF on stdin and at most `max_extract_mb` of text on
stdout, before any async runtime starts, so the child is one thread and its
memory is the extraction's. On Linux it re-runs `/proc/self/exe`, the image
actually running, so an upgrade that replaces the file under a running server
does not change what its children run. The child sets `RLIMIT_AS` on itself to
`index.pdf_memory_mb` (default 1024), passed as `--memory`: past it an
allocation fails and Rust aborts. It also sets `RLIMIT_CORE` to 0, on any Unix, so an abort
leaves no core file the size of its memory behind
(`pdf_child::tests::the_child_dumps_no_core`). It sets it itself rather than the parent
setting it between fork and exec, because `pre_exec` makes std fork the whole
server for each PDF where otherwise it uses `posix_spawn`. Everywhere a watchdog
kills the child at `index.pdf_timeout_secs` (default 60); the child's exit
status is read before the watchdog's verdict, so text written just as the
timeout fires is kept. macOS rejects `RLIMIT_AS` and `RLIMIT_DATA` with
`EINVAL`, so there only the timeout holds. A child that is stopped, crashes or
cannot start leaves its PDF indexed by name, with a warning naming why
(`pages.rs::a_stopped_pdf_is_kept_with_no_text_and_an_empty_one_is_skipped`),
and so does every PDF when indice cannot find its own executable to re-run:
the binary never extracts a PDF in its own process. One
that finds no text exits 3 and the record is skipped, as any unreadable page is.
Children run one at a time across the whole process, whatever the worker count,
so the most PDF extraction costs at once is one limit; four children at 1 GiB
would not fit a 2.5 GB container. The cost is that a PDF running to its timeout
holds up every other PDF until then, and with `pdf_timeout_secs: 0` for as long
as it runs; and that a PDF-heavy crawl indexes more slowly (266 PDFs: 11 s
against 3 s with PDFs read in parallel in process). The extractor is installed
process-wide rather than per `Ingest` because ingests are built in a dozen
places, and a setter missed at one would fall back to unlimited extraction
unnoticed. The library's default, with nothing installed, is in-process, which
is what `cargo test` of `indice-lib` uses, since there the current executable is
the test binary. Spawning costs a few milliseconds per PDF (805 runs on a small
PDF took 10.6 s on an M-series Mac, against 5.2 s for `/usr/bin/true`).
On Linux, glibc's allocator keeps memory a large extraction freed, so the Docker
image sets `GLIBC_TUNABLES` to hand it back. A crawl of large PDFs that peaked at
1.3 to 2.1 GB with them, over three runs, was killed at a 2.5 GB container limit
without them.
Measured on Linux with the CDC PDFs: `mm6929-H.pdf` (8 MB) and
`ss6009.pdf` (4 MB), which peak at 2.4 GB and 1.4 GB in a child with no limit,
are both stopped at the default 1 GiB, and the indexing process stays under
80 MB.

Collapsing to one document per URL deduplicates repeat captures *within a WACZ*;
repeat captures of the same URL *across* WACZs stay as separate documents and are
grouped at query time instead (see *Faceted, temporal discovery*).

**What a WACZ can make the indexer read.** No member is inflated past
`index.max_member_mb` (default 1024 MiB; see *Threat Model*): metadata, page lists
and the CDX are read through `wacz::Limited`, and a record whose CDX length or
inflated size is past it is skipped. Records are read in parallel, but a record whose
CDX length is past 2 MiB takes a shared lock before it is fetched, and one that
inflates past 2 MiB takes it before inflating further; either holds it until its
page is written or set aside, so only one large record is in memory, and being
read for text, at a time. The threshold is low because extraction is what costs:
at 16 MiB, four workers could each be extracting a PDF just under it, and PDFs that
size took up to 1.2 GB each. The
page lists are read twice; a remote WACZ's are copied to a local temp file first, so
the second read is not a second download.

### CDX-guided extraction (default) vs. full scan (fallback)

There are two extraction modes. Both end in the same page-at-a-time indexing
(`index_pages`), with the same per-record transform (`record_to_raw`), so they
produce an identical index:

- **CDX-guided** (`index_wacz_streaming`, over a pluggable `RangeFetch` byte
  source) - **the default**: read the WACZ's CDX, then fetch *only* the page
  records (HTML/PDF responses and `urn:text:` rendered text) at
  `data_start + offset` for the length the CDX gives. Media (images/JS/CSS/JSON)
  and pseudo-records (pageinfo, thumbnail) are never read. The page lists'
  rendered text is streamed alongside, as above, so crawls that store rendered
  text only there are fully searchable even though the CDX never points at it.
  The byte source is
  pluggable (`http_range.rs`): a local `FileFetch`, or an `HttpFetch` issuing HTTP
  range requests for a remote WACZ - so a remote WACZ is indexed **without
  downloading it**, fetching only the central directory, the CDX, and the page
  records. The same primitive wabac.js uses for replay.
- **Scan** (`index_wacz`) - **the fallback**: inflate each WARC to a temp file and
  build a CDX for it by streaming its records once (positions and types, no
  payloads), then index from that CDX as above. Used only when a WACZ can't be
  CDX-guided (see below).

**Why CDX-guided is the default everywhere.** Extraction mode is really about
CDX-guided vs. full-scan, not local vs. remote - the reader abstracts over where
the bytes live. And **replay already resolves records through the CDX** (wabac.js
range-reads against it), so a WACZ with a broken CDX wouldn't replay regardless;
indexing from the same index keeps the two consistent, and there's no additional
trust to lose. The remaining reason to scan is purely mechanical: some WACZs
*can't* be CDX-guided.

Requirements and caveats, grounded in the WACZ spec:

- CDX-guided extraction relies on the spec's SHOULD that `archive/` WARCs are
  **Stored** (uncompressed) in the ZIP, so a CDX byte offset maps to an absolute
  position. A WARC gzip member is one record; the CDX `index.cdx.gz` is often a
  multi-member gzip (ZipNum blocks), so it's read with `MultiGzDecoder`.
- **Automatic fallback to scan.** `local_warcs_streamable` / `remote_warcs_streamable`
  probe the central directory: if the WARCs aren't Stored (a WACZ deflates them,
  violating the SHOULD) or there's no readable CDX, indice scans instead. For a
  remote host without range support, the fallback downloads a temp copy and scans
  it, keeping the URL as the source. No user flag selects the mode; it's decided
  per WACZ.
- `--download` instead fetches the remote WACZ into `<home>/archive` and indexes
  it as a local file (durable copy, whole-file SHA-256, offline replay). The
  downloaded copy is itself CDX-guided when its WARCs are Stored.
- **Fixity of streamed sources**: a streamed remote is never read in full, so it
  has no whole-file SHA-256 (empty in the manifest) and its `file_size` comes
  from the HTTP `Content-Length`. `verify` already skips remote sources, so this
  is consistent; per-resource integrity from `datapackage-digest.json` is future
  work (see *Planned*).

The ZIP/CDX **setup** (central directory, CDX, per-WARC data-starts, warcinfo)
runs serially over a buffered `RangeReader`, which uses a rolling read-ahead
buffer for forward reads plus a one-time cache of the last 1 MiB (the EOCD +
central directory). The ZIP central directory is at the end of the file and is
touched once per entry while local headers are read scattered across the file;
without the tail cache those two regions thrash a single buffer, turning the open
of a multi-GB ZIP64 WACZ into hundreds of range requests.

The per-record **fetch** phase is **concurrent**: the CDX gives each record an
independent `(offset, length)`, so a dedicated pool of `--concurrency` workers
(default 4 for remote — gentle on the host; CPU count for local, and clamped to a
per-host ceiling of 64) each does an independent
`RangeFetch::fetch` + gunzip + extract, driven by an atomic progress counter.
This hides per-record round-trip latency - the big win for remote WACZs, which
would otherwise be one serial HTTP round trip each - and parallelizes HTML/PDF
text extraction (CPU) across cores. Remote is latency-bound so more workers than
cores helps; local fetch is cheap and the work is CPU-bound extraction, so the
core count is the sweet spot.

**Resilient + polite remote fetching.** Every HTTP fetch (the range GETs and the
whole-file downloads) retries transient failures - network errors and HTTP
`429`/`502`/`503`/`504` - with capped exponential backoff + jitter, honoring a
server `Retry-After` (`with_retry` in `http_range.rs`). This makes a long ingest
survive blips, and is deliberately *polite*: when a host pushes back we wait
rather than hammer it. That matters because a single WACZ's `--concurrency`
requests all hit one host, so an aggressive setting against a small (non-object-
store) server could otherwise overload it or get the client IP-blocked. As a
proactive backstop the resolved worker count is clamped to a per-host ceiling
(`MAX_CONCURRENCY` = 64), so even a mis-typed `--concurrency 500` can never put an
unbounded number of range requests in flight against a single host. The agent
is built with `http_status_as_error(false)` so `4xx`/`5xx` come back as
inspectable responses (status + `Retry-After`) rather than opaque errors.

### Nested multi-WACZ

A WACZ can nest: a **multi-WACZ** is a ZIP whose payload is other `.wacz` files
rather than top-level `archive/` WARCs. This is what Browsertrix's combined
collection `/download` returns for a collection with more than one crawl — its
`datapackage.json` sets `profile: "multi-wacz-package"` and the inner `.wacz`
files are top-level `Stored` entries (confirmed against a real download). Nesting
is a Webrecorder/Browsertrix **convention, not part of the WACZ spec**, so
`wacz::nested_wacz_entries` detects it *structurally* — `.wacz` entries present
and *no* `archive/` WARCs — rather than depending on the non-standard `profile`
string (which also makes it work for multi-WACZs from other tools). `index_nested`
(in `index::ingest::pages`) then extracts each inner `.wacz` to a temp file and indexes it
through the ordinary per-WACZ path (CDX-guided or scan), **flattening** them into
one manifest entry tagged with the outer crawl's id — its `page_count` /
capture-range / provenance aggregate the inner crawls (approach A). Works for a
local file or a remote URL (the inner WACZs are read out of the outer ZIP, over
range requests when remote). Without this, the flat-WACZ assumption would index a
multi-WACZ as *empty*, silently. **Replay is unaffected** — ReplayWeb.page /
wabac.js already resolves nested WACZs over range reads.

### Multi-WACZ packages (collection.json)

Some archives publish a set of WACZs as a `collection.json` in the shape of a multi-WACZ `datapackage.json`: a `resources` list whose entries each give a `path` to a WACZ, relative to the JSON. `indice index` treats any location whose path ends in `.json` (ignoring case, query and fragment) as such a package, and `multi_wacz::expand` replaces it with the WACZ locations it lists before the per-location loop, so each listed WACZ is indexed exactly as if it had been named on the command line. Each becomes its own crawl, unlike a nested multi-WACZ (above), which is one file and so one crawl: a crawl is one WACZ, and a rerun after an interrupted ingest skips the WACZs already done (`collection_json.rs::indexes_every_wacz_a_collection_json_lists`). Only `resources[].path` is read; `hash` and `bytes` are not checked, since a streamed WACZ can't be hashed without reading all of it. A remote package's paths are resolved with `Url::join` and must come out `http(s)`, so whoever publishes a package can't make `index` read the operator's files (`multi_wacz::tests::a_remote_package_cannot_point_at_local_files`), and `multi_wacz::Base::fetch_policy` decides where each WACZ may be fetched from. The package's address is the operator's choice, so a WACZ on the same origin is fetched as the package was (`collection_json.rs::a_remote_collection_json_may_list_wacz_on_its_own_host`): listing other paths on a host the operator already chose reaches nothing new, and it is what makes a package with relative paths work on a LAN or through an egress proxy. A WACZ on any other host is the publisher's choice and is fetched with `FetchPolicy::PublicOnly`, so a package can't aim `index` at the operator's machine or network (`collection_json.rs::a_remote_collection_json_may_list_other_hosts_only_if_public`). A local package's paths resolve against its directory (`multi_wacz::tests::local_paths_resolve_against_the_package_directory`), and what it lists is fetched unrestricted, as if typed, which is how to index a package that lists WACZs on a private host other than its own. The CLI logs package and WACZ locations through `http_range::without_secrets` (`collection_json.rs::the_log_leaves_out_signatures`). An absolute `http(s)` entry is kept as given rather than normalised by `Url::join`, which could break a signature over it (`multi_wacz::tests::absolute_entries_are_kept_as_given`). The package is read with a 16 MiB cap, and a malformed one fails before anything is indexed (`collection_json.rs::a_collection_json_without_resources_fails_before_indexing`). Only the CLI reads packages.

### Representative-image thumbnails

To make the UI visual, each crawl gets a small representative image on its card
and detail pages, chosen in tiers (first hit wins):

0. a **Browsertrix page screenshot** of the main page, if the crawl captured one.
   Browsertrix (with screenshots enabled - common) stores a rendered image of each
   page as a WARC record keyed by a `urn:` URL: `urn:thumbnail:<page>` (a small,
   ready-made JPEG - preferred) or `urn:view:<page>` (the full-page PNG). It's an
   actual picture of the page, so it beats every heuristic below and works even for
   JS-rendered sites; matched on the exact page URL (tolerating a trailing-slash
   difference).
1. else the crawl's **main-page `og:image`** (the site's own social-preview image;
   `twitter:image` next);
2. else the **largest content image the main page embeds** (`<img>`/`srcset`,
   resolved against the page URL);
3. else the **largest captured image on the crawl's own registrable domain**
   (`site_of`), read straight from the CDX.

Tiers 1-3 matter for crawls *without* screenshots: `og:image` is far from
universal - cultural-heritage crawls (SUCHO) and even some magazines omit it - and
tier 3 specifically handles **JS-rendered sites**, whose *saved* HTML has no
`og:image` and no `<img>` at all (images are injected client-side), yet the crawl
still captured them; it ignores third-party/CDN/ad images on other domains. Tiers
2-3 pick by captured byte size within a window (`MIN_IMAGE_BYTES` 5 KB ..
`MAX_IMAGE_BYTES` 3 MB): the floor skips icons/sprites/tracking pixels, the ceiling
avoids fetching + decoding a full-res original for a 400px thumbnail. (Tier 0's
screenshot is purpose-built, so it skips that window.)

After indexing a CDX-streamable WACZ, `thumbnail::generate` (best-effort) checks
for a screenshot first, then reads the main page's HTML for the `og:image` /
embedded-image tiers, range-fetches the chosen image from the CDX, decodes +
downscales it (the `image` crate; longest edge 400px), and writes
`<home>/index/thumbs/<crawl_id>.jpg`. Any failure - no usable image, an image that
isn't captured or won't decode - just means no thumbnail (the UI shows a
placeholder; a curator can pin one).

A curator can **pin a specific image** with `indice crawl set <id> --image
<file>` (any local PNG/JPEG/WebP/GIF): it's downscaled and written to the
committable `collections/<slug>/crawls/<id>.jpg`. Its *presence* is the pin
marker — a pinned image lives with the finding aid and a later (re)index (which
only writes the auto cache under `index/thumbs/`) never overwrites it. A
**collection-wide** image can be pinned with `collection set --thumbnail <file>`
(`collections/<slug>/thumbnail.jpg`), which the homepage card prefers over a
member crawl's thumbnail.

The server serves crawl thumbnails at `GET /thumb/{id}` (preferring the committed
pinned image over the auto cache) and collection thumbnails at
`GET /collection-thumb/{slug}`. The homepage collection card and the
crawl detail page each show one image; the **collection detail page shows a grid
of its member crawls**, each with its own thumbnail, so the page conveys that a
collection spans multiple crawls of multiple sites. When a crawl has no image the
UI falls back to a **CSS-only placeholder** (a gradient tinted by a hash of the
name - no image bytes). Thumbnails are generated at index time, so populating
them needs a (re)index.

### Configuring an ingest

The ingest entry points take one value, `index::Ingest`, built
`std::process::Command`-style: `Ingest::new(home)` is already a valid ingest and
each setter narrows it (`.name()`, `.download()`, `.force()`,
`.concurrency()`, `.resolver()`, `.progress()`, `.actor()`). `index_path` stays
a free function for the common "just index this file" case.

This is deliberate rather than cosmetic. The pipeline threads `&Ingest` through
every phase, so **a new collaborator is one field and one setter**, reachable by
the phase that needs it without any signature in between changing. A per-run
value is a field on `Ingest`, never a new positional parameter and never a write
made out of band after the ingest: an out-of-band write needs a before/after
manifest snapshot to find what the ingest added, and that snapshot races with
other writers. Values that vary per crawl rather than per run (notably the
display-name override, which a reindex supplies per source) stay arguments.

Crawl custody is the example: `.actor()` sets it, and `record::upsert` records it
in one expression. `archiveit::import_crawls` takes the configured `Ingest`
rather than `home` + `progress` for the same reason, so the actor reaches the
ingest at the bottom of that function.

### Serializing the writers

Two things write documents into the search index: an ingest
(`Ingest::index_location`) and a rebuild (`Ingest::reindex`). Tantivy takes its
own `INDEX_WRITER_LOCK` so only one `IndexWriter` can exist at a time, and that
does cover two concurrent ingests — both open `index/full_text`, so the second
fails immediately.

It does **not** cover a rebuild. A rebuild builds into the sibling
`index/full_text.new`, and Tantivy names its lock file relative to the index
directory it was opened on, so a rebuild and an ingest take two different locks
and neither sees the other. Left to Tantivy's lock alone, the rebuild would
rename `full_text` aside, promote its own and delete the old one, taking a
concurrently indexed crawl's documents with it, with no error on either side.
Since there is no server rebuild endpoint, the case is `indice reindex` against
a running server, which is a supported workflow.
`integration.rs::a_rebuild_and_an_ingest_do_not_destroy_each_other` pins it.

So `index/lock.rs` takes an advisory `flock` on `<index_dir>/.index.lock` for
the duration of either operation. Three properties are deliberate. It is
**cross-process**, because the race is CLI-against-server by construction. It
**queues** rather than failing, announcing the current holder first
(`indice reindex (pid 4242), started 7m ago`, read from the lock file) so a
waiting job does not look hung. And it **never goes stale**, since the OS
releases an `flock` on panic, `exit` and `SIGKILL` — unlike Tantivy's writer
lock, which leaves a file its own docs tell you to remove by hand.

The lock file is never renamed or replaced, which is why the holder line is
written in place: an `flock` belongs to the inode, so replacing the file by
rename would leave one process holding an orphan while the next locks the new
one — two exclusive holders and no symptom until data is lost. That is this
crate's one deliberate exception to the atomic-write rule.

It is acquired **before the manifest is read**, not just before the index is
touched. Otherwise a crawl could land between the read and the acquisition and
be left out of the rebuild's `targets`, so the swap deletes its documents.
Moving the acquisition after the read would let that happen.

Readers take nothing: they open the index read-only, Tantivy's `META_LOCK`
already stops segment files being collected under a reloading reader, and a
shared lock here would queue every page render behind a multi-hour rebuild.

An **import holds it across its whole run**, not merely per crawl. Per crawl
would be enough if the ingest were the only write — `index_location` holds the
lock across both its Tantivy commit and its manifest save, so documents and
manifest entry land together — but an importer writes its provenance
(`archive_it`, `browsertrix`) *after* that call returns. A rebuild reading the
manifest in that gap sees the crawl without its provenance and later writes
that back, and since the importers' incremental "already imported" check is
built from exactly those fields, the next import stops recognizing the crawl
and re-downloads every WARC to rebuild a WACZ that already exists.

**Ordering against the server's own mutex matters more than it looks.** The
server takes this cross-process lock *before* `AppState.write_lock`, never
inside it. Acquiring it inside would park a blocking thread on an external
`flock` while holding the mutex that gates every workroom write — annotations,
deletes, collection edits — so a long CLI rebuild would hang the entire write
surface with no 503 and no message, each waiting request sitting on a
blocking-pool thread. Waiting outside leaves the other writers free. Since
nothing under `index/` can see `AppState`, the order cannot invert.

Where locking is genuinely unavailable — some NFS/SMB mounts, some container
overlay and FUSE setups return `Unsupported` — indice **warns loudly and
proceeds unlocked** rather than refusing to index. A home that worked yesterday
keeps working; the protection is simply absent, and says so.

**Request-path writes do not queue; they give up and say so.** Deleting a crawl
or a collection, and writing an annotation, all write documents and so belong to
this tier — a rebuild could otherwise resurrect a deleted crawl (its snapshot
re-indexes an entry whose file is gone, preserving it and pointing at nothing) or
discard a note's document. But a browser cannot wait out a multi-hour rebuild, so
those handlers wait ten seconds and then return **503 with `Retry-After`**,
naming the holder. Background jobs and the CLI still block, because for them
queueing is the right answer.

Each of those library functions takes the lock itself, so the CLI is covered
too, and the handler takes it first so the wait never happens under
`AppState.write_lock`. `delete_collection` holds one lock across all its members
rather than one per member, which is where the re-entrancy earns its keep: a
rebuild cannot slot in between two members and resurrect the ones already
removed.

### The manifest's critical section

A write that touches just `waczs.json` adds no documents, so a rebuild's output
is not stale with respect to it, and queueing a description edit behind a
multi-hour rebuild would be the wrong trade. The manifest gets its own lock,
`<index_dir>/.manifest.lock`, ordered *inside* the index lock: an ingest needs
both, a finding-aid save needs only the second.

The hazard it closes is not a torn file — atomic rename already prevents that.
It is that **every manifest change is a read-modify-write**: `Manifest::save`
rewrites the file wholesale from an in-memory vec, so a writer that reads,
thinks, and then saves erases whatever anyone else committed in between. Both
halves look like ordinary correct code, which is why this never showed up in a
diff. Locking `save` alone would not help, because by then the stale read has
already happened — so the lock has to span the read, which is what
`index::manifest::manifest_write` is: open, hand to the caller, save, all
inside one hold.

The rule that follows is **nobody may hold the manifest across a long
operation**: holding it from the start of an ingest or rebuild to the end would
open the stale-read window above for the whole operation, and a description
saved meanwhile would be lost. Neither holds it: `index_one` returns what it learned instead of writing it, and the caller
applies that under a brief hold. An ingest applies one crawl at a time. A
rebuild collects and applies all of them in a single hold after the swap, which
keeps its all-or-nothing behaviour: a rebuild that dies partway leaves the
manifest untouched, rather than leaving entries that describe documents sitting
in `full_text.new` that were never swapped in.

Reads take no lock, and the planning reads — which sources a location resolves
to, which are already registered, what a rebuild's targets are — stay outside
it.

### The gap locking cannot close, and the pass that repairs it

Both locks serialize *writers*. Neither makes a write **atomic across both
stores**, and nothing can: there is no transaction spanning Tantivy and
`waczs.json`. An ingest commits its documents and then saves the manifest
entry, so a crash, a power loss or a `SIGKILL` between those two leaves
documents in the index that no manifest entry mentions.

The end state is that of a lost update, reached by hardware instead of by a
race, which is why no amount of locking helps. For a curator it presents as a haunting: the crawl's
pages come back in search results, its crawl page 404s (rendering goes through
the manifest), and it cannot be deleted through the UI either, because
`delete_crawl` plans from the manifest entry that is not there.

The gap is permanent *by construction*, and deliberately so. indice keeps
human-readable files on disk rather than putting the manifest in a database, so
a single transaction over both stores is not on offer. Repair replaces
prevention: `indice reconcile` (`index::reconcile`) compares the two and
reports where they disagree.

Three details carry the design:

- **It counts live documents, not terms.** Tantivy keeps a term in a segment's
  dictionary until that segment merges, so reading the `crawl_id` dictionary
  alone reports every correctly-deleted crawl as an orphan. Candidates come
  from the dictionary and are then counted through the searcher, which applies
  the alive bitsets.
- **It takes the index lock, despite writing nothing.** The lock is what makes
  a finding mean something. An ingest that has committed and not yet saved is
  *momentarily* in precisely the state the pass hunts for, so without the lock
  a healthy archive mid-ingest reports as damaged. Holding it means every
  writer has finished and anything left is durable.
- **An orphan is usually recoverable, and the report says so.** `wacz_id`
  hashes a crawl's home-relative *location string* rather than its contents,
  and a local ingest files the WACZ under `archive/<collection>/`. So scanning
  the archive directory and recomputing ids finds the orphan's file, and the
  remedy is a re-index that rebuilds the manifest entry with real provenance
  rather than a reconstruction. The collection comes off the orphan's own
  documents, since the entry that would otherwise name it is the missing thing,
  which is what makes the printed command runnable as typed.

The reverse direction (a manifest entry whose documents are gone) is reported
too, and `Wacz::page_count` is what separates damage from a crawl that never
had anything to index: a recorded count above zero is the manifest asserting
pages existed, so their absence is real, while no count means there is nothing
to contradict. Only the confirmed findings set the exit code.

The pass **never writes**. Each finding prints the command that repairs it,
because the two remedies have very different stakes: re-indexing is additive,
while dropping documents discards the last surviving copy of a crawl's text.
That is a decision to take one crawl at a time with the file path in view.

What remains uncovered is the window itself. Nothing detects the gap as it
happens; reconciliation is something an operator runs, or is pointed at when a
crawl starts behaving strangely. Surfacing it in the workroom would mean
deciding when the check runs, which is a separate question.

### Progress reporting

Indexing reports progress through a small, UI-agnostic `IndexProgress` trait
(`begin` / `phase` / `set_total` / `set_records` / `wacz_indexed` / `finish`):
the library only emits counts and `index::Phase` values, so it stays free of any UI
dependency. Every method has a default no-op body, so "no UI" is the value
`NoProgress` rather than `None` — reporting progress is never a branch inside
the pipeline. Whether to draw a bar is a UI decision, so that `Option` stops in
the binary and the library always receives a real sink. (The rule generally:
an `Option` in a signature should assert something about the *domain*.
`Option<&dyn SourceResolver>` does — `None` means no credentials are
configured — which is why that one stays optional.) The binary
implements the trait with an [indicatif] bar - an indeterminate spinner during
setup (probe / download / reading the CDX), which flips to a determinate bar with
throughput and ETA once the CDX yields the page-record total. A fresh bar is
created per WACZ (and cleared when it finishes), so it's only on screen while a
WACZ is being worked on and never collides with log lines.

Logging vs. the bar (all overridable via `RUST_LOG`): an interactive `index`
hushes `INFO` (the bar carries progress; `WARN`/`ERROR` still print); `-v` /
`--verbose` shows `DEBUG` logs and no bar; a non-TTY (piping / CI) keeps `INFO`
and shows no bar, so logs aren't lost.

[indicatif]: https://docs.rs/indicatif

---

## ReplayWebPage Assets

`static/replay/` holds the [ReplayWeb.page][rwp] JS bundle (`ui.js` + `sw.js`), embedded in the binary at compile time via `rust-embed` and served under `/replay/`. Replay runs in WACZ-direct mode: the `<replay-web-page>` component reads the WACZ over byte-range from our `/files/{id}` endpoint and serves every resource client-side through its service worker (`sw.js`); indice does no server-side rewriting (see *Replay Viewer*).

These two files **are committed**, **pinned** to a specific `replaywebpage` npm release (currently **2.5.4**), so builds are reproducible and offline. They are vendored assets, not a Cargo dependency, so **Dependabot does not track them** - upgrading is a deliberate manual step via `scripts/fetch-replay.sh`:

```sh
./scripts/fetch-replay.sh          # re-fetch the pinned VERSION
./scripts/fetch-replay.sh 2.5.4    # fetch a specific version (one-off)
```

To upgrade: pick a version from <https://www.npmjs.com/package/replaywebpage>, bump `VERSION` in `scripts/fetch-replay.sh`, re-run it (downloads `ui.js`/`sw.js` from the jsDelivr npm CDN), rebuild, **re-test replay in a browser** (`cargo test -p indice-lib --test browser` needs Chrome + chromedriver), then commit the refreshed assets. Do this periodically so replay keeps up with wabac.js fixes.

`ui.js` is served with indice's guard (`static/replay/guard.js`) ahead of it in the same
response, and the vendored file stays exactly as fetched. The guard leans on three things
about ReplayWeb.page that an upgrade could change: its shell lives at the replay base
(`/replay/`); the shell names its archive and collection in `source` and `customColl`; and
the shell the service worker writes for itself loads `./ui.js` and nothing else (`getIndexHtml`
in `sw.js`). `browser.rs::replay_plays_only_its_own_archives` fails if
any of them stops holding, so run it on every upgrade.

[rwp]: https://replayweb.page

---

## Interface languages

The web interface is translated through `indice-lib/src/i18n`. Each language is one
Fluent catalog, `crates/indice-lib/locales/<tag>.ftl`, compiled in with `include_str!`
and listed in `i18n::CATALOGS`, so there are no runtime files and the single binary
stays single. English is the reference: every other catalog must define exactly the
same message and term ids (`catalogs_have_the_same_messages`).

**Negotiation.** A request gets the first language in its `Accept-Language` header (by
q-value) that has a catalog, else the instance's `site.language`; every language
indice ships is offered on every instance. Matching uses likely subtags, so `zh-TW`
finds a `zh-Hant` catalog and `it-CH` finds `it`. `fluent_langneg`'s own header parser
ignores q-values, so `i18n::requested_languages` orders them. A header over 1 KiB is
treated as absent, and junk is dropped rather than failing the request.

**Tags are kept whole.** A catalog is named by its full tag (`en`, `it`, later
`zh-Hans`, `zh-Hant`), and `L10n::lang` returns it for `<html lang>`. Cutting a tag to
its primary subtag would merge Simplified and Traditional Chinese.

**Terms.** The words indice is about (crawl, capture, collection, annotation,
curator, archive, page, search) are Fluent terms at the top of each catalog, each with
a comment saying what it means here. Messages refer to `{ -collection }` instead of
repeating the word, so a translator chooses it once. Terms can carry attributes such
as `.gender` for languages whose articles need it.

**Lookup order.** `L10n::tr` tries the chosen language, then English, then returns the
key itself, logging a warning on the last two. A key missing from a hand-edited
catalog therefore shows English, never a bare key or a panic. A translation that
formats with errors (a misspelled `$variable`) counts as missing: the reader gets the
English sentence, and the broken message is logged once per language
(`a_broken_translation_falls_back_to_english`). `catalogs_use_the_same_variables`
catches the same mistake before it ships, by comparing each message's variables with
the English message's in the Fluent syntax tree.

**Vary.** Every app response whose text can depend on the language carries
`Vary: Accept-Language`, appended to any `Vary` a handler set (a note's page and its
JSON-LD already vary on `Accept`). Answers that are the same for every reader do not:
static files under `/assets/` and `/replay/`, archive bytes at `/files/`, thumbnails,
`/health`, `robots.txt`, the documented public API (`GET /api/search`,
`GET /api/annotations` and the read-only records under `GET /api/`) and the
manifests and page lists ReplayWeb.page reads
(`/crawl/{id}/replay.json`, `/collection/{id}/pages` and the like).
`server::i18n::same_for_every_language` names them, and every route on the replay
origin is among them, so replay never translates. A refusal made before a handler runs
(a rate limit, a busy server) uses the same rule: the reader's language on pages,
English on those answers (`pages_vary_on_accept_language`,
`a_refusal_speaks_the_readers_language_only_on_pages`).

**The replay viewer.** `static/replay/viewer.html` is a template, not a maud view.
Besides the replay origin, site name and replay context, it has slots for the page's
language (`{{lang}}`, for `<html lang>`), the tab's title (`{{title}}`), the two
sentences on the page before any script runs (`{{notes_label}}`, `{{loading_text}}`)
and the strings its scripts show (`{{strings}}`, the JSON from `views::strings_json`
for `views::VIEWER_STRINGS`). Text slots are HTML-escaped and the JSON has every `<`
escaped, and the single-pass fill keeps a translation from filling a later slot
(`viewer_strings_cannot_fill_slots`).

**Indexing phases are data.** The library reports what indexing is doing as an
`index::Phase` value (a count or a file name inside it, no words). Each sink chooses
the words: `Phase::render` with the workroom's `L10n` for the progress stream a curator
watches, and `Display`, which is English, for the command line and the log.

**Machine-named crawls.** A crawl whose name is only its tool's identifier is shown
as "Crawl of 7 January 2025, 17:14". `Wacz::display_name_in` words that in the page's
language (`crawl-name-dated`, `crawl-name-dated-time`); `Wacz::display_name` is the
English form, for the describe prompt and the replay manifest every reader shares.

**Isolation marks.** Fluent wraps arguments in U+2068/U+2069 so a left-to-right name
or URL cannot reorder a right-to-left sentence. Bundles for `ar`, `fa`, `he` and `ur`
keep them; left-to-right bundles turn them off, because there they only leak into
`title` attributes and JSON. `L10n::dir` returns `rtl` or `ltr` for `<html dir>`.

**Strings for scripts.** The workroom's scripts (`manage.js`, `editor.js`) hold no
English. `views::script_strings` writes the messages they need into
`script#i18n type="application/json"` (`strings_json` is the same JSON without the
element, for a template slot), and `static/assets/i18n.js` reads it into `T` and
fills `{name}` placeholders in `t(key, args)`. Arguments reach the message as the
text `{name}` (the names are `views::SCRIPT_ARGS`), so `{ $label }` in a catalog
arrives as `{label}`. A message whose key ends in `-count` selects on `$count` and
shows `$shown`; `L10n::tr_forms` formats it once per CLDR plural category of the
language (Italian `one`, `other`; Arabic all six) and the script picks with
`Intl.PluralRules` on the page's `lang`, falling back to `other`. `strings_json`
escapes every `<` as `\u003c`, so a translation cannot close the element or open a
comment; that escape is why the element's text is the one place a string is not
HTML-escaped by maud. `no_english_literals_in_scripts` pins the scripts to `t()`.
An error the server sends is already a whole sentence in the page's language ("the
job failed: ..."), so `manage.js` shows it as sent; only a request that never reached
the server gets the script's own `js-request-failed` frame
(`the_workroom_shows_server_errors_as_sent`).

**Adding a language.**

1. Copy `locales/en.ftl` to `locales/<tag>.ftl`, naming it by the full tag
   (`pt-BR`, `zh-Hant`).
2. Translate the values, keeping every id. Choose the terms at the top first; the
   messages refer to them. Give each plural message the categories the language
   uses (`[one]`, `[few]`, `[many]`, `*[other]`, as CLDR lists them). Translate the
   `month-` names, `date-long`, `date-span` and the number separators too.
3. Add a `language-name-<tag>` message, in English, to every catalog: the built-in
   describe prompt names `site.language` with it.
4. Add one line to `i18n::CATALOGS`.
5. Run `cargo test -p indice-lib`: `every_catalog_parses`,
   `catalogs_have_the_same_messages`, `catalogs_use_the_same_variables` and
   `catalogs_have_no_em_dashes` check the file, and `parse_language` then accepts
   the tag for `site.language`.

A term is used inside sentences, so a translator who changes a term's gender
(Italian `scansione` is feminine) also changes the articles and agreements around it;
the `.gender` attribute records the choice but no message selects on it yet.

A right-to-left language also needs the stylesheets converted from physical to logical properties
(`margin-inline-start` and friends): about 43 physical left/right rules remain across
`app.css`, `viewer.css` and `annotations.css`. That is separate work from the catalog.

**Library stays dependency-light.** `i18n` looks messages up as data (strings in,
strings out); it draws nothing. Views and the binary decide how to render them, and
the binary's UI dependencies stay out of the library.

---

## Key Crates

| Crate | Role |
|---|---|
| `axum` 0.8 | HTTP server |
| `tokio` 1.x | Async runtime |
| `tower-http` 0.7 | Compression, tracing middleware |
| `clap` 4.x | CLI (derive API) |
| `indicatif` 0.17 | Indexing progress bar / spinner |
| `tantivy` 0.26 | Full-text search engine with snippet generation |
| `zip` 2.x | WACZ ZIP reading |
| `url` 2.x | URL parsing |
| `html5ever` 0.40 | HTML parsing for text extraction, without building a tree |
| `serde_json` 1.x | JSON APIs and CDXJ parsing |
| `rust-embed` 8.x | Embed ReplayWebPage assets at compile time |
| `rayon` 1.x | Parallel WARC scan + concurrent CDX-guided record fetch |
| `tracing` + `tracing-subscriber` | Structured logging with per-level line coloring |
| `anyhow` 1.x | Error propagation |
| `flate2` 1.x | gzip decompression (WARC, WACZ CDX) |
| `sha2` 0.10 | Collection file hashing |
| `time` 0.3 | Date formatting and parsing (tantivy depends on it too) |
| `fluent-bundle` 0.16, `fluent-langneg` 0.13 | Interface translations: Fluent catalogs and `Accept-Language` negotiation (pure Rust, no ICU) |
