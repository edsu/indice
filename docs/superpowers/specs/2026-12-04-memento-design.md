# Memento TimeMap and TimeGate (#327)

Part of #329. Approved by Ed on 2026-12-04.

## Intent

Let standard web-archive tools ask an indice instance what it holds of a URL in the protocol they already speak, [Memento](https://rfc-editor.org/info/rfc7089) (RFC 7089). Aggregators such as Memento Time Travel and MemGator read an archive's TimeMap to list its captures of a URL, and send people through its TimeGate to the capture nearest a time. `/.well-known/web-archive.txt` (#328) will later describe these routes as URL templates, so their shape has to fit a template with `{url}` in it.

## Approaches

There is one sensible way: the Memento routes are thin layers over `catalog::resolve`, the resolver `GET /api/resolve` already uses (#281). The TimeMap is the resolver's captures in Memento's shape, and the TimeGate is the resolver ordered by nearness to a datetime. A second lookup was ruled out because the two could then disagree about what an instance holds of a URL.

For the replay page as a memento, three options were weighed:

1. **Headers after a lookup (chosen).** The replay page sends Memento headers only when the crawl holds a capture of that URL at that exact second. Costs one exact search-index query per replay page.
2. **Headers from the path, no lookup.** Cheap, but a hand-made link with an invented timestamp would claim a capture that doesn't exist.
3. **No headers.** Aggregators only read TimeMaps, but Memento validators would report the replay pages as not mementos.

Ed chose 1: the headers stay truthful, for the same cheap query the resolver runs.

## Decisions

### Routes

All three are under `/api/`, since they are an API for programs: the app `robots.txt` already keeps crawlers out of `/api/`, and the #280 conventions apply. They are on the app origin, never the replay origin. On a server they send `Access-Control-Allow-Origin: *` (via `with_public_cors`), and none sends `Vary: Accept-Language`.

- **`GET /api/timemap/link/{url}`:** an `application/link-format` TimeMap. In order: `<url>; rel="original"`, then `<self>; rel="self"; type="application/link-format"; from="…"; until="…"`, then `<…/api/timemap/json/{url}>; rel="alternate"; type="application/json"`, then `<…/api/timegate/{url}>; rel="timegate"`, then one `<URI-M>; rel="memento"; datetime="…"` per capture, oldest first, with the oldest marked `rel="first memento"` and the newest `rel="last memento"` (a single capture is `rel="first last memento"`). Datetimes are HTTP dates (`Wed, 01 Jan 2020 00:00:00 GMT`). Every URI is absolute, from `AppState::origin`.
- **`GET /api/timemap/json/{url}`:** the JSON shape Time Travel and MemGator use: `{"original_uri", "timegate_uri", "timemap_uri": {"link_format", "json_format"}, "mementos": {"first": {"datetime", "uri"}, "last": {…}, "list": [{"datetime", "uri"}, …]}}`, datetimes in ISO 8601 (`2020-01-01T00:00:00Z`), list oldest first.
- **`GET /api/timegate/{url}`:** a `302` to the URI-M of the capture nearest `Accept-Datetime`; with no `Accept-Datetime`, to the newest capture (RFC 7089 §4.1). The response sends `Vary: accept-datetime` and `Link: <url>; rel="original", <…/api/timemap/link/{url}>; rel="timemap"; type="application/link-format"`. Ties in nearness go as the resolver orders them (the earlier capture, then crawl id).

`GET /api/` lists `memento` under `capabilities`. The routes stay out of `endpoints`, whose values are plain URLs, while these take a URL in their path; #328 publishes them as templates (my call).

The TimeMap lists every capture, uncapped and not paged: the resolver gives one capture per crawl file, so a URL's TimeMap grows with the number of crawls, not with how often a crawler revisited it.

### Matching `{url}`

The `{url}` is the request path after the route prefix, plus `?` and the query string when there is one, taken as sent. The only change is the existing repair of a `//` after `http:` or `https:` that something on the way folded to one slash (as `parse_replay_path` does). It is not run through `url_in_path` or any other normalization, so it matches exactly as `/api/resolve?url=` does: `http://` and `https://`, a trailing slash, `www.` and case each make a different URL (Ed, #281: "if we aren't normalizing on storage, we shouldn't normalize on lookup"). Percent-escapes in the tail are kept as sent, not decoded, since the stored URL is the crawler's serialized form.

Ingest stores a URL as its source gave it, so a stored URL can in principle hold characters a URI can't (a space, non-ASCII, `"`, `<`, `>`). Wherever a stored URL is written out (`original`, the `/api/timegate/…` and `/api/timemap/…` links built from it, the JSON), those characters are percent-encoded so the `Link` header and link-format stay well-formed; lookup stays a plain exact comparison, so following such a link does not find the capture again. Crawlers record serialized URLs, so this should be rare; the docs say so (my call).

A capture with no replay address (its stored URL is not http(s), so `replay_href` gives nothing) is left out of the TimeMap and never chosen by the TimeGate, since it has no URI-M.

### Mementos (URI-M)

A URI-M is the crawl replay page, `replay_href(ReplayScope::Crawl(id), ts, url)` made absolute: `/crawl/{id}/{14 digits}/{url}`.

That page sends `Memento-Datetime: <HTTP date>` and `Link: <original>; rel="original", <…/api/timegate/{original}>; rel="timegate", <…/api/timemap/link/{original}>; rel="timemap"; type="application/link-format"` when, and only when:

- it is a crawl replay page (not `/collection/{id}/…`),
- its timestamp is a full 14 digits, and
- the search index holds a page document in that crawl at that timestamp whose stored URL gives this same replay address. Looked up by the `crawl_id` and `ts` terms (both `STRING`) plus `doc_type` = `page`, then compared with `url_in_path(stored) == url_in_path(requested)`, because the replay path carries the URL in its `url_in_path` form (host lowercased and so on), which can differ from the stored string.

`original` in those links is the stored URL, not the replay path's form. Otherwise the page is sent exactly as now. If the lookup itself fails (the index can't be read), the page is still served, without the Memento headers, and the error is logged: the replay page reads only the manifest today, and the headers are not worth making it unavailable (my call). A `HEAD` gets the same headers (axum answers `HEAD` on a `get` route). The replay page's body is the viewer, not the archived resource; replay happens in the browser, so a client fetching a URI-M gets the viewer's HTML. Server-side replay is out of scope.

### Outcomes

- **No captures** (none stored, or none with a replay address): `404` from all three routes, which aggregators read as "this archive has nothing".
- **`Accept-Datetime` that is not an HTTP date** (RFC 7231 IMF-fixdate; the obsolete RFC 850 and asctime forms need not be accepted): `400`.
- **An empty `{url}`** (`/api/timegate/`): `404`, from the `/api/{*rest}` fallback or the route itself.
- Errors are JSON `{"error"}` as everywhere under `/api/` (`api_error`), in English, with CORS on a server. Aggregators read only the status.
- An index or manifest failure is the usual `500` with a reference.

## Non-goals

Routes scoped to one collection (`{collection}` in #328's templates; #328 decides whether it needs them), server-side replay of archived bytes, TimeMap paging, URL normalization or SURT, subresources, and a CDX endpoint.

## Docs

A Memento section in the API reference on indice.page (`site/src/content/docs/docs/reference/api.md`) with examples from a real run, saying what a URI-M is and that it is the viewer page; and a paragraph in DESIGN citing tests.

## Tests

Pin each shape, including a URL with no captures and one in several crawls: the link-format TimeMap's lines and order, the JSON TimeMap, the TimeGate's redirect with and without `Accept-Datetime` and its headers, a bad `Accept-Datetime`, exact matching (the `http://` form of an `https://` capture is a `404`), a URL holding a query string, the replay page's headers for a real capture and their absence for an invented timestamp, a short timestamp and a collection replay page, CORS on a server and none on a workstation, and that the replay origin doesn't serve the routes.

## Left to the builder

How to parse the HTTP date (`httpdate` is already in `Cargo.lock`; the `time` crate can also do it), where the Memento code lives (a new `server/memento.rs` is reasonable), and the search-index method for the replay page's check.
