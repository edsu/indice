---
title: REST API
description: The read-only JSON API for the instance, its collections and crawls, search, the health check, and the machine-readable endpoints indice serves for replay.
---

`indice serve` exposes a small HTTP API alongside the human-facing pages. The base URL is wherever you serve (default `http://127.0.0.1:8080`).

:::note
indice is alpha software, so these endpoints may still change. The read-only endpoints below are the stable, public surface; the management write API (see the end) is an internal detail of the workroom UI.
:::

## The read-only records

Four routes describe what an instance holds: the instance itself, its collections, one collection, and one crawl. Each record holds what the matching page shows a visitor, no more and no less, so a script reading the JSON learns what a person reading the pages would. A fifth, `GET /api/resolve`, finds one URL's captures among them. All five follow these conventions:

- **Paths are unversioned.** `GET /api/` reports `api_version`, now `1`. Adding a field doesn't change it; removing or renaming one does.
- **A field with no value is left out**, never `null`.
- **Timestamps are ISO 8601** (`2021-04-17T15:55:39Z`). Capture times are converted from the archive's 14-digit form. Dates a WACZ records about itself (`crawled`, `wacz_modified`) are given as it records them, which is normally ISO 8601 too. Sizes are in bytes and hashes are given in full.
- **Every URL is absolute**: the site's URL (`--site-url`) on a server, `http://localhost:` and its port on a workstation.
- **Who added a crawl or created a collection** is their display name from `users.yaml`. For someone with no name there, it is the part of their login before the `@`, never the whole address.
- **A crawl stored in this archive** is named by its file name, never its path on the server.
- **A crawl note and a collection's narrative** are Markdown, as the curator wrote them. A page escapes any raw HTML in them and drops images and links that are not `http`, `https` or `mailto`, so a client that renders them should do the same.
- **Errors** are JSON: `{"error": "crawl not found"}` with a `404` for an unknown id, `{"error": "no such route"}` with a `404` for any other path under `/api/`, a `400` for an id that can't be decoded or a query `/api/resolve` can't read, and `{"error": "internal error", "reference": "…"}` with a `500`. The reference is the request id the server logged the cause under. Messages are in English, so a client can match on them.
- **On a server**, every answer carries `Access-Control-Allow-Origin: *`, so a page on another site can read it. A workstation sends no such header, so its archive stays private to the machine.

`/api/search` predates these conventions: it sends `null` for an absent field and 14-digit timestamps (`20250802185600`).

## `GET /api/`

The instance: its name, its version, how much it holds, and where the other routes are. `GET /api` answers the same.

```sh
curl 'https://archive.example.org/api/'
```

```json
{
  "name": "indice",
  "indice_version": "0.9.0",
  "api_version": 1,
  "collection_count": 1,
  "crawl_count": 2,
  "capabilities": ["search", "resolve", "memento", "mcp"],
  "base_url": "https://archive.example.org",
  "endpoints": {
    "collections": "https://archive.example.org/api/collections",
    "search": "https://archive.example.org/api/search",
    "resolve": "https://archive.example.org/api/resolve",
    "mcp": "https://archive.example.org/api/mcp"
  }
}
```

