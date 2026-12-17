//! `POST /api/mcp`: a [Model Context Protocol](https://modelcontextprotocol.io)
//! endpoint, so an AI agent can use the archive as a set of tools.
//!
//! Every tool returns a record `catalog` builds, the one its `/api/` route
//! sends, so a tool and its route cannot disagree. rmcp, the protocol's Rust
//! SDK, handles the JSON-RPC and the protocol versions; this module only
//! names the tools.
//!
//! Stateless: each POST stands alone, and the server keeps nothing per client
//! (the protocol's 2026-07-28 version has no sessions at all). It is mounted
//! among the reads, so it has their rate limits and timeout, the server-wide
//! CSRF guard, and on a workstation `loopback_only`.

use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{Implementation, ServerCapabilities};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};

use schemars::JsonSchema;
use serde::Deserialize;

use crate::collections::Manifest;

use super::catalog::{
    self, CaptureList, CollectionList, CollectionRecord, CrawlRecord, InstanceRecord, Refusal,
    SearchResults,
};
use super::AppState;

/// Where the endpoint is mounted.
pub(super) const PATH: &str = "/api/mcp";

/// The largest request body accepted. A real request carries a URL or a
/// query, both capped far below this.
const MAX_BODY: usize = 64 * 1024;

/// The tools, over the instance's state. rmcp makes one per request.
#[derive(Clone)]
pub(super) struct Mcp {
    state: Arc<AppState>,
    tool_router: ToolRouter<Self>,
    /// The request's id (`util::request_id`), read when rmcp builds this for
    /// the request: the id is a task-local, and rmcp runs the tools on tasks
    /// of its own, where it can't be read.
    reference: Option<String>,
}

/// The endpoint, ready to mount with `route_service`.
pub(super) fn service(state: Arc<AppState>) -> StreamableHttpService<Mcp, LocalSessionManager> {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_max_request_body_bytes(MAX_BODY)
        // rmcp accepts only loopback `Host`s by default, against DNS
        // rebinding. indice already answers that: a workstation's
        // `loopback_only` refuses a rebound `Host` on every route, and a
        // server never trusts `Host`, since a proxy may rewrite it. A second,
        // narrower list here would make this the one route that breaks behind
        // such a proxy.
        .disable_allowed_hosts();
    // Built once: each tool's description and schemas are the same for every
    // request, and a clone shares them.
    let tool_router = Mcp::tool_router();
    StreamableHttpService::new(
        move || {
            Ok(Mcp {
                state: state.clone(),
                tool_router: tool_router.clone(),
                reference: super::request_id(),
            })
        },
        Default::default(),
        config,
    )
}

// Each field's description is what an agent reads to fill it in, so it is
// one line of `#[schemars(description)]` rather than a doc comment, whose
// line breaks would reach the agent.
#[derive(Deserialize, JsonSchema)]
struct SearchArgs {
    #[schemars(
        description = "Words to find in the archived pages, in the search box's syntax: every \
                       word must match, OR for either, quotes for a phrase, -word to exclude, \
                       and field:value to narrow (for example site:example.org, year:2021 or \
                       collection:<id>)."
    )]
    query: String,
    #[schemars(description = "How many results to return: 20 when unset, at most 200.")]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct IdArgs {
    #[schemars(description = "The id, as a record's id field gives it.")]
    id: String,
}

#[derive(Deserialize, JsonSchema)]
struct ResolveArgs {
    #[schemars(description = "One exact URL, as it was captured.")]
    url: String,
    #[schemars(
        description = "Order the captures nearest this time, given as 4 to 14 digits \
                       (YYYYMMDDhhmmss) or an ISO 8601 date or time. Oldest first when unset."
    )]
    datetime: Option<String>,
    #[schemars(description = "How many captures to list: 100 when unset, at most 1000.")]
    limit: Option<usize>,
}

