# Index a multi-WACZ collection.json from the command line

## Intent

`indice index` should accept a published multi-WACZ package, such as Harvard LIL's EPA mirror at `https://data.source.coop/harvard-lil/epa-archive/collection.json`, and index every WACZ it lists, streamed by default or downloaded with `--download`, as any WACZ URL is today. Ed will stream the EPA mirror (14 WACZs, 225 GB) into app.indice.page, but the feature is general: any place that publishes a collection this way can be loaded with one command.

## The file

A JSON object in the shape of a multi-WACZ `datapackage.json`:

```json
{
  "profile": "multi-wacz-package",
  "title": "EPA Archive Mirror",
  "resources": [
    { "name": "archive.epa.gov-001.wacz",
      "path": "collection/archive.epa.gov/data/archive.epa.gov-001.wacz",
      "hash": "sha256:9394…", "bytes": 19034646249 }
  ]
}
```

Each `path` is relative to the JSON's own location (or absolute).

## Approaches

- **A. One crawl per listed WACZ, all in the `--collection` given** (chosen). The JSON expands into its WACZ locations, which are indexed in turn exactly as if they had been given on the command line. Each WACZ keeps its own record, size and replay, matching indice's rule that a crawl is one WACZ, and a rerun skips the WACZs already indexed, so an interrupted 225 GB ingest resumes where it stopped and a 15th WACZ added later is picked up alone.
- **B. One crawl for the whole package**, flattened as a nested multi-WACZ is (`index_nested`). Tidier in the crawl list, but a failure anywhere means indexing all of it again, and one crawl would replay 14 remote files. Rejected.

## Design

- **Recognised by its name**: a location (positional or from `--from-file`) whose path ends in `.json`, ignoring any query string, is read as a package. Everything else is handled as today. Easy to say: "give `index` a `.json` file or URL and it indexes every WACZ the file lists."
- **What is read**: the `resources` array, each entry's `path`. `profile`, `title`, `name`, `hash` and `bytes` are not required. A file with no `resources`, or an entry with no `path`, is an error naming the file, before anything is indexed.
- **Resolving paths**: each `path` is resolved against the JSON's location. For a URL, with URL resolution (`Url::join`), and the result must be `http(s)`: a remote JSON can't point `index` at a local file (`file:`, an absolute path). A remote JSON's WACZs on its own origin are fetched as the JSON was, since the operator chose that host; WACZs on any other host are fetched with `FetchPolicy::PublicOnly`, since the publisher chose them (decided after review). For a local JSON, against the file's directory, so a downloaded copy of a package indexes its local WACZs; what a local JSON lists is fetched unrestricted, as if typed, which is how to index a package listing WACZs on a private host other than its own. An absolute `http(s)` entry is kept as given.
- **Then as before**: the expanded locations go through the same loop as positional ones, with `--download`, `--force`, `--concurrency` and the skip-if-already-indexed rule unchanged. `--collection` stays required.
- **Fetching the JSON**: fetched once, with a size cap (a package listing is kilobytes; 16 MiB is ample), so a URL that streams forever can't fill memory.
- **Where it lives**: the parsing and resolving in `indice-lib` (it reads an archive format), called from the CLI's `index` command where it builds `locations`. CLI only.

## Non-goals

- The web UI and the management API. Accepting a package there raises the curator-chosen-URL questions `http_range::FetchPolicy` exists for, and is its own change.
- Checking `hash` or `bytes`. A streamed WACZ can't be hashed without reading all of it; verifying downloads against a source's checksums is #297.
- Taking the collection's name from `title`. `--collection` stays required, as for every `index`.

## Builder's calls

- The exact error wording, and where the expansion is logged ("collection.json lists 14 WACZs").
- No fuzz target: the JSON is parsed by serde and read only by the CLI, which an operator runs; tests cover the resolution rules (relative, absolute, `..`, a remote JSON pointing at `file:` or a local path, a local JSON).
- Docs: `--help` for `index`, the indexing guide, DESIGN.
