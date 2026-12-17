pub mod analytics;
pub mod annotations;
pub mod archiveit;
pub mod browsertrix;
pub mod collections;
pub mod config;
pub mod describe;
pub mod events;
mod fsio;
#[doc(hidden)]
pub mod fuzz;
pub mod http_body;
pub mod http_range;
pub mod i18n;
pub mod identity;
pub mod index;
pub mod llm;
pub mod markdown;
pub mod multi_wacz;
pub mod pdf;
pub mod search;
pub mod server;
mod thumbnail;
mod timestamp;
pub mod views;
pub mod wacz;
pub mod wacz_build;
pub mod warc;

/// What the `indice` binary's default log filter adds to its level, one
/// `target=level` directive each, for a binary or test that wants the log the
/// binary writes. `RUST_LOG` replaces the whole filter, these included.
pub const LOG_DIRECTIVES: &[&str] = &[
    // html5ever logs HTML quirks like "foster parenting not implemented"
    // through the tracing-log bridge while parsing archived pages for text
    // and images. It recovers, so the lines are pure noise (and stomp the
    // progress bar).
    "html5ever=off",
    // ureq's own debug chatter (TCP/resolver/proto, with redacted paths)
    // buries the per-request logs under `-v`; keep only its warnings.
    "ureq=info",
    "ureq_proto=info",
    // Tantivy logs internal bookkeeping at INFO ("Meta file … was modified",
    // "committing", "garbage collect") on any command that opens the index
    // (e.g. `stats`). Keep only warnings.
    "tantivy=warn",
    // rmcp, behind `/api/mcp`, writes what a client sent into its own events:
    // the JSON-RPC `id`, which may be any string, newlines included, at DEBUG
    // and at WARN when a call fails, and the client's description of itself
    // at INFO. That would put a stranger's text, and lines they forge, into
    // the log. Its ERROR events are about its own transport, so keep only
    // those (`tool_arguments_stay_out_of_the_log`).
    "rmcp=error",
];
