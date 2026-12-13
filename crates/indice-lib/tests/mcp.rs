//! Integration tests for the MCP endpoint at `/api/mcp`: its tools return the
//! same records as the `/api/` routes, and it answers like the other reads.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use indice_lib::server::{Access, ReplayOrigin, ServerConfig};
use serde_json::{json, Value};
use tower::ServiceExt; // for `oneshot`

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const SECRET: &str = "test-secret-not-sent";

/// A server's config, as `tests/web_archive.rs` builds it.
fn public_config() -> ServerConfig {
    let mut config = ServerConfig::new(Access::proxy("X-Forwarded-Email", SECRET));
    config.set_site_url("http://indice.test").unwrap();
    config.replay_origin = Some(ReplayOrigin::parse("http://replay.indice.test").unwrap());
    config
}

fn public_router(home: &Path) -> axum::Router {
    indice_lib::server::router(home, public_config()).unwrap()
}

fn workstation_router(home: &Path) -> axum::Router {
    let config = ServerConfig::new(Access::local("127.0.0.1:8080".parse().unwrap()).unwrap());
    indice_lib::server::router(home, config).unwrap()
}

/// A home holding `a.wacz` in "Test Collection", with a roster so it can be
/// served over the network.
fn home() -> tempfile::TempDir {
    let tmp = tempfile::TempDir::new().unwrap();
    let a = Path::new(FIXTURES).join("a.wacz");
    indice_lib::index::index_path(&a, tmp.path(), None, "Test Collection").unwrap();
    std::fs::write(
        tmp.path().join("users.yaml"),
        "users:\n  - id: curator@x.edu\n    role: curator\n",
    )
    .unwrap();
    tmp
}

/// A JSON-RPC request to `/api/mcp`, with the headers an MCP client sends.
/// `Host` too, as every HTTP/1.1 client sends it: rmcp refuses a request
/// without one, which only an in-process test can make.
fn rpc(method: &str, params: Value) -> Request<Body> {
    rpc_body(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string())
}

fn rpc_body(body: String) -> Request<Body> {
    Request::post("/api/mcp")
        .header("host", "indice.test")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18")
        .body(Body::from(body))
        .unwrap()
}

/// Send `req` and read the answer as its status and JSON body (`Null` when
/// the body isn't JSON).
async fn send(app: axum::Router, req: Request<Body>) -> (StatusCode, Value) {
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Call `method` and return its JSON-RPC `result`, failing on anything else.
async fn mcp(app: axum::Router, method: &str, params: Value) -> Value {
    let (status, body) = send(app, rpc(method, params)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("error").is_none(), "{body}");
    body["result"].clone()
}

async fn call_tool(app: axum::Router, name: &str, args: Value) -> Value {
    mcp(app, "tools/call", json!({"name": name, "arguments": args})).await
}

async fn get_json(app: axum::Router, uri: &str) -> Value {
    let req = Request::get(uri).body(Body::empty()).unwrap();
    let (status, body) = send(app, req).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    body
}

/// Every log line any test in this file writes, as `indice -v` would.
fn log() -> &'static Arc<Mutex<Vec<u8>>> {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let sink = buf.clone();
        // The filter `indice -v` uses.
        let filter = indice_lib::LOG_DIRECTIVES
            .iter()
            .fold(tracing_subscriber::EnvFilter::new("debug"), |f, d| {
                f.add_directive(d.parse().unwrap())
            });
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_env_filter(filter)
            .with_writer(move || Sink(sink.clone()))
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        buf
    })
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn tool_names(list: &Value) -> Vec<String> {
    let mut names: Vec<String> = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn tools_list_names_the_tools() {
    let tmp = home();
    let list = mcp(public_router(tmp.path()), "tools/list", json!({})).await;
    assert_eq!(
        tool_names(&list),
        [
            "get_collection",
            "get_crawl",
            "get_instance",
            "list_collections",
            "resolve_url",
            "search"
        ]
    );
    for tool in list["tools"].as_array().unwrap() {
        assert!(tool["inputSchema"].is_object(), "{tool}");
    }
}

#[tokio::test]
async fn a_tool_call_needs_no_handshake() {
    let tmp = home();
    let result = call_tool(public_router(tmp.path()), "get_instance", json!({})).await;
    assert_ne!(result["isError"], true, "{result}");
}

#[tokio::test]
async fn get_instance_is_the_instance_record() {
    let tmp = home();
    let result = call_tool(public_router(tmp.path()), "get_instance", json!({})).await;
    let route = get_json(public_router(tmp.path()), "/api/").await;
    assert_eq!(result["structuredContent"], route);
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, route);
}