- `name`: the site's name (`site.name` in `config.yaml`), else `indice`.
- `capabilities`: what the instance serves beyond these records. `memento` means the [Memento](#memento) routes below, which take a URL in their path and so are not listed in `endpoints`. `mcp` means the [MCP endpoint](#post-apimcp).
- `base_url`: the URL every other URL in the API starts with.

## `GET /.well-known/web-archive.txt`

A [web-archive.txt](https://github.com/overbrowsing/web-archive.txt) descriptor (version 0.1): who runs the instance, what it holds, and the addresses of its Memento routes, in TOML, for programs that discover web archives. It is served when `config.yaml` has a complete [`web_archive:` section](/docs/reference/configuration/#publishing-web-archivetxt), which the starter `config.yaml` does, and is a `404` otherwise. When it is served, the homepage and `GET /api/` carry `Link: </.well-known/web-archive.txt>; rel="service-desc"`.

From a workstation with one collection, just after its first start:

```sh
curl 'http://localhost:9123/.well-known/web-archive.txt'
```

```toml
version = "0.1"
last_updated = "2026-12-09"

[archive]
id = "gj5w5h"
name = "indice"
website = "http://localhost:9123"

[archive.organisation]
name = "indice"
type = "community"

[archive.scope]
crawl = ["selective"]
authority = { type = "voluntary" }
coverage = "2026-06-09/2026-06-09"
collections = [
  { id = "riverside-news", name = "Riverside News", coverage = "2026-06-09/2026-06-09" },
]

[api]
documentation = "https://indice.page/docs/reference/api/"

[api.memento]
timemap = { endpoint = "http://localhost:9123/api/timemap/link/{url}", access = "online" }
timegate = { endpoint = "http://localhost:9123/api/timegate/{datetime}/{url}", access = "online" }

[replay]
rewritten = "http://localhost:9123/api/timegate/{datetime}/{url}"
```

- **`last_updated`**: the day `config.yaml`, the manifest or a collection's finding aid last changed.
- **`[archive]`**: `id`, `email` and `established` from `web_archive:`; `name` is the site's name and `website` the base URL.
- **`[archive.organisation]`**: from `web_archive.organisation`; `name` is the site's name unless set.
- **`[archive.scope]`**: `crawl` and `authority` from `web_archive:`. `coverage` runs from the first capture to the last, for the instance and for each collection, and is left out when any crawl it covers was indexed without capture dates, since a range over the rest could be narrower than what the archive holds.
- **`[api]`**: `rate_limit = true` on a server, which [limits](#rate-limits) every client; a workstation has no limits and leaves the key out.
- **`[api.memento]` and `[replay]`**: the [TimeMap](#get-apitimemaplinkurl) and the [TimeGate](#memento). The replay template is the TimeGate, which redirects to the capture nearest `{datetime}` (14 digits, or fewer) in the replay viewer.

Keys with no value are left out. On a server the answer carries `Access-Control-Allow-Origin: *`, as the records do.

## `GET /api/collections`

Every collection, as the homepage's cards show them.

```sh
curl 'https://archive.example.org/api/collections'
```

```json
{
  "collections": [
    {
      "id": "example-collection",
      "name": "Example Collection",
      "crawl_count": 2,
      "capture_start": "2021-04-17T15:55:39Z",
      "capture_end": "2026-06-09T21:34:16Z",
      "has_local": true,
      "has_remote": false,
      "url": "https://archive.example.org/collection/example-collection",
      "api_url": "https://archive.example.org/api/collections/example-collection",
      "replay_url": "https://archive.example.org/collection/example-collection/20260609213406/https://arcg.is/1zLCSC4",
      "thumbnail_url": "https://archive.example.org/thumb/7ab2f65e"
    }
  ]
}
```

- `id`: the collection's slug; `description`: its short abstract, when it has one.
- `capture_start`, `capture_end`: the earliest and latest captures across its crawls.
- `has_local`, `has_remote`: whether any crawl is stored in this archive, and whether any is fetched from a remote host. Both are `true` for a mixed collection.
- `url`: its page; `api_url`: its record; `replay_url`: where replay of the whole collection opens; `thumbnail_url`: its representative image.

The `POST` to this path, which creates a collection, is part of the [management write API](#management-write-api).

## `GET /api/collections/{id}`

One collection, as its page shows it, with its crawls newest first.

```sh
curl 'https://archive.example.org/api/collections/example-collection'
```

**Response** (abbreviated to one crawl):

```json
{
  "id": "example-collection",
  "name": "Example Collection",
  "finding_aid": { "dates": "2026" },
  "crawl_count": 2,
  "total_size_bytes": 5954906,
  "software": [
    "Browsertrix-Crawler 1.13.0 (with warcio.js 2.4.9)",
    "Webrecorder ArchiveWeb.page 0.6.1 (via warcio.js 1.4.3)"
  ],
  "capture_start": "2021-04-17T15:55:39Z",
  "capture_end": "2026-06-09T21:34:16Z",
  "status_counts": { "200": 460, "301": 1 },
  "sites": [
    { "value": "github.com", "count": 9 },
    { "value": "arcg.is", "count": 1 },
    { "value": "arcgis.com", "count": 1 }
  ],
  "sites_capped": false,
  "created": "2026-12-01T20:27:11Z",
  "annotation_count": 0,
  "crawls": [
    {
      "id": "dec0c0d4",
      "name": "GitHub Bitcoin Mining",
      "capture_start": "2021-04-17T15:55:39Z",
      "present": true,
      "remote": false,
      "page_count": 15,
      "software": ["Webrecorder ArchiveWeb.page 0.6.1 (via warcio.js 1.4.3)"],
      "url": "https://archive.example.org/crawl/dec0c0d4",
      "api_url": "https://archive.example.org/api/crawls/dec0c0d4",
      "thumbnail_url": "https://archive.example.org/thumb/dec0c0d4"
    }
  ],
  "url": "https://archive.example.org/collection/example-collection",
  "api_url": "https://archive.example.org/api/collections/example-collection",
  "replay_url": "https://archive.example.org/collection/example-collection/20260609213406/https://arcg.is/1zLCSC4",
  "thumbnail_url": "https://archive.example.org/thumb/7ab2f65e"
}
```

- `finding_aid`: the curator's description, with any of `narrative` (Markdown), `curator`, `creator`, `dates`, `rights` and `subjects`.
- `software`: every tool that produced one of its crawls, without repeats.
- `status_counts`: how many captures got each HTTP status, summed across its crawls.
- `sites`: the sites its pages are on, by registrable domain, so `www.epa.gov` and `archive.epa.gov` are both `epa.gov`, each with its count of indexed documents, busiest first. These are the counts of the page's Site facet and of [search's](#get-apisearch) `site` facet for `collection:<id>`. At most 50 are listed; `sites_capped` is `true` when the collection is on more.
- `created`: when the collection was created; `created_by`: who created it, by display name.
- `drafted`: present when a language model drafted part of the finding aid, with the `model`, the `service`, the `fields` it drafted, and `reviewed_by`, the display name of whoever last saved the finding aid.
- `annotation_count`: how many [notes](/docs/guides/annotations/) the collection holds.
- `crawls[]`: each crawl's `id`, `name`, `capture_start` (its first capture), `present` (whether its WACZ can be read now), `remote`, `page_count`, `software`, and the URLs of its page, its record and its thumbnail.

## `GET /api/crawls/{id}`

One crawl, as its page shows it.

```sh
curl 'https://archive.example.org/api/crawls/dec0c0d4'
```

**Response** (abbreviated to one seed page):

```json
{
  "id": "dec0c0d4",
  "name": "GitHub Bitcoin Mining",
  "collection": {
    "id": "example-collection",
    "name": "Example Collection",
    "url": "https://archive.example.org/collection/example-collection",
    "api_url": "https://archive.example.org/api/collections/example-collection"
  },
  "seed_pages": [
    {
      "url": "https://github.com/DocNow/hydrator/pull/78/files",
      "title": "Demo title Add files via upload by AmazoneyBobuxey · Pull Request #78 · DocNow/hydrator · GitHub",
      "timestamp": "2021-04-17T15:56:42.809Z",
      "replay_url": "https://archive.example.org/crawl/dec0c0d4/20210417155642/https://github.com/DocNow/hydrator/pull/78/files"
    }
  ],
  "provenance": {
    "software": ["Webrecorder ArchiveWeb.page 0.6.1 (via warcio.js 1.4.3)"],
    "is_part_of": "GitHub Bitcoin Mining",
    "page_count": 15
  },
  "status_counts": { "200": 235 },
  "source": { "kind": "file", "file": "github-bitcoin-mining.wacz" },
  "size_bytes": 1221010,
  "sha256": "39f27fff55765580f9ae935b2fa43e5ada724dc56aec1a7e719736d1663d7168",
  "crawled": "2021-04-17T16:05:57Z",
  "indexed": "2026-12-01T20:27:11Z",
  "capture_start": "2021-04-17T15:55:39Z",
  "capture_end": "2021-04-17T16:05:57Z",
  "present": true,
  "remote": false,
  "url": "https://archive.example.org/crawl/dec0c0d4",
  "api_url": "https://archive.example.org/api/crawls/dec0c0d4",
  "replay_url": "https://archive.example.org/crawl/dec0c0d4/20210417155642/https://github.com/DocNow/hydrator/pull/78/files",
  "thumbnail_url": "https://archive.example.org/thumb/dec0c0d4"
}
```

- `name`: the crawl's name as stored. A crawl named only by its tool's identifier is shown on its page by when it ran, with this name beside it.
- `description`, `note`: the crawl's description, and the curator's note on it in Markdown.
- `collection`: the collection it belongs to. Absent if that collection no longer exists.
- `seed_pages[]`: the pages the crawl started from, each with its `url`, `title`, `timestamp`, and `replay_url`. A seed page whose URL can't be replayed has no `replay_url`.
- `provenance`: how the crawl was produced, with any of `software`, `operator`, `user_agent`, `robots`, `hostname`, `is_part_of`, `conforms_to`, `keywords`, `licenses`, `page_count`, `nested_waczs` (for a WACZ bundling others, how many), `wacz_modified`, and for an imported crawl `browsertrix` (`host`, `item_id`, `review_rating` from 1 to 5) or `archive_it` (`host`, `collection_title`, `crawl_id`, `warc_count`).
- `status_counts`: how many captures got each HTTP status.
- `source`: where the WACZ lives. `kind` is `file` (stored in this archive, with its `file` name), `url` (fetched from `url`, shown without any `user:pass@` or query string, so a password or presigned signature in it stays out), or `browsertrix` or `browsertrix-public` (streamed from a Browsertrix `host`, given without its scheme, with the resource's `file` name).
- `size_bytes`, `sha256`: the WACZ's size and hash. `crawled`: when the crawl ran; `indexed`: when this archive indexed it.
- `capture_start`, `capture_end`: its earliest and latest captures.
- `present`: whether its WACZ can be read now; `remote`: whether it is fetched from a remote host at replay time.
- `added_by`: who added it to the archive, by display name.
- `replay_url`: where replay opens, on its first seed page that can be replayed.

## `GET /api/resolve`

The captures of one URL, across all of the instance's crawls: one from each crawl file that holds it. A WACZ that captured the URL more than once is listed once, at its latest capture of the page.

```sh
curl 'https://archive.example.org/api/resolve?url=https://arcg.is/1zLCSC4&limit=1'
```

```json
{
  "url": "https://arcg.is/1zLCSC4",
  "total": 2,
  "captures": [
    {
      "url": "https://arcg.is/1zLCSC4",
      "timestamp": "2026-06-09T21:34:16Z",
      "title": "2Tone: The Sound of Britain",
      "crawl": {
        "id": "5b865f64",
        "name": "a-may",
        "url": "https://archive.example.org/crawl/5b865f64",
        "api_url": "https://archive.example.org/api/crawls/5b865f64"
      },
      "collection": {
        "id": "second-collection",
        "name": "Second Collection",
        "url": "https://archive.example.org/collection/second-collection",
        "api_url": "https://archive.example.org/api/collections/second-collection"
      },
      "replay_url": "https://archive.example.org/crawl/5b865f64/20260609213416/https://arcg.is/1zLCSC4"
    }
  ]
}
```

- `url` (required): the URL to look up, percent-encoded as a query value. The query is form-decoded, so an unencoded `+` reads as a space and `%20` as a space too: send `+` as `%2B`, `%` as `%25`, and `&`, `#` and spaces encoded as well. It matches only the exact URL a crawl recorded: `http://` and `https://`, a trailing slash, `www.` and letter case all make a different URL. A client holding one form and finding nothing can try another.
- `datetime`: sort the captures nearest this time first, the earlier of two as near as each other first. It takes an ISO 8601 time (`2025-04-01T12:00:00Z`), a date (`2025-04-01`), or Wayback-style digits in whole fields, from a year (`2025`) to the second (`20250401120000`), each meaning the start of that period. Without it, the oldest capture comes first. It changes the order, never which captures are included.
- `limit`: how many captures to list, 100 if not given and at most 1000. `total` counts all of them.
- Captures made at the same second are ordered by crawl id, so the same question gets the same answer.
- Each capture has its `url`, `timestamp`, `status` (the HTTP status the crawl recorded, left out when it recorded none), `title`, the `crawl` and `collection` it belongs to with their pages (`url`) and records (`api_url`), and the `replay_url` that opens it in the reading room, left out for a URL replay can't open (one that isn't `http` or `https`).
- A URL with no captures is a `200` with `total` `0` and an empty `captures` list. A missing `url`, or a `datetime` or `limit` that can't be read, is a `400`.

It looks among the pages indice indexed for search: HTML and PDF responses with a body, and the text Browsertrix records of each page it loaded, under the address it was asked to load. So a Browsertrix seed that redirected is found under the address it was given, as above, with no `status`. A redirect, image, script or stylesheet with nothing else stored under its URL is not found.

## Memento

[Memento](https://rfc-editor.org/info/rfc7089) (RFC 7089) is how web-archive tools and aggregators such as Memento Time Travel and MemGator ask an archive what it holds of a URL. indice answers with the same captures as [`GET /api/resolve`](#get-apiresolve), in Memento's shapes. Each route takes the URL as the rest of the path, appended as it is, query string included:

```sh
curl 'https://archive.example.org/api/timemap/link/https://arcg.is/1zLCSC4'
```

The URL is matched exactly as a crawl recorded it, as `/api/resolve` matches it: escapes in the path are not decoded, and `http://` and `https://`, a trailing slash, `www.` and letter case all make a different URL. A URL with no captures is a `404` from every route. Errors are JSON, `{"error": "…"}`, as elsewhere in the API.

### `GET /api/timemap/link/{url}`

Every capture of the URL as `application/link-format`: the original URL, the TimeMap itself with the span it covers, its JSON form, the TimeGate, then one `memento` per capture, oldest first, with the first and last marked. This URL was captured in two crawls at the same second:

```
<https://arcg.is/1zLCSC4>; rel="original",
<https://archive.example.org/api/timemap/link/https://arcg.is/1zLCSC4>; rel="self"; type="application/link-format"; from="Tue, 09 Jun 2026 21:34:16 GMT"; until="Tue, 09 Jun 2026 21:34:16 GMT",
<https://archive.example.org/api/timemap/json/https://arcg.is/1zLCSC4>; rel="alternate"; type="application/json",
<https://archive.example.org/api/timegate/https://arcg.is/1zLCSC4>; rel="timegate",
<https://archive.example.org/crawl/5b865f64/20260609213416/https://arcg.is/1zLCSC4>; rel="first memento"; datetime="Tue, 09 Jun 2026 21:34:16 GMT",
<https://archive.example.org/crawl/7ab2f65e/20260609213416/https://arcg.is/1zLCSC4>; rel="last memento"; datetime="Tue, 09 Jun 2026 21:34:16 GMT"
```

The TimeMap is not paged. It lists one capture per crawl file that holds the URL, as `/api/resolve` does.

### `GET /api/timemap/json/{url}`

The same TimeMap as JSON, in the shape Memento aggregators use, with times in ISO 8601:

```json
{
  "original_uri": "https://arcg.is/1zLCSC4",
  "timegate_uri": "https://archive.example.org/api/timegate/https://arcg.is/1zLCSC4",
  "timemap_uri": {
    "link_format": "https://archive.example.org/api/timemap/link/https://arcg.is/1zLCSC4",
    "json_format": "https://archive.example.org/api/timemap/json/https://arcg.is/1zLCSC4"
  },
  "mementos": {
    "first": { "datetime": "2026-06-09T21:34:16Z", "uri": "https://archive.example.org/crawl/5b865f64/20260609213416/https://arcg.is/1zLCSC4" },
    "last": { "datetime": "2026-06-09T21:34:16Z", "uri": "https://archive.example.org/crawl/7ab2f65e/20260609213416/https://arcg.is/1zLCSC4" },
    "list": [
      { "datetime": "2026-06-09T21:34:16Z", "uri": "https://archive.example.org/crawl/5b865f64/20260609213416/https://arcg.is/1zLCSC4" },
      { "datetime": "2026-06-09T21:34:16Z", "uri": "https://archive.example.org/crawl/7ab2f65e/20260609213416/https://arcg.is/1zLCSC4" }
    ]
  }
}
```

### `GET /api/timegate/{url}` and `/api/timegate/{datetime}/{url}`

A `302` to the capture nearest the time in the `Accept-Datetime` header, or to the newest capture without one. Captures as near as each other go to the earlier one, then to the crawl id, so the same question gets the same answer.

```sh
curl -I -H 'Accept-Datetime: Mon, 01 Jun 2026 00:00:00 GMT' 'https://archive.example.org/api/timegate/https://arcg.is/1zLCSC4'
```

```
HTTP/1.1 302 Found
location: https://archive.example.org/crawl/5b865f64/20260609213416/https://arcg.is/1zLCSC4
vary: accept-datetime
link: <https://arcg.is/1zLCSC4>; rel="original", <https://archive.example.org/api/timemap/link/https://arcg.is/1zLCSC4>; rel="timemap"; type="application/link-format"
```

`Accept-Datetime` is an HTTP date in its usual form, `Mon, 01 Jun 2026 00:00:00 GMT`. Anything else, the two older HTTP date forms included, is a `400`.

The time can go in the path instead, before the URL, as Wayback-style digits: 4 to 14 of them in whole fields (`2026`, `202606`, `20260601`, … `20260601120000`), the rest filled from the start of that period. Digits past the 14th are dropped. This is the form the [web-archive.txt](#get-well-knownweb-archivetxt) `[replay]` template names, for clients that build an address rather than send a header.

```sh
curl -I 'http://localhost:9123/api/timegate/20260601/https://arcg.is/1zLCSC4'
```

```
HTTP/1.1 302 Found
location: http://localhost:9123/crawl/088ce6ca/20260609213416/https://arcg.is/1zLCSC4
link: <https://arcg.is/1zLCSC4>; rel="original", <http://localhost:9123/api/timemap/link/https://arcg.is/1zLCSC4>; rel="timemap"; type="application/link-format"
```

A first path segment of 1 to 17 digits followed by a `/` is read as the time, and one that isn't a date, such as `20261399` or `20265`, is a `400`. A time in the path wins: `Accept-Datetime` isn't read, and the answer has no `vary: accept-datetime`, since it doesn't depend on the header. Digits anywhere else are part of the URL, so `/api/timegate/2020/https://ex.test/2021?y=2020` asks about `https://ex.test/2021?y=2020` near 2020.

### Mementos

A memento is the capture's page in the reading room, `/crawl/{id}/{14-digit time}/{url}`. Replay happens in the browser, so what that address serves is the replay viewer, not the archived page itself. It is marked as a memento with two headers:

```
memento-datetime: Tue, 09 Jun 2026 21:34:16 GMT
link: <https://arcg.is/1zLCSC4>; rel="original", <https://archive.example.org/api/timegate/https://arcg.is/1zLCSC4>; rel="timegate", <https://archive.example.org/api/timemap/link/https://arcg.is/1zLCSC4>; rel="timemap"; type="application/link-format"
```

They are sent only when that crawl holds a capture of that URL at that exact second, since they claim one. A replay link with a shorter time (`/crawl/5b865f64/2026/…`) opens the capture nearest it and is not a memento, and neither is a collection's replay page.

A stored URL holding characters a URI can't (a space, non-ASCII, `"`, `<`, `>`, a `%` that starts no escape) is written into these links percent-encoded, and so is a `#` in the TimeGate and TimeMap links, whose paths hold the URL. Because matching is exact, following such a link does not find the capture again. Crawlers record URLs already encoded, so this is rare.

## `POST /api/mcp`

A [Model Context Protocol](https://modelcontextprotocol.io) endpoint, so an AI agent can use the archive as a set of tools. Each tool returns the same record as one of the routes on this page:

| Tool | Arguments | Same record as |
|---|---|---|
| `get_instance` | none | [`GET /api/`](#get-api) |
| `search` | `query`, `limit` (20 by default, at most 200) | [`GET /api/search`](#get-apisearch) |
| `list_collections` | none | [`GET /api/collections`](#get-apicollections) |
| `get_collection` | `id` | [`GET /api/collections/{id}`](#get-apicollectionsid) |
| `get_crawl` | `id` | [`GET /api/crawls/{id}`](#get-apicrawlsid) |
| `resolve_url` | `url`, `datetime`, `limit` (100 by default, at most 1000) | [`GET /api/resolve`](#get-apiresolve) |

It speaks MCP's streamable HTTP transport, statelessly: every request stands alone, so a client needs no session and can call a tool without an `initialize` first. To use it, give an MCP client the URL, `https://archive.example.org/api/mcp`, as an HTTP server; [Connecting an AI agent](/docs/guides/agents/) shows how for Claude Code and Codex. The tools only read, and what they return is what the public pages show.

A tool call is a JSON-RPC request:

```sh
curl https://archive.example.org/api/mcp \
  -H 'content-type: application/json' \
  -H 'accept: application/json, text/event-stream' \
  -H 'mcp-protocol-version: 2025-06-18' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"resolve_url","arguments":{"url":"https://www.usaid.gov/climate/adaptation"}}}'
```

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "content": [{ "type": "text", "text": "{\"captures\":[…],\"total\":1,…}" }],
    "structuredContent": {
      "captures": [
        {
          "collection": { "api_url": "https://archive.example.org/api/collections/usaid", "id": "usaid", "name": "usaid", "url": "https://archive.example.org/collection/usaid" },
          "crawl": { "api_url": "https://archive.example.org/api/crawls/d518387a", "id": "d518387a", "name": "20250116134331227-72f8f2ce-da7-0", "url": "https://archive.example.org/crawl/d518387a" },
          "replay_url": "https://archive.example.org/crawl/d518387a/20250116123516/https://www.usaid.gov/climate/adaptation",
          "status": 200,
          "timestamp": "2025-01-16T12:35:16Z",
          "title": "Climate Adaptation | Climate Change | U.S. Agency for International Development",
          "url": "https://www.usaid.gov/climate/adaptation"
        }
      ],
      "total": 1,
      "url": "https://www.usaid.gov/climate/adaptation"
    },
    "isError": false
  }
}
```

`structuredContent` is the record, and `content` holds the same record as JSON text, for clients that read only text. `tools/list` gives each tool's description, its input schema and the schema of what it returns.

- **A refusal is a tool error**, with `isError: true` and the route's own message as text: `crawl not found`, `collection not found`, `url is required`, `datetime is not a date`, or the over-long query message from `/api/search`. An internal failure says `internal error` and the reference the server logged the cause under.
- **It answers like the other reads.** It has the same [rate limits](#rate-limits) and [timeout](#timeouts). A request body over 64 KiB is refused with `413`. A `GET` is refused with `405`, since a stateless server has no stream to open.
- **It answers programs, not other sites' pages.** A `POST` carrying another site's `Origin`, which only a browser sends, is refused with `403`, as every `POST` to indice is, and no CORS headers are sent. An agent's HTTP client sends no `Origin`.
- **The log keeps nothing of what was asked.** The request log records `POST /api/mcp` and its status. The tool's name and its arguments, such as the words searched or the URL looked up, are in the request body, which is not logged. Setting `RUST_LOG` replaces indice's default filter, and at `rmcp=warn` or lower the MCP library logs parts of the request itself, with any control characters escaped so each event stays one line.
- **On a [private instance](/docs/guides/deploy/#keeping-an-instance-private)** the proxy asks for a login on every route, `/api/mcp` included, and an agent's HTTP client can't complete one, so agents can't reach it there.

## `GET /api/search`

Full-text search as JSON, using the same engine behind the [search page](/docs/guides/searching/).

**Query parameters**

| Param | Required | Description |
|-------|----------|-------------|
| `q` | yes | The query. Supports the full [search syntax](/docs/guides/searching/), including field filters like `site:example.com`, `year:2021`, `type:pdf`, `lang:en`, and `collection:<slug>`, so facets are expressed inside `q`. Capped at **2048 bytes**; a longer one gets `400` naming the limit. |
| `limit` | no | Max results to return. Default `20`, capped at `200`. |

```sh
curl 'http://127.0.0.1:8080/api/search?q=climate+site:example.com&limit=5'
```

**Response** (illustrative, abbreviated):

```json
{
  "total": 264,
  "capped": false,
  "results": [
    {
      "doc_type": "html",
      "url": "https://example.com/report",
      "domain": "example.com",
      "timestamp": "20250802185600",
      "title": "Climate report: annual summary",
      "crawl_id": "4eefdff3",
      "crawl_name": "example crawl",
      "collection": "example-collection",
      "snippet": "…an annual <mark>climate</mark> report…",
      "capture_count": 3,
      "status": 200,
      "replay_url": "http://127.0.0.1:8080/crawl/4eefdff3/20250802185600/https://example.com/report"
    }
  ],
  "facets": [
    { "field": "collection", "label": "Collection",
      "buckets": [ { "value": "example-collection", "count": 220 } ], "capped": false },
    { "field": "year", "label": "Year",
      "buckets": [ { "value": "2025", "count": 129 } ], "capped": false }
  ]
}
```

**Fields**

- `total`: number of matching documents; `capped` is `true` when that count is approximate (very large result sets).
- `results[]`: up to `limit` hits, each with: `doc_type` (media bucket, e.g. `html`, `pdf`, or `annotation` for a [note](/docs/guides/annotations/)), `url`, `domain`, `timestamp` (the capture time), `title`, `author` (set for annotation hits), `crawl_id` (8-char id) and `crawl_name`, `collection` (slug), `snippet` (a hit-highlighted excerpt, with `<mark>` around matches), `capture_count` (how many times this URL was captured, grouped into one result), `status` (the archived HTTP status), and `replay_url`, the address the search page links the result to: the capture in its crawl's replay, or for a note, its page in the collection's replay opened on the note. It is `null` for a URL replay can't open, such as one that isn't http(s), and for a crawl's own record (`doc_type` `collection`), which is not one capture.
- `facets[]`: facet groups, each `{ field, label, buckets: [{ value, count }], capped }`, matching the sidebar on the search page. A group lists its 50 busiest values at most, and `capped` is `true` when it has more.

## `GET /api/annotations`

The public read side of [annotations](/docs/guides/annotations/): the notes on one capture, or every note in a collection.

**Query parameters**

| Param | Required | Description |
|-------|----------|-------------|
| `collection` | yes | The collection slug. |
| `url` | no | A capture URL. Provide with `ts` to get the notes on that one capture; omit both for every note in the collection. |
| `ts` | no | The 14-digit capture timestamp. Must be given together with `url`. |

```sh
curl 'http://127.0.0.1:8080/api/annotations?collection=example-collection'
```

**Response** (abbreviated): `{ "can_annotate": false, "annotations": [ … ] }`, where each note carries its `id`, `author` (a [display name](/docs/guides/annotations/#authorship-and-privacy), never the login identity, since this endpoint is public), `created`/`modified`, the target `url` + `timestamp`, the `selector` (the quoted passage, for a passage note), and the note body as both `note_md` (Markdown) and `note_html` (sanitized). `can_annotate` reflects whether the current request is allowed to write.

Each note also carries `href`, the path of [its own page](#get-collectionidannotationskey).

Creating, editing, and deleting notes are management-gated write endpoints (`POST /api/annotations`, `POST /api/annotations/{id}`, `POST /api/annotations/{id}/delete`). See the [management write API](#management-write-api) below.

## `GET /collection/{id}/annotations/{key}`

One [note](/docs/guides/annotations/), at the URL that identifies it. `key` is the hex after `urn:indice:annotation:` in its `id`. Public, like the notes themselves.

With an `Accept` header that ranks `application/ld+json` or `application/json` above HTML, it answers with the note as a [W3C Web Annotation](https://www.w3.org/TR/annotation-model/), as `application/ld+json; profile="http://www.w3.org/ns/anno.jsonld"`. A browser gets a page showing the note, with the same JSON-LD in a `<script type="application/ld+json">`.

The JSON-LD is also at `/collection/{id}/annotations/{key}.jsonld`, whatever the request asks for, so it works as a plain link. The note's page links to it with `rel="alternate"`, in the page and in a `Link` header. Its `id` is still the URL without `.jsonld`.

```sh
curl -H 'Accept: application/ld+json' \
  'http://127.0.0.1:8080/collection/example-collection/annotations/3f9c0d2e8b7a41c6a5d0e9f8b7c6a5d4'
```

**Response** (abbreviated):

```json
{
  "@context": "http://www.w3.org/ns/anno.jsonld",
  "id": "http://127.0.0.1:8080/collection/example-collection/annotations/3f9c0d2e8b7a41c6a5d0e9f8b7c6a5d4",
  "type": "Annotation",
  "created": "2026-11-05T15:04:05Z",
  "creator": { "type": "Person", "name": "alice" },
  "body": { "type": "TextualBody", "format": "text/markdown", "value": "Worth reading." },
  "target": {
    "source": "https://example.org/",
    "selector": { "type": "TextQuoteSelector", "exact": "Example Domain" },
    "state": {
      "type": "TimeState",
      "sourceDate": "2026-01-01T00:00:00Z",
      "cached": "http://127.0.0.1:8080/collection/example-collection/20260101000000/https://example.org/"
    }
  }
}
```

`id` is built from the site's URL (`--site-url`), or on a workstation from `http://localhost:` and its port. On a server the JSON-LD is sent with `Access-Control-Allow-Origin: *`, so annotation tools on other sites can read it; a workstation sends no such header, so its notes stay private to the machine. `creator` is the author's display name only, never the login identity. A whole-page note has no `selector`. `state` says when the page was captured and where the archived copy replays. An unknown note, or a key that isn't one, is a 404. A note whose id indice didn't create (in a hand-edited `annotations.jsonl`, say) has no page of its own, and `/api/annotations` gives it no `href`.

## `GET /health`

A liveness check: returns `200 OK` with the body `ok`. Useful for container/orchestrator health probes.

## Timeouts

Routes that should answer quickly carry a 30-second budget and return `503` if they exceed it. The budget is a backstop: these routes answer in milliseconds, so a 503 here means something is wrong on the server.

Four kinds of request have no budget, because they have no sensible time bound: `GET /files/{id}` streams whole archives, the SSE progress stream follows a job that may run for hours, uploads are as slow as the link, and the Browsertrix and Archive-It browse endpoints wait on someone else's service.

## Rate limits

A server limits each client. A workstation doesn't.

- **Most routes** allow a burst of 100 requests per client, then 20 a second. Past that the answer is `429` with `Retry-After`. Across all clients, at most 256 of these requests are in flight at once, and beyond that the answer is an immediate `503` with `Retry-After`.
- **`GET /files/{id}`** isn't rate-limited, because one replay makes hundreds of ranged reads. Instead a client may hold 64 streams open at once, and 512 may be open in total. A stream stays open until its body has been read or dropped.
- **`/health`** is never limited.

A client is its IP address, and for IPv6 its /64. Behind a reverse proxy on the same machine or network, indice uses the rightmost `X-Forwarded-For` entry that isn't itself internal. The shipped Caddy stack sets that header. Curators and admins are exempt from the per-client limits, so a script that reads hard needs a roster entry.

The operator sees a refusal in the server log twice: once when it starts, naming the address and the limit, and once a minute later with how many requests were refused. indice does not log each refused request, so a flood of requests does not become a flood of log lines.

## Machine-readable replay endpoints

These serve ReplayWeb.page's in-browser player, and tooling can use them too. They answer on both the site and the replay origin; the player reads them from the replay origin:

- **`GET /files/{id}`**: the raw WACZ for a crawl, honoring HTTP `Range` requests (partial fetches). This is how replay reads archived resources without downloading the whole file. On a server it is sent with `Access-Control-Allow-Origin: *`, so another site's ReplayWeb.page can replay a public archive; a workstation sends no such header.
- **`GET /collection/{id}/replay/{version}.json`**: a multi-WACZ replay manifest for a collection (every member crawl), handed to wabac.js so cross-crawl links resolve. The version names the collection's members, so the address changes when one is added, removed or replaced and the browser reads the new list. Only the current version is served; the viewer gives its address, and any other is a 404.
- **`GET /collection/{id}/pages`**: the collection's page list and URL→capture resolution, scoped to the collection.
- **`GET /crawl/{id}/replay.json`** and **`GET /crawl/{id}/pages`**: the same for one crawl that Browsertrix wrote into several WACZs, listing every file of the crawl, so a page replays with the stylesheets and scripts stored in the crawl's other files.

See [How indice works](/docs/reference/how-it-works/) for how these fit together.

## Management write API

indice also carries write endpoints under `/api/` (add archives, create or edit collections, delete crawls, Browsertrix and Archive-It import), plus SSE progress streams. The workroom UI calls them. They are always mounted; who may call them is decided by [`Access`](/docs/guides/manage/), which is loopback trust on a workstation and a forward-auth proxy plus `users.yaml` on a server. An anonymous caller gets a `403`. Treat them as an implementation detail of that UI rather than a stable public API.
