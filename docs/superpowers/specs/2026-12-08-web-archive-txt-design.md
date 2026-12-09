# web-archive.txt design (#328)

The fourth part of #329. An indice instance publishes a
[web-archive.txt](https://github.com/overbrowsing/web-archive.txt) descriptor at
`/.well-known/web-archive.txt`, following the
[v0.1 specification](https://github.com/overbrowsing/web-archive.txt/blob/main/specification/v0.1/specification.md).

## Intent

Let people and programs find out, from one well-known address, who runs an
instance, what it holds and how to query it, without scraping its pages. It
describes what #280 (JSON API), #281 (resolver) and #327 (Memento) already
provide, and #282 (MCP) and federation (#266) build on it.

## Goals

- Serve a descriptor that passes the spec's validator, built on each request
  from the instance's config and manifest, so it is never stale.
- Advertise it with `Link: </.well-known/web-archive.txt>; rel="service-desc"`.
- Give every new home a starter `config.yaml` that holds the descriptor's
  settings, including a generated archive id, and documents the rest of the
  file's settings.
- Let the TimeGate take its time in the path, `/api/timegate/{datetime}/{url}`,
  so the descriptor's Memento and replay templates have the `{url}` and
  `{datetime}` the spec asks for.

## Non-goals

- `[api.cdx]`: indice serves no CDX API, and the spec says to leave out what is
  not served.
- An MCP entry: v0.1 has no place for one. #282 can mention `/mcp` in a TOML
  comment or propose an `[api.mcp]` table upstream.
- `{collection}` in templates: indice's lookups are instance-wide.
- Registering the instance in the spec's registry.

## Anti-goals

- **No hidden claims.** Every value the descriptor publishes is either derived
  from the instance or written in `config.yaml`, where the operator sees and
  edits it. Nothing is a default buried in code.
- **indice never rewrites a file the operator wrote.** It creates
  `config.yaml` only when there is none.
- **No second lookup.** The path form of the TimeGate is the same lookup as the
  header form, so replay and Memento cannot disagree.

## The descriptor

TOML, served with `Content-Type: text/plain; charset=utf-8` and public CORS, as
the read-only API is. Every URL in it is absolute, built from the instance's
origin (`--site-url` on a server, `http://localhost:{port}` on a workstation).

| Spec key | Value |
|---|---|
| `version` | `"0.1"` |
| `last_updated` | the UTC date `config.yaml` or the manifest last changed, whichever is later (their file times) |
| `[archive] id` | `web_archive.id` |
| `[archive] name` | `site.name` (which defaults to "indice") |
| `[archive] website` | the origin |
| `[archive] email`, `established` | `web_archive.email`, `web_archive.established`, left out when unset |
| `[archive.organisation] name` | `web_archive.organisation.name`, else `site.name` |
| `[archive.organisation] type` | `web_archive.organisation.type` |
| `[archive.organisation] location`, `website` | from `web_archive.organisation`, left out when unset |
| `[archive.scope] crawl` | `web_archive.crawl` |
| `[archive.scope] authority` | `{ type = web_archive.authority }` |
| `[archive.scope] coverage` | the earliest and latest capture dates across the instance, `YYYY-MM-DD/YYYY-MM-DD`, from the manifest's `Wacz::capture_start` and `capture_end`; left out when any crawl lacks them (see below) |
| `[archive.scope] collections` | every collection, as `{ id, name, coverage }`, coverage from its member crawls' dates by the same rule. indice has no private collections; this is the list `/api/` gives. |
| `[api] documentation` | `https://indice.page/docs/reference/api/` |
| `[api] rate_limit` | `true` on a server, which rate-limits every client; left out on a workstation, whose limits are off (`access_is_local`) |
| `[api.memento] timemap` | `{ endpoint = "{origin}/api/timemap/link/{url}", access = "online" }` |
| `[api.memento] timegate` | `{ endpoint = "{origin}/api/timegate/{datetime}/{url}", access = "online" }` |
| `[replay] rewritten` | `"{origin}/api/timegate/{datetime}/{url}"` |

`archive.name` and `organisation.name` are plain strings, `name = "…"`, one of
the forms the spec's `schema.json` accepts (`namedEntity`). Its `nameObject`
needs a `text` key, so `{ en = "…" }` alone would fail the validator.

The TimeMap template has no `{datetime}`: a TimeMap lists every memento, so
there is no time to give it. The spec's text says Memento endpoints "MUST
support" `{datetime}`, but its schema does not require it there and its own
examples (both TimeMaps, the Norwegian TimeGate) leave it out, so it is read as
allowing the placeholder, not requiring it. (My call.)

### Coverage

A crawl's capture dates are in the manifest (`Wacz::capture_start`,
`capture_end`), so the descriptor never reads the index. They are optional:
crawls indexed before they were recorded lack them until reindexed. A range
taken over only the crawls that have them could be narrower than what the
instance holds, so a coverage (the instance's or a collection's) is left out
when any crawl it spans lacks dates. (My call: leaving a field out is allowed;
a narrower range is a false claim.)

The `[replay]` template and the TimeGate template are the same address: it
redirects to the nearest capture's replay page, which is what a replay
template names. The UK Government Web Archive does the same.

### When it is served

Only when `config.yaml` has a `web_archive:` section with `id`,
`organisation.type`, `crawl` and `authority` set. Otherwise
`/.well-known/web-archive.txt` is a `404`, no `Link` header is sent, and
`indice serve` prints one line at startup saying the descriptor is off and
giving a `web_archive:` section to paste into `config.yaml`, with a freshly
generated id.

Each value the spec's schema constrains is checked when `indice serve` starts,
and a wrong one stops it with an error naming the setting, as a wrong
`site.language` does (`SiteConfig::language`): `id` is 2 to 6 lowercase ASCII
letters or digits, `established` is four digits, `email` looks like an
address, and `organisation.website` is an `http` or `https` URL. The check is
for `serve` only, not `Config::load`, so other commands still run with a wrong
value. `established` is read whether YAML gives a number or a string
(`2026` or `"2026"`). The types, `crawl` and `authority` are free strings,
published as written: the spec's lists are "MAY include", not closed, and its
schema has no enum for them. (My call.)

### The `Link` header

Sent on the homepage and on `GET /api/`, the two places a program starts
reading an instance, when the descriptor is served. Not on every response,
which would add bytes to every asset and archive byte range.

## The starter `config.yaml`

`indice serve` writes `<home>/config.yaml` at startup when the home has none.
It never touches an existing file. A home it can't write to (a read-only
mount) gets a warning and indice carries on, with the descriptor off.