#[tokio::test]
async fn the_2026_protocol_is_answered_too() {
    let tmp = home();
    let body = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {
            "name": "get_instance", "arguments": {},
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1.0"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    let req = Request::post("/api/mcp")
        .header("host", "indice.test")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "get_instance")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (status, body) = send(public_router(tmp.path()), req).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["result"]["structuredContent"].is_object(), "{body}");
}

#[tokio::test]
async fn the_api_index_lists_mcp() {
    let tmp = home();
    let api = get_json(public_router(tmp.path()), "/api/").await;
    assert!(
        api["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("mcp")),
        "{api}"
    );
    assert_eq!(api["endpoints"]["mcp"], "http://indice.test/api/mcp");
}

/// A server never trusts `Host` (a proxy may rewrite it), so rmcp's own check
/// is off and any `Host` is answered.
#[tokio::test]
async fn a_server_answers_whatever_the_host() {
    let tmp = home();
    let mut req = rpc("tools/list", json!({}));
    req.headers_mut()
        .insert("host", "internal-name:8080".parse().unwrap());
    let (status, body) = send(public_router(tmp.path()), req).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A workstation refuses a rebound `Host` on `/api/mcp` exactly as it does on
/// every other route (`loopback_only`).
#[tokio::test]
async fn a_workstation_refuses_a_rebound_host() {
    let tmp = home();
    let mut req = rpc("tools/list", json!({}));
    req.headers_mut()
        .insert("host", "evil.example".parse().unwrap());
    let (status, _) = send(workstation_router(tmp.path()), req).await;
    let other = Request::get("/api/")
        .header("host", "evil.example")
        .body(Body::empty())
        .unwrap();
    let (expected, _) = send(workstation_router(tmp.path()), other).await;
    assert_ne!(expected, StatusCode::OK);
    assert_eq!(status, expected);
}

/// The server-wide CSRF guard stays in front: a browser page on another site
/// can't post to it, while an agent's client, which sends no `Origin`, can.
#[tokio::test]
async fn a_cross_site_post_is_refused() {
    let tmp = home();
    let mut req = rpc("tools/list", json!({}));
    req.headers_mut()
        .insert("origin", "https://other.example".parse().unwrap());
    let (status, _) = send(public_router(tmp.path()), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(public_router(tmp.path()), rpc("tools/list", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_large_body_is_refused() {
    let tmp = home();
    let padding = "a".repeat(65 * 1024);
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"pad": padding}
    });
    let resp = public_router(tmp.path())
        .oneshot(rpc_body(body.to_string()))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

/// indice has no read gate of its own: whether a proxy vouched for someone
/// changes nothing a tool answers.
#[tokio::test]
async fn identity_headers_change_nothing() {
    let tmp = home();
    let anonymous = call_tool(public_router(tmp.path()), "get_instance", json!({})).await;
    let mut req = rpc(
        "tools/call",
        json!({"name": "get_instance", "arguments": {}}),
    );
    req.headers_mut()
        .insert("x-forwarded-email", "curator@x.edu".parse().unwrap());
    req.headers_mut()
        .insert("x-indice-auth-secret", SECRET.parse().unwrap());
    let (status, signed_in) = send(public_router(tmp.path()), req).await;
    assert_eq!(status, StatusCode::OK, "{signed_in}");
    assert_eq!(signed_in["result"], anonymous);
}

/// A stateless server has no stream to open, so a `GET` is never a tool call.
#[tokio::test]
async fn get_is_not_a_tool_call() {
    let tmp = home();
    let req = Request::get("/api/mcp")
        .header("host", "indice.test")
        .header("accept", "text/event-stream")
        .body(Body::empty())
        .unwrap();
    let (status, _) = send(public_router(tmp.path()), req).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

/// What an agent asks is in the request body, which the log never keeps:
/// not indice's request log, and not rmcp's own events, at DEBUG under the
/// filter `indice -v` ships with. That includes the JSON-RPC `id`, which a
/// client may make any string, and the names of a tool or method that don't
/// exist, which rmcp answers with a protocol error and logs.
#[tokio::test]
async fn tool_arguments_stay_out_of_the_log() {
    let log = log();
    let tmp = home();
    let marker = "zz-secret-marker-zz";
    let id = format!("{marker}\nFORGED LINE");
    let bodies = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": "get_instance", "arguments": {"marker": marker}}}),
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": "get_instance", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": marker, "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": id, "method": marker, "params": {}}),
    ];
    for body in bodies {
        let _ = send(public_router(tmp.path()), rpc_body(body.to_string())).await;
    }
    let written = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert!(!written.contains(marker), "{written}");
    assert!(!written.contains("FORGED LINE"), "{written}");
}

/// The crawl indexed from `a.wacz`, and one of its pages.
async fn a_crawl_and_page(home: &Path) -> (String, String) {
    let manifest = indice_lib::collections::Manifest::open(&home.join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let crawl = get_json(public_router(home), &format!("/api/crawls/{id}")).await;
    let page = crawl["seed_pages"][0]["url"]
        .as_str()
        .expect("a.wacz has a page")
        .to_string();
    (id, page)
}

/// `s` with every byte outside the unreserved set percent-encoded.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn each_tool_matches_its_route() {
    let tmp = home();
    let (id, page) = a_crawl_and_page(tmp.path()).await;
    let pairs = [
        (
            "search",
            json!({"query": "example"}),
            "/api/search?q=example".to_string(),
        ),
        (
            "list_collections",
            json!({}),
            "/api/collections".to_string(),
        ),
        (
            "get_collection",
            json!({"id": "test-collection"}),
            "/api/collections/test-collection".to_string(),
        ),
        ("get_crawl", json!({"id": id}), format!("/api/crawls/{id}")),
        (
            "resolve_url",
            json!({"url": page}),
            format!("/api/resolve?url={}", encode(&page)),
        ),
    ];
    for (tool, args, uri) in pairs {
        let result = call_tool(public_router(tmp.path()), tool, args).await;
        let route = get_json(public_router(tmp.path()), &uri).await;
        assert_eq!(result["structuredContent"], route, "{tool}");
    }
    // The page resolves to at least one capture, so the comparison above
    // compared something.
    let resolved = call_tool(
        public_router(tmp.path()),
        "resolve_url",
        json!({"url": page}),
    )
    .await;
    assert!(resolved["structuredContent"]["total"].as_u64().unwrap() >= 1);
}

#[tokio::test]
async fn limits_are_the_routes() {
    let tmp = home();
    let result = call_tool(
        public_router(tmp.path()),
        "search",
        json!({"query": "example", "limit": 1000}),
    )
    .await;
    let route = get_json(
        public_router(tmp.path()),
        "/api/search?q=example&limit=1000",
    )
    .await;
    assert_eq!(result["structuredContent"], route);
}

/// What a route refuses, its tool refuses with the same words, as a tool
/// error the agent can read rather than a protocol error.
#[tokio::test]
async fn refusals_are_tool_errors() {
    let tmp = home();
    let long = "a".repeat(2049);
    let cases = [
        (
            "get_crawl",
            json!({"id": "nope"}),
            "crawl not found".to_string(),
        ),
        (
            "get_collection",
            json!({"id": "nope"}),
            "collection not found".to_string(),
        ),
        (
            "resolve_url",
            json!({"url": "x", "datetime": "soon"}),
            "datetime is not a date".to_string(),
        ),
        (
            "resolve_url",
            json!({"url": ""}),
            "url is required".to_string(),
        ),
    ];
    for (tool, args, message) in cases {
        let result = call_tool(public_router(tmp.path()), tool, args.clone()).await;
        assert_eq!(result["isError"], true, "{tool} {args}: {result}");
        assert_eq!(result["content"][0]["text"], message, "{tool} {args}");
    }
    // An over-long query, in the words `/api/search` uses.
    let req = Request::get(format!("/api/search?q={long}"))
        .body(Body::empty())
        .unwrap();
    let resp = public_router(tmp.path()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let words = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let result = call_tool(public_router(tmp.path()), "search", json!({"query": long})).await;
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(
        result["content"][0]["text"],
        String::from_utf8(words.to_vec()).unwrap()
    );
    // A query that parses but the index cannot run (`UnsearchableQuery`) is
    // the reader's to change, in the route's words, not an internal error.
    let req = Request::get("/api/search?q=title%3A*")
        .body(Body::empty())
        .unwrap();
    let resp = public_router(tmp.path()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let words = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let result = call_tool(
        public_router(tmp.path()),
        "search",
        json!({"query": "title:*"}),
    )
    .await;
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(
        result["content"][0]["text"],
        String::from_utf8(words.to_vec()).unwrap()
    );
}

/// Every key a tool's record has is in the output schema it publishes, and
/// every key the schema requires is there, all the way down. Catches a field
/// `serde` and `schemars` see differently without a validator crate.
#[tokio::test]
async fn every_tool_output_matches_its_schema() {
    let tmp = home();
    let (id, page) = a_crawl_and_page(tmp.path()).await;
    let list = mcp(public_router(tmp.path()), "tools/list", json!({})).await;
    let calls = [
        ("get_instance", json!({})),
        ("search", json!({"query": "example"})),
        ("list_collections", json!({})),
        ("get_collection", json!({"id": "test-collection"})),
        ("get_crawl", json!({"id": id})),
        ("resolve_url", json!({"url": page})),
    ];
    for (tool, args) in calls {
        let schema = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == tool)
            .unwrap()["outputSchema"]
            .clone();
        assert!(schema.is_object(), "{tool} has no output schema");
        let result = call_tool(public_router(tmp.path()), tool, args).await;
        conforms(&schema, &schema, &result["structuredContent"], tool);
    }
}

/// Check `value` against `schema` (within `root`, for `$ref`s): its keys,
/// required keys, and the same for nested objects and array items.
fn conforms(root: &Value, schema: &Value, value: &Value, at: &str) {
    let schema = resolve_ref(root, schema);
    for key in ["anyOf", "oneOf"] {
        if let Some(options) = schema[key].as_array() {
            // A nullable or enum-like field: some option must fit, and null
            // fits a nullable one.
            if value.is_null() {
                return;
            }
            let fits = options
                .iter()
                .filter(|o| resolve_ref(root, o)["type"] != "null")
                .any(|o| std::panic::catch_unwind(|| conforms(root, o, value, at)).is_ok());
            assert!(fits, "{at}: {value} fits none of {schema}");
            return;
        }
    }
    match value {
        Value::Object(map) => {
            let props = schema["properties"].as_object();
            if let Some(props) = props {
                for (k, v) in map {
                    let sub = props
                        .get(k)
                        .unwrap_or_else(|| panic!("{at}.{k} is not in the schema"));
                    conforms(root, sub, v, &format!("{at}.{k}"));
                }
            } else if let Some(extra) = schema.get("additionalProperties") {
                for (k, v) in map {
                    conforms(root, extra, v, &format!("{at}.{k}"));
                }
            }
            for req in schema["required"].as_array().into_iter().flatten() {
                let req = req.as_str().unwrap();
                assert!(map.contains_key(req), "{at}.{req} is required but absent");
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                conforms(root, &schema["items"], v, &format!("{at}[{i}]"));
            }
        }
        _ => {}
    }
}

fn resolve_ref<'a>(root: &'a Value, schema: &'a Value) -> &'a Value {
    match schema["$ref"].as_str() {
        Some(r) => {
            let path = r.trim_start_matches("#/");
            path.split('/').fold(root, |v, part| &v[part])
        }
        None => schema,
    }
}

#[tokio::test]
async fn resolve_url_matches_the_route_for_odd_urls() {
    let tmp = home();
    for url in [
        "http://example.com/a?b=1#c",
        "http://例え.jp/ü",
        "http://example.com/trailing ",
    ] {
        let result = call_tool(
            public_router(tmp.path()),
            "resolve_url",
            json!({"url": url}),
        )
        .await;
        let route = get_json(
            public_router(tmp.path()),
            &format!("/api/resolve?url={}", encode(url)),
        )
        .await;
        assert_eq!(result["structuredContent"], route, "{url}");
    }
}

/// A failure on the server is a tool error naming the request's reference,
/// as `/api/` quotes it, so the agent has something to report that the
/// operator can find in the log.
#[tokio::test]
async fn an_internal_failure_quotes_its_reference() {
    let tmp = home();
    let app = public_router(tmp.path());
    std::fs::write(tmp.path().join("index").join("waczs.json"), "not json").unwrap();
    let result = call_tool(app, "get_instance", json!({})).await;
    assert_eq!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    let id = text
        .strip_prefix("internal error (reference ")
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or_else(|| panic!("no reference in {text:?}"));
    assert!(
        id.len() == 16 && id.chars().all(|c| c.is_ascii_hexdigit()),
        "{text:?}"
    );
    assert!(!text.contains(&tmp.path().to_string_lossy().to_string()));
}
