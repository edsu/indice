# MCP endpoint design (#282)

An indice instance serves a [Model Context Protocol](https://modelcontextprotocol.io)
endpoint at `/api/mcp`, so an AI agent can use the archive as a set of tools:
search it, read its collection and crawl records, and find the captures of a
URL, without scraping its pages.

## Intent

A research tool, mostly for other people. Someone working with an agent should
be able to point it at any indice instance and have it discover what that
archive holds. Ed will use it too, but the design assumes the caller is a
stranger's agent on a public instance like app.indice.page. Finding *other*
archives from an instance is a separate question, filed as #342.

## Goals

- `POST /api/mcp` speaks MCP over streamable HTTP, statelessly: each request
  stands alone and the server keeps nothing per client.
- Its tools return the same records as the read-only JSON API, built by the
  same functions, so the two cannot disagree.
- It is advertised where an agent or its operator would look: the `GET /api/`
  instance record and the API reference.

## Non-goals

- **`get_page` is not in this work.** Reading a page's text is the one new
  reading path, and Ed has concerns about it. The first step is to see whether
  agents get by with the read-only records alone. Notes for later are at the
  end.
- **Agents on a private instance.** A private instance gates every route at
  its proxy ("Keeping an instance private" in the deploy guide), and an
  agent's HTTP client can't complete that login, so `/api/mcp` is unreachable
  there, like everything else. The API reference says so. Agent tokens would
  be a separate issue if someone needs them.
- **Write tools.** Nothing that adds crawls, edits collections or annotates.
- **Sessions.** rmcp's in-memory sessions stay off until there is a real
  reason for them. MCP's 2026-07-28 protocol version drops sessions anyway.
- **A web-archive.txt entry.** v0.1 has no field for MCP, and the descriptor
  publishes only what the spec defines.
- **A generated OpenAPI document.** The issue's `utoipa` idea stays open.

## Anti-goals

- **No second implementation.** A tool that formats its own version of a
  record has failed, even when the output looks right.
- **Nothing the public pages don't show.** A tool can't reach a write, a
  curator-only record, a file path or a secret.
- **No new per-client state.** The rate limits indice already keeps are the
  only memory a request leaves behind.

## Approaches

- **rmcp, mounted at `/api/mcp` (chosen).** The official Rust SDK's
  streamable HTTP service is a tower service that mounts on the axum router.
  Tools are functions marked with its `#[tool]` macro, and their input schemas
  come from the argument types through `schemars`, so a schema can't disagree
  with the code. It handles protocol versions and negotiation, which have
  changed twice this year. It costs about 16 crates new to the build, all pure
  Rust: rmcp and its macros, schemars and its derive, jiff, futures,
  sse-stream, dyn-clone, ref-cast, pastey and unicode-general-category.
- **Hand-written JSON-RPC.** One POST handler matching `initialize`,
  `tools/list` and `tools/call`, with schemas written by hand. No new crates,
  but indice would follow the spec's changes itself, and a hand-written
  schema can drift. Rejected for both reasons.
- **A local MCP program wrapping the HTTP API.** Rejected: an agent would have
  to install something per archive, which defeats discovery.

## The tools

Each wraps the function behind one `/api/` route and returns the same record.
Names, arguments and bounds:

| Tool | Arguments | Route it shares |
|---|---|---|
| `get_instance` | none | `GET /api/` |
| `search` | `query`, `limit` (default 20, at most 200) | `GET /api/search` |
| `list_collections` | none | `GET /api/collections` |
| `get_collection` | `id` | `GET /api/collections/{id}` |
| `get_crawl` | `id` | `GET /api/crawls/{id}` |
| `resolve_url` | `url`, `datetime` (optional), `limit` (default 100, at most 1000) | `GET /api/resolve` |

- The issue's `list_crawls(collection?)` is dropped. No route lists crawls on
  their own, and a collection's record already lists its crawls, so
  `get_collection` answers it.
- Bounds and defaults are the routes' own, so a tool and its route answer the
  same question the same way. The long query refusal (`query_too_long`) and
  the `datetime` check apply unchanged.
- Each tool's description, which is what an agent reads to choose it, says in
  a sentence what the record holds and how it relates to the others (for
  example, that `resolve_url` takes an exact URL and `search` takes words).

**Output.** A tool returns its record as structured content, with the same
record as JSON text for clients that read only text. The records derive
`schemars::JsonSchema` so each tool also publishes an output schema. That
derive goes on the record structs in `server/catalog.rs`, which is where the
issue's "generated API reference" idea starts.

**Errors.** A missing collection or crawl, a bad `datetime` or an over-long
query is a tool error (`isError: true`) with the route's own message, such as
"crawl not found". An internal failure is a tool error saying "internal
error" with the request's reference, logged as `api_failure` logs it, since
the cause can name the server's directories. Malformed JSON-RPC is rmcp's to
answer.

## The refactor

`server/catalog.rs` already builds the instance, collection, crawl and resolve
records as plain data, and the `/api/` handlers wrap them in responses. Search
is the exception: `search_api` builds its JSON inline with `json!`. It moves
into a `catalog::search` that returns a `SearchResults` record (total, capped,
results, facets) with the same fields in the same order, and `search_api` and
the `search` tool both call it. The existing `/api/search` tests pin the shape.

The validation the handlers do before calling catalog (an empty `url`, a
`datetime` that doesn't parse, the query length) moves with it where a tool
needs the same check, so it lives in one place.

## The transport

- **rmcp 3.13**, `default-features = false`, features `server`, `macros` and
  `transport-streamable-http-server`. `cargo deny` must pass with it.
- **`StreamableHttpServerConfig`:** `legacy_session_mode: false` and
  `json_response: true`, so a tool call is an ordinary JSON request and
  response. `max_request_body_bytes` is 64 KiB (my call: the largest real
  request is a URL or a query, and both are already capped far below that).
- **rmcp's `Host` check is off (`disable_allowed_hosts()`); indice's own
  guards cover it.** rmcp accepts only `localhost`, `127.0.0.1` and `::1` by
  default, to stop DNS rebinding against a server on someone's own machine.
  indice already has that defence and a deliberate rule about `Host`, and a
  second, different list would make `/api/mcp` the one route that behaves
  differently. On a workstation, `loopback_only` (in `outer_layers`) already
  refuses a rebound `Host` for every route, with a wider loopback rule than
  rmcp's (any `*.localhost`, all of 127.0.0.0/8). A server never trusts `Host`
  (see the `CsrfPolicy` comment in `build_routers`): it is reached by its
  public name, and a proxy may rewrite `Host`, so checking it would break MCP
  behind a proxy that does. My call, following the existing rule.
- **Mounted in the read router**, beside `/api/search`, so it gets
  `limit_quick`'s per-client rate and global cap and the same timeout. Every
  tool in this PR is as cheap as its route, so there are no per-tool
  limits. It is not in the management router: it must not be behind the
  curator gate, and must not be reachable from it.
- **CSRF.** The server-wide same-origin guard stays in front of it, unchanged.
  An agent's HTTP client sends no `Origin`, so it passes, as curl does. A
  browser page on another site posting to `/api/mcp` is refused with a 403.
  My call: the guard's default is that every POST is protected, and opening
  the first exemption is worth its own decision once a browser-based client
  needs it. No CORS headers are sent, for the same reason.
- **`GET /api/mcp`** answers whatever rmcp's stateless mode answers for a GET
  (405 is expected); a test pins it.
- **The access log** records `POST /api/mcp` and nothing from the body. Tool
  names and arguments, including searched words and looked-up URLs, stay out
  of the log, as the Memento routes keep looked-up URLs out.

## Discovery

- `GET /api/` gains `"mcp"` in `capabilities` and `endpoints.mcp`, the
  absolute `{origin}/api/mcp`. Adding fields doesn't bump `api_version`.
- The server's MCP `instructions` name the instance (`site.name`) and say in
  two sentences what the tools are for.
- The API reference (`site/src/content/docs/docs/reference/api.md`) gets an
  `/api/mcp` section: the tools, how to connect a client, and a real
  `tools/list` exchange captured from a local server.
- DESIGN gets the route and a paragraph on why MCP wraps the JSON API rather
  than standing beside it, citing the tests.

## Testing

Integration tests in `crates/indice-lib/tests/mcp.rs`, driving the router with
JSON-RPC bodies as the other route tests do:

- `tools/list` names exactly the six tools, each with an input schema.
- Each tool returns the same JSON as its route, compared value for value
  against a `GET` of the route on the same home.
- A missing crawl or collection, a bad `datetime` and an over-long query are
  tool errors with the route's messages.
- On a server, a request is answered whatever its `Host` (a proxy may have
  rewritten it). On a workstation, a rebound `Host` is refused by
  `loopback_only`, as for every route.
- A cross-site browser POST (an `Origin` that isn't the site) is a 403. A POST
  without `Origin` is answered.
- A body over 64 KiB is a 413.
- On a server, `/api/mcp` answers the same with and without identity headers,
  as `/api/search` does: indice has no read gate of its own, and a private
  instance is private because its proxy gates every route.
- The route is rate-limited like the other reads (`tests/limits.rs`).
- `GET /api/` lists the endpoint.
- The log of a `search` call holds neither the query nor the tool's
  arguments.

**Fuzz.** `/api/mcp` is a new public route that parses what a client sends,
so a fuzz target must feed it in this change. Bytes go to the MCP handler as a
request body, the target checks that nothing panics and that the log rule
holds, and the route's source files go in `.github/workflows/fuzz.yml`'s
`paths:`.

## get_page (not decided)

Notes from the discussion, in case it comes back. Nothing here is agreed:

- It would return a page's extracted text, read from the WACZ on request,
  since the index keeps only a short opening excerpt, capped near 100 KB with
  the result saying when it was cut.
- It would be the first tool with its own cost, needing its own limit and a
  decision on PDFs, whose extraction has been the demo's worst memory cost.

## Left to the builder

- How the tools reach `AppState` (rmcp's handler holds an `Arc<AppState>`).
- The exact wording of tool descriptions and the server's instructions.
- How the fuzz target drives the handler, within the rule above.
- Where the shared validation lives, as long as each check exists once.
