---
title: Connecting an AI agent
description: Add an archive's MCP endpoint to Claude Code or Codex, and what an agent can do with it.
---

Every public indice instance serves a [Model Context Protocol](https://modelcontextprotocol.io) endpoint at `/api/mcp`. An agent connected to it can search the archive, list its collections and crawls, and find the captures of a URL, then hand you links to replay what it found. The examples here use the demo at `https://app.indice.page`; for another archive, put its address in place of `app.indice.page`.

The endpoint takes no login and only reads. Its tools return the same records as the [JSON API](/docs/reference/api/), and the [reference](/docs/reference/api/#post-apimcp) has the details.

## Claude Code

Add the archive as an HTTP server:

```sh
claude mcp add --transport http indice https://app.indice.page/api/mcp
```

`indice` is the name the agent will know the server by; to connect more than one archive, give each its own name. By default the server is added for the current project only (`--scope local`). `--scope user` adds it for every project, and `--scope project` writes it to the project's `.mcp.json`, so everyone working in the repository gets it:

```json
{
  "mcpServers": {
    "indice": {
      "type": "http",
      "url": "https://app.indice.page/api/mcp"
    }
  }
}
```

`claude mcp list` shows whether it connects, and `/mcp` inside a session lists its tools. `claude mcp remove indice` takes it out again.

## Codex

Add a table to `~/.codex/config.toml`:

```toml
[mcp_servers.indice]
url = "https://app.indice.page/api/mcp"
```

`codex mcp list` shows the configured servers, and `/mcp` inside a session shows the ones that are active.

## Other agents

Any MCP client that speaks the streamable HTTP transport can connect: give it `https://app.indice.page/api/mcp` as the server URL, with no authentication. In claude.ai, that means adding it as a custom connector with no sign-in. The endpoint is stateless, so it needs no session and keeps none.

## What to ask

The agent has six tools:

- `get_instance`: the archive's name and how many collections and crawls it holds.
- `search`: full-text search, with the same [query syntax](/docs/guides/searching/) as the search box.
- `list_collections` and `get_collection`: the collections, with their descriptions, finding aids and crawls.
- `get_crawl`: one crawl, with its provenance.
- `resolve_url`: the captures of one exact URL, nearest a date if you give one.

Each record carries the URLs of its pages in the archive, so an answer can link to the capture it is based on. Questions like these work well:

- "What collections does the indice archive have, and what is each about?"
- "Search the archive for pages about climate adaptation and give me links to the captures."
- "Was https://www.usaid.gov/ captured, and how close to 20 January 2025?"

## Limits

- **The tools only read.** An agent can't change a description, add a crawl or see anything the public pages don't show.
- **It counts as reading the site.** Tool calls share the [rate limits](/docs/reference/api/#rate-limits) of the other reads, so an agent searching in a tight loop will be slowed like any other client.
- **A private instance can't be reached.** On an instance [kept private](/docs/guides/deploy/#keeping-an-instance-private), the proxy asks for a login on every route, `/api/mcp` included, and an agent can't complete one.
- **What you ask isn't logged.** The server's request log records `POST /api/mcp` and its status, not the tool, the query or the URL.

## Checking by hand

To see what the endpoint offers without an agent, ask it for its tools:

```sh
curl https://app.indice.page/api/mcp \
  -H 'content-type: application/json' \
  -H 'accept: application/json, text/event-stream' \
  -H 'mcp-protocol-version: 2025-06-18' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

The reply lists each tool with its description and the schemas of what it takes and returns.
