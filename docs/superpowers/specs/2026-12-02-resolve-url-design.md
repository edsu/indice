# Resolve a URL to its captures (#281)

Part of #329. Approved by Ed on 2026-12-02.

## Intent

One lookup that answers "what captures does this instance hold of this URL?", across every crawl. It is the resolver the rest of #329 builds on: Memento's TimeMap and TimeGate (#327), the `web-archive.txt` Memento templates (#328), and MCP's `resolve_url` tool (#282). `GET /api/resolve` is its JSON shape.

## Approaches

1. **The search index (chosen).** The page documents' `url` field already gives an exact-URL lookup (`Searcher::pages`, which multi-WACZ replay uses). Little to build, no new storage, no reindex. Covers pages only, with no payload digests.
2. **A URL index built from each WACZ's CDX at index time.** Every resource, SURT-keyed, with MIME type, status and digest: what a CDX endpoint, MementoMap and digest corroboration (#266) need. Costs gigabytes of new storage, a reindex and delete bookkeeping. Deferred until CDX or federation is on the table.
3. **Reading the CDXs per request.** Ruled out: the cost grows with the whole archive, and a remote WACZ makes every request a network fetch.

Ed chose 1. The resolver returns plain records and does not expose Tantivy, so 2 can replace what is underneath without changing Memento or the JSON.

## Decisions

- **Exact match, no normalization.** A URL matches only the exact string the crawler recorded (`WARC-Target-URI`, stored verbatim in the `STRING` `url` field). The index does not normalize on storage, so the lookup does not normalize either (Ed: "if we aren't normalizing on storage, we shouldn't normalize on lookup"). `http://` and `https://`, a trailing slash, `www.` and case are all different URLs. A URL is found when a crawl stored page text under it: an HTML or PDF response with a body, or the rendered text Browsertrix records under the address it was asked to load (so a Browsertrix seed that redirected is found, with no status). A redirect with nothing else under its URL is not found; the docs say so.
- **Pages only:** HTML and PDF responses with a body, and Browsertrix `urn:text:` records, as the search index holds them. Ingest keeps one page document per URL per WACZ, at its latest page capture, so the answer is one capture per crawl file; repeat captures within one WACZ are not listed (found in the final review; Ed chose to document it, with a low-priority issue to record every capture time).
- **Route:** `GET /api/resolve?url=<url>`, optional `datetime=` and `limit=`.
- **`datetime`:** RFC 3339, an ISO date (`2025-04-01`), or Wayback-style digits in whole fields (4, 6, 8, 10, 12 or 14 of them, the rest filled from the start of that period, so `2025` is the start of 2025). Anything else is a JSON `400`. It changes the order, not what is included.
- **Answer:** `{url, total, captures: [...]}`. Each capture: its `url`, `timestamp` (ISO 8601), `status` and `title` (each left out when absent), `crawl` and `collection` (`id`, `name`, `url`, `api_url`, as the crawl record's `collection`), and `replay_url` (left out when replay can't open the URL).
- **Order:** oldest first; with `datetime`, nearest first, ties to the earlier capture. Captures at the same second go by crawl id, so the order is stable across requests.
- **Size:** `total` is exact. `limit` defaults to 100 and is capped at 1,000.
- **Outcomes:** no captures is a `200` with `total: 0` and an empty list. A missing or empty `url` is a JSON `400`.
- **Conventions from #280:** absolute URLs, no `null`s, JSON errors, English, CORS from `AppState::public_cors`, no `Vary: Accept-Language`, not on the replay origin. `GET /api/` lists the route under `endpoints`.
- **Docs:** a section in the API reference on indice.page and a paragraph in DESIGN, citing tests.

## Non-goals

An HTML page for a URL's captures (a Wayback-style calendar could be its own issue), Memento (#327), URL normalization or SURT, subresources, and a CDX endpoint.

## Left to the builder

The search-index query's shape, provided it reads every match for the URL (nearest-first needs all of them) and is not limited to a collection.