The file shows every setting indice has, commented out at its default with a
line on what it does, so an operator learns what can go in it without the docs.
The one live section is `web_archive:`:

```yaml
web_archive:
  id: k3x9q2            # generated for this archive; keep it once published
  organisation:
    type: community     # check: university, nonprofit, government, ...
    # name: …           # defaults to site.name
    # location: [GB]    # ISO 3166 country or region codes
    # website: https://…
  crawl: [selective]    # how it collects: selective, thematic, event, ...
  authority: voluntary  # the basis it collects under: voluntary, research, ...
  # email: archive@…
  # established: "2026"
```

The generated id is 6 random lowercase letters and digits. It is stored because
it has to be stable: an id that changed on each start would make the archive a
new one each time.

The starter sets every required value, so the descriptor is served from the
first start, guesses included. That holds for an existing home that never had
a `config.yaml` too: its first start after upgrading writes the starter and
publishes `organisation.type: community` before anyone has looked. Ed chose
this over leaving the guessed line commented out (descriptor off until set) or
writing the starter only into a home with no crawls: the guess sits in a file
the operator owns, and fixing it is one line. The startup log says the file was
written and names the values to check.

A home that already has a `config.yaml` without a `web_archive:` section is
left alone (the startup line above applies). Ed chose this over appending the
section, so the rule is one sentence: indice writes `config.yaml` only when
there isn't one.

## The TimeGate's path form

`/api/timegate/{datetime}/{url}` joins `/api/timegate/{url}`. The time comes
before the URL: after it, a URL's query string or a URL ending in digits would
swallow it.

- **Reading the path:** an all-digit first segment of 1 to 17 digits is a time,
  read as replay paths read one (`parse_replay_path`: up to 14 digits used,
  short ones pad as `/api/resolve`'s `datetime=` pads them). Anything else
  starts the URL. So `2020.example.org/` without a scheme would be read as a
  time; stored URLs carry a scheme, and replay paths have the same rule.
- **A time that isn't a date** (`20201399`) is a `400`, as a bad
  `Accept-Datetime` is.
- **Both a path time and a header:** the path wins.
- **The answer** is the one the header form gives: a `302` to the nearest
  capture's crawl replay page, with the same `Link` header, and the API's JSON
  `404` for a URL with no captures. Only the header form sends
  `Vary: accept-datetime`, since with the time in the path the address alone
  decides the answer.
- The handler only decides where the time comes from; the lookup and the
  response are `timegate_answer`'s.

Logging, CORS, robots and the language rules already cover `/api/timegate/`.
The `request` fuzz target already feeds that prefix; it gains seeds with a
path time, and its checks still apply (AGENTS.md: fuzz coverage for a new
request parser).

## Approaches considered

For the replay template, which the spec wants built from `{url}` and
`{datetime}`, while indice's replay address needs a crawl id:

- **The existing collection replay address**, `/collection/{collection}/{datetime}/{url}`.
  No new code, but a client holding only a URL and a time has to try each
  collection, and a miss is ReplayWeb.page's "not found" page, not a `404`.
- **A new route**, first `/web/{datetime}/{url}`, then `/api/replay/{datetime}/{url}`:
  a redirect to the nearest capture. Works from `{url}` and `{datetime}` alone,
  but is one more public route to log, fuzz and document.
- **The TimeGate with the time in the path**, chosen (Ed's suggestion). The
  same redirect with no new route family, and it gives the Memento TimeGate
  template the `{datetime}` the spec asks for.

For the required fields indice can't know (`archive.id`,
`organisation.type`):

- Defaults in code for everything: every instance publishes with no setup, but
  claims some things that aren't true, and every unconfigured instance shares
  one id.
- An `indice config init` command: nothing written unasked, but one more step.
- **A starter `config.yaml` written when the home has none**, chosen: the
  generated id is stored and stable, and the guesses sit where the operator
  sees and edits them.

## Docs

- API reference: the descriptor, and the TimeGate's path form under Memento.
- Configuration reference: `web_archive:` and the starter file.
- DESIGN: the descriptor, the starter config and the path form, citing tests.
- The security guide's logging line needs no change (`/api/timegate/` is
  already cut).

## CI

A test writes a descriptor for a fixture home to a file, and a CI job runs the
spec's validator (`bin/validator.js`, Node, no npm install) on it, from a clone
pinned to a commit. The validator also probes the endpoints over the network;
a probe that fails does not fail validation, so the job doesn't need a running
server.

## Left to the builder

- Producing the TOML: the `toml` crate or hand-written with escaping, as long
  as names with quotes or newlines come out valid.
- Where the starter file's text lives (a template string beside `Config`, say)
  and keeping it in step with `Config`'s fields; a test that every field
  appears in it would do that.
- How the CI job gets the file the validator reads.
- The random source for the id (`getrandom` is already in the lock file).