#[tool_router]
impl Mcp {
    /// The archive itself.
    #[tool(
        description = "Describe this web archive: its name, how many collections and crawls \
                       it holds, and the URLs of its JSON API. Start here."
    )]
    async fn get_instance(&self) -> Result<Json<InstanceRecord>, String> {
        let manifest = self.manifest()?;
        Ok(Json(catalog::instance(&self.state, &manifest)))
    }

    #[tool(
        description = "Search the full text of the archived pages. Returns the best matches, \
                       one per URL, with the crawl and collection each came from, a snippet, \
                       the replay_url that opens it in the archive, and facet counts. Takes \
                       words; to look up one exact URL, use resolve_url."
    )]
    async fn search(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<Json<SearchResults>, String> {
        catalog::search(&self.state, args.query, args.limit)
            .await
            .map(Json)
            .map_err(|r| self.refused(r))
    }

    #[tool(
        description = "List the archive's collections: each one's id, name, description and \
                       how many crawls and pages it holds. Use get_collection for one \
                       collection's crawls."
    )]
    async fn list_collections(&self) -> Result<Json<CollectionList>, String> {
        let manifest = self.manifest()?;
        Ok(Json(catalog::collection_list(&self.state, &manifest)))
    }

    #[tool(
        description = "One collection's record: its description, its finding aid, the sites \
                       its pages are on, and the crawls it holds, with their dates and ids for \
                       get_crawl."
    )]
    async fn get_collection(
        &self,
        Parameters(args): Parameters<IdArgs>,
    ) -> Result<Json<CollectionRecord>, String> {
        let manifest = self.manifest()?;
        catalog::collection(&self.state, &manifest, &args.id)
            .await
            .map_err(|e| self.failed(e))?
            .map(Json)
            .ok_or_else(|| catalog::COLLECTION_NOT_FOUND.to_string())
    }

    #[tool(
        description = "One crawl's record: where it came from (its provenance), when it was \
                       captured, its seed pages, its size and checksum, and where it replays."
    )]
    async fn get_crawl(
        &self,
        Parameters(args): Parameters<IdArgs>,
    ) -> Result<Json<CrawlRecord>, String> {
        let manifest = self.manifest()?;
        catalog::crawl(&self.state, &manifest, &args.id)
            .map(Json)
            .ok_or_else(|| catalog::CRAWL_NOT_FOUND.to_string())
    }

    #[tool(
        description = "Every capture this archive holds of one exact URL, across its crawls: \
                       when each was made, in which crawl, and the address that replays it. \
                       Takes a URL; to find pages by their words, use search."
    )]
    async fn resolve_url(
        &self,
        Parameters(args): Parameters<ResolveArgs>,
    ) -> Result<Json<CaptureList>, String> {
        catalog::resolve_captures(&self.state, args.url, args.datetime.as_deref(), args.limit)
            .await
            .map(Json)
            .map_err(|r| self.refused(r))
    }
}

impl Mcp {
    fn manifest(&self) -> Result<Manifest, String> {
        Manifest::open(&self.state.index_dir).map_err(|e| self.failed(e))
    }

    /// A catalog refusal, as a tool error in the route's own words.
    fn refused(&self, refusal: Refusal) -> String {
        match refusal {
            Refusal::Bad(message) => message,
            Refusal::Failed(e) => self.failed(e),
        }
    }

    /// An internal failure, as a tool error. As `api_failure`, the cause goes
    /// to the log under the request's id and the answer quotes only the id,
    /// since the cause can name the server's directories
    /// (`an_internal_failure_quotes_its_reference`).
    fn failed(&self, e: anyhow::Error) -> String {
        tracing::error!("{e:#}");
        match &self.reference {
            Some(id) => format!("internal error (reference {id})"),
            None => "internal error".to_string(),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Mcp {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        rmcp::model::ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("indice", env!("CARGO_PKG_VERSION")))
            .with_instructions(format!(
                "{} is a web archive served by indice. Its tools search the archived \
                 pages' text, describe its collections and crawls, and list the captures \
                 of a URL, returning the same records as its JSON API.",
                self.state.site.name
            ))
    }
}

/// What anyone can POST to `/api/mcp`, for the `mcp` fuzz target
/// (`crate::fuzz::mcp`): `body` goes to the endpoint as a request body, over
/// a home holding one crawl, built once per process. Beyond not panicking,
/// nothing a client sends may make it fail: not a 5xx, and not a tool's
/// internal error, which rmcp answers as a 200 whose result is an error. The
/// target itself checks the log the request writes.
pub(crate) fn fuzz_mcp(body: &[u8]) {
    use std::sync::OnceLock;
    use tower::ServiceExt;

    static APP: OnceLock<(tokio::runtime::Runtime, axum::Router, tempfile::TempDir)> =
        OnceLock::new();
    let (runtime, app, _home) = APP.get_or_init(|| {
        let home = tempfile::TempDir::new().expect("temp home for the fuzz server");
        let wacz = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/a.wacz");
        crate::index::index_path(std::path::Path::new(wacz), home.path(), None, "Fuzz")
            .expect("index the fuzz crawl");
        std::fs::write(
            home.path().join("users.yaml"),
            "users:\n  - id: curator@x.test\n    role: curator\n",
        )
        .expect("fuzz roster");
        let mut config =
            super::ServerConfig::new(super::Access::proxy("x-forwarded-email", "fuzz-secret"));
        config
            .set_site_url("http://indice.test")
            .expect("fuzz site url");
        config.replay_origin =
            Some(super::ReplayOrigin::parse("http://replay.indice.test").expect("replay origin"));
        let app = super::router(home.path(), config).expect("fuzz router");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("fuzz runtime");
        (runtime, app, home)
    });
    let req = axum::http::Request::post(PATH)
        .header("host", "indice.test")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18")
        .body(axum::body::Body::from(body.to_vec()))
        .expect("fuzz request");
    let (status, answer) = runtime.block_on(async {
        let resp = app.clone().oneshot(req).await.expect("infallible");
        let status = resp.status();
        let answer = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap_or_default();
        (status, answer)
    });
    assert!(!status.is_server_error(), "{status} for {body:?}");
    if let Ok(answer) = serde_json::from_slice::<serde_json::Value>(&answer) {
        let result = &answer["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or("");
        assert!(
            !(result["isError"] == true && text.starts_with("internal error")),
            "{text} for {body:?}"
        );
    }
}
