use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use indice_lib::http_range::{without_secrets, FetchPolicy};
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::fmt::{
    format::{DefaultFields, Format, FormatEvent, Writer},
    FmtContext, FormatFields,
};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::EnvFilter;

mod pdf_child;

// Wraps the default log format so that WARN and ERROR lines are highlighted in
// bold color across the entire line, not just the level label.
#[derive(Default)]
struct ColorLineFormat(Format);

impl<S, N> FormatEvent<S, N> for ColorLineFormat
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> tracing_subscriber::fmt::FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        let level = *event.metadata().level();
        let color = if writer.has_ansi_escapes() {
            match level {
                tracing::Level::ERROR => Some("\x1b[1;31m"),
                tracing::Level::WARN => Some("\x1b[1;33m"),
                _ => None,
            }
        } else {
            None
        };

        let Some(start) = color else {
            return self.0.format_event(ctx, writer, event);
        };

        let mut buf = String::new();
        self.0.format_event(ctx, Writer::new(&mut buf), event)?;
        let line = buf.trim_end_matches('\n');
        writeln!(writer, "{start}{line}\x1b[0m")
    }
}

// Formats a span's or an event's fields as the default does, then escapes
// every control character in them, so no field can split a log line (forging
// the next one) or reach the operator's terminal as an escape. Client text
// can reach a field: rmcp writes a JSON-RPC id into its events, and
// `RUST_LOG` can let them through (`log_fields_hold_no_control_characters`).
// The fields are formatted without color, since its escapes would be escaped.
#[derive(Default)]
struct EscapedFields(DefaultFields);

impl<'writer> FormatFields<'writer> for EscapedFields {
    fn format_fields<R: RecordFields>(
        &self,
        mut writer: Writer<'writer>,
        fields: R,
    ) -> std::fmt::Result {
        let mut buf = String::new();
        self.0.format_fields(Writer::new(&mut buf), fields)?;
        for c in buf.chars() {
            if c.is_control() {
                write!(writer, "{}", c.escape_default())?;
            } else {
                write!(writer, "{c}")?;
            }
        }
        Ok(())
    }
}

#[derive(Parser)]
#[command(name = "indice", about = "Web archive player", version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Extract one PDF's text: the PDF on stdin, the text on stdout. Run by
    /// indice itself, in a child process with limits; see `pdf_child`.
    #[command(name = "extract-pdf", hide = true)]
    ExtractPdf {
        /// The most text to write, in bytes.
        #[arg(long)]
        max_text: usize,
        /// The most memory to use, in bytes (Linux only).
        #[arg(long)]
        memory: Option<u64>,
    },
    /// Index one or more WACZ files or http(s) URLs into a collection.
    Index {
        /// WACZ files or http(s) URLs to index. A local WACZ may live anywhere;
        /// it's filed into <home>/archive/<collection-slug>/. For several, glob
        /// it. A multi-WACZ collection.json (any file or URL ending in .json)
        /// indexes every WACZ it lists, one crawl each. Provide at least one
        /// here or via --from-file.
        paths: Vec<String>,

        /// Read more WACZ files/URLs from a text file, one per line (blank lines
        /// and lines starting with `#` are ignored). Use `-` to read from stdin.
        #[arg(short = 'f', long = "from-file", value_name = "FILE")]
        from_file: Option<String>,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,

        /// WACZ display name (defaults to the WACZ title or filename).
        #[arg(long)]
        name: Option<String>,

        /// The collection these WACZ(s) belong to (created if new). Required —
        /// every crawl belongs to a collection.
        #[arg(long)]
        collection: Option<String>,

        /// Download a remote WACZ into <home>/archive and index it as a local
        /// file (durable copy, whole-file fixity, offline replay) instead of
        /// streaming it in place. No effect on local sources.
        #[arg(long)]
        download: bool,

        /// Re-index sources that are already indexed in the collection. By
        /// default they're skipped, so a large ingest can be safely re-run to
        /// resume where an interrupted run left off.
        #[arg(long)]
        force: bool,

        /// Number of records to fetch concurrently while CDX-guided (streaming)
        /// indexing. Default: 4 for remote URLs (gentle on the host; raise it,
        /// e.g. 16, for object stores like S3), CPU count for local files.
        /// Capped at 64 per host as a proactive politeness ceiling.
        #[arg(long, value_name = "N")]
        concurrency: Option<usize>,

        /// Skip the automatic post-ingest compaction. By default, if indexing
        /// leaves the search index fragmented into many segments (which slows
        /// every query), indice compacts it for you; pass this to skip that and
        /// run `indice optimize` yourself later.
        #[arg(long)]
        no_optimize: bool,

        /// Verbose logging (debug level). Replaces the progress bar with detailed
        /// per-record logs.
        #[arg(short = 'v', long)]
        verbose: bool,
    },
    /// Start the replay web server.
    Serve {
        /// Address to listen on.
        #[arg(short, long, default_value = "127.0.0.1:8080")]
        bind: String,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,

        /// Run behind a trusted authenticating reverse proxy: read the
        /// authenticated user from this request header (e.g. `X-Forwarded-Email`).
        /// Requires `--auth-proxy-secret`. Without it indice trusts every caller,
        /// which is only allowed on a loopback bind.
        #[arg(long, value_name = "HEADER")]
        auth_proxy_header: Option<String>,

        /// Shared secret the trusted proxy must send in the `X-Indice-Auth-Secret`
        /// header (set it as a static header in your proxy config). Its presence is
        /// what makes trusting the identity header safe. May also be given via the
        /// INDICE_AUTH_PROXY_SECRET environment variable.
        ///
        /// `requires`, because on its own it does nothing: without a header to
        /// name, indice falls back to trusting every caller, and an operator who
        /// dropped the header flag in an edit would read "access: local" as
        /// confirmation that authentication was on.
        #[arg(long, value_name = "SECRET", requires = "auth_proxy_header")]
        auth_proxy_secret: Option<String>,

        /// This site's public URL (e.g. `https://archive.example.org`).
        /// Required for a server (with --auth-proxy-header); ignored on a
        /// workstation. The cross-site (CSRF) check on writes compares against
        /// it, the replay host lets only this site frame it, and --replay-url
        /// must name a different host. May also be given via the
        /// INDICE_SITE_URL environment variable.
        #[arg(long, value_name = "URL")]
        site_url: Option<String>,

        /// Let curators add archives by a URL that resolves to this machine or
        /// this network.
        ///
        /// Refused by default once an auth proxy is configured, because the
        /// person naming the address is then not necessarily the person who
        /// runs the machine, and a URL makes the server knock on doors inside
        /// your network. Turn this on if you serve WACZs from an internal host.
        /// A workstation always allows internal hosts.
        #[arg(long)]
        allow_internal_fetch: bool,

        /// Where replay is served from, as a URL with only a scheme and host,
        /// e.g. `https://replay.archive.example.org`. Required with
        /// `--auth-proxy-header`.
        ///
        /// Archived pages run their own JavaScript. Replayed on indice's own
        /// origin, a page someone got crawled could act as whoever views it,
        /// so replay is served on a second listener (see `--replay-bind`) and
        /// your proxy gives that listener a hostname of its own. A subdomain
        /// works; a separate domain also keeps archived pages away from your
        /// other services' cookies. A workstation needs none of this: its
        /// replay runs on the next loopback port, automatically. May also be
        /// given via the INDICE_REPLAY_URL environment variable.
        #[arg(long, value_name = "URL")]
        replay_url: Option<String>,

        /// Address for the replay listener. Defaults to the `--bind` address
        /// with the next port (127.0.0.1:8081 for the default bind).
        #[arg(long, value_name = "ADDR")]
        replay_bind: Option<String>,
    },
    /// Rebuild the search index from the manifest (re-fetches remote sources).
    Reindex {
        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,

        /// Number of records to fetch concurrently while re-streaming each
        /// source. Default: 4 for remote URLs (gentle on the host; raise it,
        /// e.g. 16, for object stores like S3), CPU count for local files.
        /// Capped at 64 per host as a proactive politeness ceiling.
        #[arg(long, value_name = "N")]
        concurrency: Option<usize>,

        /// Verbose logging (debug level). Replaces the progress bar with detailed
        /// per-record logs.
        #[arg(short = 'v', long)]
        verbose: bool,
    },
    /// Compact the search index (merge segments) so queries are fast again,
    /// without re-fetching sources. A search fans out across every segment, so
    /// an index fragmented into many small segments (e.g. after ingest merges
    /// failed on a full disk) is slow; this merges them back down. Much cheaper
    /// than `reindex`. Needs some free disk (a merge writes the new segment
    /// before freeing the inputs).
    Optimize {
        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,

        /// Target number of segments to compact down to (≥1). Lower = fewer
        /// segments (faster queries) but higher peak disk during the merge
        /// (~index size / this). The default balances the two (see --help).
        #[arg(long, value_name = "N", default_value_t = indice_lib::index::DEFAULT_OPTIMIZE_TARGET)]
        max_segments: usize,

        /// Verbose logging (debug level). Replaces the progress spinner.
        #[arg(short = 'v', long)]
        verbose: bool,
    },
    /// Search indexed WACZ files for CDX records matching a URL.
    SearchUrl {
        /// URL to search for (exact match against archived URLs).
        url: String,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// Verify the fixity of indexed WACZ files by re-hashing each one.
    Verify {
        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// Check that the search index and the manifest agree, and report how to
    /// repair them where they do not.
    ///
    /// Finds crawls whose pages are in the index with no manifest entry (they
    /// show up in search results but their crawl page 404s), and manifest
    /// entries whose pages are missing. Locking cannot prevent either: there is
    /// no transaction spanning Tantivy and `waczs.json`, so a crash between the
    /// two writes leaves them disagreeing.
    ///
    /// Reports only, and never changes the archive. Exits 1 if it finds damage
    /// the manifest confirms.
    Reconcile {
        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// Probe a running server's `/health` and exit 0 if healthy, non-zero
    /// otherwise. Self-contained (no curl needed), so a distroless container's
    /// HEALTHCHECK / a compose healthcheck can call the binary itself.
    Health {
        /// URL of the health endpoint to probe.
        #[arg(long, default_value = "http://127.0.0.1:8080/health")]
        url: String,
    },
    /// Report the search-index footprint (bytes by file type + bytes/doc), with
    /// projections to larger corpora — the size/scale model.
    Stats {
        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
        /// Also break down the doc store by stored field (which fields' text
        /// dominate). Sampled + uncompressed; the on-disk store is compressed.
        #[arg(long)]
        fields: bool,
    },
    /// Show the resolved operator config and the path to `config.yaml` (edit that
    /// file to change settings; changes apply on the next index/reindex).
    Config {
        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// Manage collections (curated groups of WACZs).
    Collection {
        #[command(subcommand)]
        action: CollectionCmd,
    },
    /// Manage an individual crawl (WACZ).
    Crawl {
        #[command(subcommand)]
        action: CrawlCmd,
    },
    /// Import content into indice from an external web-archiving service.
    Import {
        #[command(subcommand)]
        action: ImportCmd,
    },
    /// Build a WACZ from WARC files (and index it).
    Wacz {
        #[command(subcommand)]
        action: WaczCmd,
    },
}

/// WACZ operations. Today just `build` (package WARCs into a WACZ + index it).
#[derive(Subcommand)]
enum WaczCmd {
    /// Package one or more WARC files into a WACZ and index it. The WARC bytes
    /// are stored verbatim; a CDX index + datapackage are generated so the WACZ
    /// both indexes here and replays in ReplayWeb.page.
    Build {
        /// WARC files to package (`.warc` / `.warc.gz`). At least one.
        warcs: Vec<PathBuf>,

        /// The collection the built WACZ belongs to (created if new). Required.
        #[arg(long)]
        collection: Option<String>,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,

        /// WACZ display name for indexing (defaults to the title or filename).
        #[arg(long)]
        name: Option<String>,

        /// WACZ title (metadata). Prompted for when interactive and omitted.
        #[arg(long, conflicts_with = "title_file")]
        title: Option<String>,
        #[arg(long, value_name = "FILE")]
        title_file: Option<PathBuf>,

        /// Short description / abstract (metadata).
        #[arg(long, conflicts_with = "description_file")]
        description: Option<String>,
        #[arg(long, value_name = "FILE")]
        description_file: Option<PathBuf>,

        /// Collecting organization or person (datapackage `organization`).
        #[arg(long)]
        creator: Option<String>,

        /// The tool string recorded as `software` (defaults to `indice <ver>`).
        #[arg(long)]
        software: Option<String>,

        /// The collection's main page URL (metadata).
        #[arg(long)]
        main_page_url: Option<String>,

        /// A topical keyword (repeat for several).
        #[arg(long = "keyword", value_name = "KEYWORD")]
        keywords: Vec<String>,

        /// A license label (repeat for several).
        #[arg(long = "license", value_name = "LICENSE")]
        licenses: Vec<String>,

        /// Skip interactive metadata prompts (for scripts/CI); missing required
        /// values then error instead of prompting.
        #[arg(long)]
        yes: bool,

        /// Verbose logging (debug level). Replaces the progress bar.
        #[arg(short = 'v', long)]
        verbose: bool,
    },
}

/// Sources that content can be imported from. Each is its own command (their
/// flags differ), grouped under `import`.
#[derive(Subcommand)]
enum ImportCmd {
    /// Import WACZ files from a Browsertrix instance (Webrecorder's hosted
    /// crawler). Authenticates with credentials from the environment:
    /// BROWSERTRIX_USER + BROWSERTRIX_PASSWORD, or a BROWSERTRIX_TOKEN — kept out
    /// of the command line so secrets don't appear in the process list.
    Browsertrix {
        /// Browsertrix host (use this for a self-hosted instance).
        #[arg(long, default_value = indice_lib::browsertrix::DEFAULT_HOST)]
        host: String,

        /// Organization to import from (its slug or id). Defaults to your only
        /// org; required when the account has more than one.
        #[arg(long)]
        org: Option<String>,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,

        /// Import a PUBLIC collection anyone can view, without credentials:
        /// skips login and uses Browsertrix's public API. Requires --org (the
        /// public org's slug); --collection picks one, else all its public
        /// collections. Any BROWSERTRIX_* env vars are ignored in this mode.
        #[arg(long)]
        public: bool,

        /// Import only this Browsertrix collection (its id, slug, or name).
        /// Default: the whole org.
        #[arg(long, conflicts_with = "crawl")]
        collection: Option<String>,

        /// Import only this archived item (a crawl or upload) by id. Implies
        /// including it even if it hasn't been QA'd.
        #[arg(long)]
        crawl: Option<String>,

        /// Group the imported crawls into this indice collection (created if
        /// new). Without it, each crawl is its own collection.
        #[arg(long)]
        into: Option<String>,

        /// Also import crawls that haven't been QA'd. By default only crawls a
        /// reviewer has QA'd in Browsertrix are imported.
        #[arg(long)]
        include_unreviewed: bool,

        /// Only import crawls whose QA review rating is at least N (1–5). Implies
        /// reviewed-only.
        #[arg(
            long,
            value_name = "N",
            value_parser = clap::value_parser!(u8).range(1..=5),
            conflicts_with = "include_unreviewed"
        )]
        min_review: Option<u8>,

        /// Import at most N items (0 = all).
        #[arg(long, value_name = "N", default_value_t = 0)]
        limit: usize,

        /// List what would be imported, without downloading or indexing.
        #[arg(long)]
        dry_run: bool,

        /// Stream-index without downloading (index-only footprint). The WACZ
        /// isn't copied locally; replay re-resolves a fresh presigned URL from
        /// Browsertrix on demand, so `serve` needs the same credentials.
        /// Default: download a durable local copy.
        #[arg(long)]
        stream: bool,

        /// Number of records to fetch concurrently while CDX-guided indexing
        /// each WACZ (chiefly `--stream`, but the download path fetches records
        /// too). Default: 4 for remote sources (raise it, e.g. 16, for object
        /// stores like S3), CPU count for local files. Capped at 64 per host as
        /// a proactive politeness ceiling.
        #[arg(long, value_name = "N")]
        concurrency: Option<usize>,

        /// Re-download and re-index items even if they were already imported
        /// (otherwise already-synced items are skipped).
        #[arg(long)]
        force: bool,

        /// Verbose logging (debug level). Replaces the progress bar with detailed
        /// per-record logs.
        #[arg(short = 'v', long)]
        verbose: bool,
    },
    /// Import from an Archive-It account. Archive-It serves WARC files (not
    /// WACZ), so this downloads a crawl's WARCs and builds a WACZ from them
    /// behind the scenes, then indexes it — one WACZ per crawl. Credentials come
    /// from the environment: ARCHIVEIT_USER + ARCHIVEIT_PASSWORD (kept out of the
    /// command line so secrets don't appear in the process list).
    ArchiveIt {
        /// Archive-It host (Partner API + WASAPI live here).
        #[arg(long, default_value = indice_lib::archiveit::DEFAULT_HOST)]
        host: String,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,

        /// Import only this Archive-It collection (its numeric id). Default: all
        /// ACTIVE collections in the account.
        #[arg(long)]
        collection: Option<i64>,

        /// Import only this crawl (job) id.
        #[arg(long)]
        crawl: Option<i64>,

        /// Group the imported crawls into this indice collection (created if
        /// new). Without it, the Archive-It collection's name is used.
        #[arg(long)]
        into: Option<String>,

        /// Only WARCs whose crawl time is on/after this (ISO-8601, e.g.
        /// 2024-01-01).
        #[arg(long, value_name = "DATE")]
        crawl_time_after: Option<String>,

        /// Only WARCs whose crawl time is on/before this (ISO-8601).
        #[arg(long, value_name = "DATE")]
        crawl_time_before: Option<String>,

        /// Import at most N crawls per collection (0 = all).
        #[arg(long, value_name = "N", default_value_t = 0)]
        limit: usize,

        /// List what would be imported (collections, crawls, WARC files), without
        /// downloading or indexing.
        #[arg(long)]
        dry_run: bool,

        /// Re-download and re-import crawls even if already imported (otherwise
        /// already-synced crawls are skipped).
        #[arg(long)]
        force: bool,

        /// Also import crawls Archive-It marks deleted. By default only finished,
        /// non-deleted crawls are imported.
        #[arg(long)]
        include_deleted: bool,

        /// Verbose logging (debug level). Replaces the progress bar.
        #[arg(short = 'v', long)]
        verbose: bool,
    },
}

#[derive(Subcommand)]
enum CrawlCmd {
    /// Set curator-controlled properties of a crawl.
    Set {
        /// Crawl id (the 8-char id from `crawl list` or the crawl page).
        id: String,

        /// Pin a representative image for this crawl from a local image file
        /// (PNG/JPEG/WebP/GIF). Overrides the auto-selected thumbnail and is kept
        /// across reindexing.
        #[arg(long, value_name = "FILE")]
        image: Option<PathBuf>,

        /// A curator note (Markdown) for this crawl — e.g. to document absences
        /// or context. Written to a committable `collections/<slug>/crawls/<id>.md`.
        #[arg(long, conflicts_with = "note_file")]
        note: Option<String>,

        /// Read the crawl note (Markdown) from a file (use `-` for stdin).
        #[arg(long, value_name = "FILE")]
        note_file: Option<PathBuf>,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// Delete a crawl: its search-index documents, manifest entry, local WACZ
    /// (for a downloaded/File source, if unreferenced), and thumbnail. The index
    /// reclaims disk only on a later segment merge. Irreversible.
    Delete {
        /// Crawl id (the 8-char id from `crawl list` or the crawl page).
        id: String,

        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// List crawls (with their ids), optionally filtered to one collection. Use
    /// the ids with `crawl delete`/`crawl set`.
    List {
        /// Only list crawls in this collection (name or slug). Omit for all.
        collection: Option<String>,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
}

#[derive(Subcommand)]
// `Set` carries the finding-aid fields, so it's much larger than `List`; a clap
// command enum is constructed once, so the size difference doesn't matter.
#[allow(clippy::large_enum_variant)]
enum CollectionCmd {
    /// Create or update a collection's finding-aid metadata (created if it
    /// doesn't exist). Structured fields go to YAML front-matter; the narrative
    /// prose is the Markdown body of a committable `collections/<slug>/README.md` — set
    /// it with --narrative[-file], or just hand-edit that file.
    Set {
        /// Collection name (its id is a slug of this).
        name: String,

        /// A short abstract / caption for the collection (EAD <abstract>).
        #[arg(long)]
        description: Option<String>,

        /// Repository / owner running this indice instance (EAD <repository>).
        #[arg(long)]
        curator: Option<String>,

        /// Collecting org/person responsible for the records (DACS Name of
        /// Creator, EAD <origination>) — distinct from --curator.
        #[arg(long)]
        creator: Option<String>,

        /// Curatorial coverage-date statement (EAD <unitdate>), distinct from
        /// the auto-derived capture range.
        #[arg(long)]
        dates: Option<String>,

        /// Conditions governing access and use / license (EAD <userestrict>).
        #[arg(long)]
        rights: Option<String>,

        /// A topical subject / access point (repeat for several).
        #[arg(long = "subject", value_name = "SUBJECT")]
        subjects: Vec<String>,

        /// Pin a representative image for the whole collection from a local
        /// image file (PNG/JPEG/WebP/GIF), committed under the collection.
        #[arg(long, value_name = "FILE")]
        thumbnail: Option<PathBuf>,

        /// The Scope & Content / provenance narrative (Markdown) inline.
        #[arg(long, conflicts_with = "narrative_file")]
        narrative: Option<String>,

        /// Read the narrative (Markdown) from a file (use `-` for stdin).
        #[arg(long, value_name = "FILE")]
        narrative_file: Option<PathBuf>,

        /// Replay looks for a page's stylesheets, scripts and images in every
        /// file of the collection, not just the few ReplayWeb.page picks:
        /// everything is found, but the first page is slower.
        #[arg(long, value_name = "true|false")]
        replay_search_all: Option<bool>,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// Draft a collection's description with the language model configured in
    /// config.yaml (llm: and describe:), as a starting point to review: its
    /// description, narrative, subjects and dates, never its creator, curator
    /// or rights. Prints the draft; --apply also fills the fields that are still
    /// empty and records that a model drafted them. The key, if the service
    /// needs one, comes from INDICE_LLM_API_KEY.
    Draft {
        /// Collection id/slug or name.
        id: String,

        /// Fill the finding aid's empty fields from the draft (never overwrites
        /// what's already written), recording the model as their provenance.
        #[arg(long, conflicts_with = "show_prompt")]
        apply: bool,

        /// With --apply, also overwrite these fields when the draft has them,
        /// even though they're already written (repeat, or separate with
        /// commas). Only the drafted fields can be named.
        #[arg(
            long,
            requires = "apply",
            value_delimiter = ',',
            value_parser = ["description", "narrative", "subjects", "dates"]
        )]
        replace: Vec<String>,

        /// Print the prompt that would be sent, and send nothing. Useful for
        /// checking the sample and for writing a describe.prompt_file.
        #[arg(long)]
        show_prompt: bool,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// List collections and their WACZ counts.
    List {
        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
    /// Delete a collection's grouping (its finding aid). An empty collection is
    /// removed outright; a non-empty one is refused unless --with-crawls, which
    /// also deletes every member crawl (files + index docs). Irreversible.
    Delete {
        /// Collection id/slug or name.
        id: String,

        /// Also delete every member crawl, not just the grouping.
        #[arg(long)]
        with_crawls: bool,

        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,

        /// indice home directory (holds archive/ and index/).
        #[arg(long, default_value = ".")]
        home: PathBuf,
    },
}

/// Prompt on stderr and read a yes/no answer from stdin. Returns true only for
/// an explicit `y`/`yes` — the default (empty line, EOF, anything else) is No, so
/// a destructive command never proceeds on a stray keypress.
fn confirm(prompt: &str) -> Result<bool> {
    use std::io::Write;
    eprint!("{prompt}");
    std::io::stderr().flush().ok();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

/// Prompt on stderr and read a trimmed line from stdin. Returns `None` for an
/// empty line/EOF, so an optional field can be skipped with just Enter. Only
/// used interactively (callers gate on `stdin().is_terminal()`).
fn prompt_line(prompt: &str) -> Result<Option<String>> {
    use std::io::Write;
    eprint!("{prompt}");
    std::io::stderr().flush().ok();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let value = line.trim();
    Ok((!value.is_empty()).then(|| value.to_string()))
}

/// Read a whole text argument from a file, or from stdin when the path is `-`
/// (for `--narrative-file`/`--note-file`).
fn read_text_arg(path: &Path) -> Result<String> {
    if path.as_os_str() == "-" {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("reading text from stdin")?;
        Ok(buf)
    } else {
        std::fs::read_to_string(path)
            .with_context(|| format!("reading text from {}", path.display()))
    }
}

/// Read a newline-delimited list of WACZ files/URLs from a file, or from stdin
/// when `src` is `-`. Blank lines and `#` comment lines are skipped; each
/// remaining line is trimmed.
fn read_source_list(src: &str) -> Result<Vec<String>> {
    let text = if src == "-" {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("reading WACZ list from stdin")?;
        buf
    } else {
        std::fs::read_to_string(src).with_context(|| format!("reading WACZ list from {src}"))?
    };
    Ok(parse_source_lines(&text))
}

/// Replace each multi-WACZ collection.json in `locations` with the WACZ
/// locations it lists, in order, each paired with where it may be fetched
/// from: a remote package's WACZs only from public addresses (see
/// `multi_wacz::Base::fetch_policy`). Every other location is kept as given and
/// unrestricted, since the operator typed it.
fn expand_packages(locations: Vec<String>) -> Result<Vec<(String, FetchPolicy)>> {
    let mut out = Vec::with_capacity(locations.len());
    for location in locations {
        if indice_lib::multi_wacz::is_package(&location) {
            let package = indice_lib::multi_wacz::expand(&location)?;
            let n = package.waczs.len();
            tracing::info!(
                source = %without_secrets(&location),
                "collection.json lists {n} WACZs"
            );
            out.extend(package.waczs);
        } else {
            out.push((location, FetchPolicy::Unrestricted));
        }
    }
    Ok(out)
}

/// Parse a newline-delimited source list: trim each line, drop blank lines and
/// `#` comments.
fn parse_source_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(String::from)
        .collect()
}

/// An indexing progress indicator (indicatif). A fresh bar is created per WACZ so
/// it's only on screen while that WACZ is being worked on — the setup phase shows
/// an indeterminate spinner (labelled with the current activity, e.g.
/// "downloading" / "reading index"), then it flips to a determinate bar once the
/// record total is known. Between WACZs there's no bar, so library log lines
/// print cleanly instead of colliding with it.
struct BarProgress {
    // Interior mutability: the `IndexProgress` methods take `&self`, but the bar
    // is (re)created per WACZ. `None` between WACZs.
    inner: std::sync::Mutex<Option<Active>>,
}

/// The live bar plus the short WACZ label (kept so `phase`/`set_total` can
/// recompose the message).
struct Active {
    pb: indicatif::ProgressBar,
    label: String,
}

impl BarProgress {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(None),
        }
    }

    /// Clear any active bar (safety net for the error path, where `finish` on the
    /// library side may not run).
    fn clear(&self) {
        if let Some(a) = self.inner.lock().unwrap().take() {
            a.pb.finish_and_clear();
        }
    }
}

/// The indeterminate style, for phases with no per-record total (setup, and the
/// merge/commit tail after records are read).
fn spinner_style() -> indicatif::ProgressStyle {
    indicatif::ProgressStyle::with_template("{spinner:.green} {msg} ({elapsed})").unwrap()
}

/// The determinate style, once we know the record total. The unit is **records**
/// (CDX entries fetched: HTML/PDF responses + `urn:text` rendered text), not
/// pages — several records merge into one page, so this is always >= the final
/// page count reported by the "indexed N pages" summary. {per_sec} + {eta} answer
/// "how long will this take?" — indicatif derives both from a moving window of
/// recent progress, so they track the current streaming rate rather than a naive
/// lifetime average.
fn bar_style() -> indicatif::ProgressStyle {
    indicatif::ProgressStyle::with_template(
        "{spinner:.green} {msg} [{bar:30.cyan/blue}] {pos}/{len} records \
         ({per_sec}, {elapsed} elapsed, eta {eta})",
    )
    .unwrap()
    .progress_chars("=>-")
}

/// The trailing path/URL segment, for a compact bar label.
fn short_label(label: &str) -> String {
    label
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(label)
        .to_string()
}

impl indice_lib::index::IndexProgress for BarProgress {
    fn begin(&self, label: &str) {
        // Indeterminate spinner: the record total isn't known until the CDX is
        // read. steady_tick animates it during the blocking network setup. The
        // verb is filled in by `phase`; until then just show the label.
        let mut guard = self.inner.lock().unwrap();
        if let Some(old) = guard.take() {
            old.pb.finish_and_clear();
        }
        let pb = indicatif::ProgressBar::new_spinner();
        pb.set_style(spinner_style());
        let label = short_label(label);
        pb.set_message(label.clone());
        pb.enable_steady_tick(std::time::Duration::from_millis(120));
        *guard = Some(Active { pb, label });
    }
    fn phase(&self, phase: &indice_lib::index::Phase) {
        if let Some(a) = &*self.inner.lock().unwrap() {
            // Reset to the spinner style: `phase` marks an indeterminate phase,
            // including the transition *back* from the determinate records bar
            // (merge/commit tail) so it doesn't sit at 100% with a decaying ETA.
            a.pb.set_style(spinner_style());
            a.pb.set_message(format!("{} — {phase}…", a.label));
        }
    }
    fn set_total(&self, total: u64) {
        if let Some(a) = &*self.inner.lock().unwrap() {
            a.pb.set_length(total);
            a.pb.set_position(0);
            a.pb.set_style(bar_style());
            a.pb.set_message(a.label.clone());
        }
    }
    fn set_records(&self, done: u64) {
        if let Some(a) = &*self.inner.lock().unwrap() {
            a.pb.set_position(done);
        }
    }
    fn wacz_indexed(&self, label: &str, pages: u64) {
        // `println` on the active bar writes a line that persists after the bar is
        // cleared, so the run leaves a record of what it did.
        let line = format!(
            "✓ indexed {pages} page{} from {}",
            if pages == 1 { "" } else { "s" },
            short_label(label)
        );
        match &*self.inner.lock().unwrap() {
            Some(a) => a.pb.println(line),
            None => eprintln!("{line}"),
        }
    }
    fn finish(&self) {
        if let Some(a) = self.inner.lock().unwrap().take() {
            a.pb.finish_and_clear();
        }
    }
}

/// The progress sink for a command: the bar when one is being rendered, a no-op
/// otherwise.
///
/// Whether to draw a bar is a UI decision (interactive stderr, not under `-v`),
/// so the `Option` ends here and the library always receives a real sink. See
/// `indice_lib::index::NoProgress` for why that distinction is deliberate.
fn progress_sink(bar: &Option<BarProgress>) -> &dyn indice_lib::index::IndexProgress {
    match bar {
        Some(b) => b,
        None => indice_lib::index::no_progress(),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    // The PDF child runs before the async runtime exists: see `pdf_child::serve`.
    if let Commands::ExtractPdf { max_text, memory } = cli.command {
        return pdf_child::serve(max_text, memory);
    }
    // Every ingest this process runs extracts PDFs in a child with limits.
    // Without our own path we cannot re-run ourselves, and then PDFs are
    // indexed by file name rather than extracted here without limits.
    let extractor: Box<dyn indice_lib::pdf::PdfExtractor> = match pdf_child::own_exe() {
        Ok(exe) => Box::new(pdf_child::ChildExtractor::new(exe)),
        Err(e) => {
            eprintln!("warning: PDFs will be indexed by file name only: {e}");
            Box::new(pdf_child::Unavailable(format!(
                "cannot find indice's own executable to run it: {e}"
            )))
        }
    };
    let _ = indice_lib::pdf::set_extractor(extractor);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    // Progress bar vs. logs (for `index`):
    //  - `-v`         -> debug logs, no bar.
    //  - interactive  -> the bar carries progress, so hush INFO (it would collide
    //                    with and duplicate the bar); keep WARN/ERROR.
    //  - non-TTY      -> no bar (piping/CI), so keep INFO so logs aren't lost.
    // RUST_LOG overrides the level in all cases.
    let verbose = matches!(
        &cli.command,
        Commands::Index { verbose: true, .. }
            | Commands::Reindex { verbose: true, .. }
            | Commands::Import {
                action: ImportCmd::Browsertrix { verbose: true, .. }
            }
            | Commands::Import {
                action: ImportCmd::ArchiveIt { verbose: true, .. }
            }
            | Commands::Wacz {
                action: WaczCmd::Build { verbose: true, .. }
            }
    );
    // `index`, `reindex`, `browsertrix` (which indexes what it downloads), and
    // `wacz build` (which indexes what it packages) all show the progress bar.
    // `reconcile` joins them not for its own speed (it is seconds) but because
    // it queues on the index lock, and the phase is what says "waiting for
    // indice reindex (pid 4242) to finish" instead of looking hung.
    let shows_progress = matches!(
        &cli.command,
        Commands::Index { .. }
            | Commands::Reindex { .. }
            | Commands::Import { .. }
            | Commands::Wacz { .. }
            | Commands::Reconcile { .. }
    );
    let show_bar = shows_progress && !verbose && std::io::stderr().is_terminal();
    let default_level = if verbose {
        "debug"
    } else if show_bar {
        "warn"
    } else {
        "info"
    };
    // Default filter: our level, with the noisy and the client-fed targets
    // quieted (see `LOG_DIRECTIVES`). RUST_LOG overrides the whole thing.
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        indice_lib::LOG_DIRECTIVES
            .iter()
            .fold(EnvFilter::new(default_level), |f, d| {
                f.add_directive(d.parse().expect("a valid log directive"))
            })
    });
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_ansi(true)
        // Logs go to stderr so stdout can carry data.
        .with_writer(std::io::stderr)
        .fmt_fields(EscapedFields::default())
        .event_format(ColorLineFormat::default())
        .init();

    match cli.command {
        Commands::ExtractPdf { .. } => unreachable!("run by `main` before the runtime starts"),
        // `verbose` is read up front (to set the log level / bar); ignore here.
        Commands::Index {
            paths,
            from_file,
            home,
            name,
            collection,
            download,
            force,
            concurrency,
            no_optimize,
            verbose: _,
        } => {
            // Sources come from the positional args plus, optionally, a
            // newline-delimited list from a file or stdin.
            let mut locations = paths;
            if let Some(src) = &from_file {
                locations.extend(read_source_list(src)?);
            }

            // `index` no longer auto-scans <home>/archive; a bare invocation is
            // almost always a mistake, so guide the user to the things they
            // probably meant instead.
            if locations.is_empty() {
                eprintln!(
                    "index needs at least one WACZ file (kept in <home>/archive) or an\n\
                     http(s) URL. For example:\n\
                     \n\
                     \x20 indice index archive/site.wacz          index a local WACZ (must be in archive/)\n\
                     \x20 indice index archive/*.wacz             index several at once\n\
                     \x20 indice index https://ex.org/b.wacz      index a remote WACZ\n\
                     \x20 indice index https://ex.org/c.json      index every WACZ a collection.json lists\n\
                     \x20 indice index --from-file urls.txt       index a list from a file\n\
                     \x20 cat urls.txt | indice index -f -        index a list from stdin\n\
                     \n\
                     To rebuild the existing index from the manifest (including\n\
                     remote sources), use: indice reindex"
                );
                std::process::exit(2);
            }

            // Every crawl belongs to a collection. Rather than invent a
            // singleton per WACZ, we ask the curator to say what this is part of
            // — the deliberate "stop and think" moment (index a glob into one
            // collection to decide it once).
            let collection = collection.as_deref().filter(|c| !c.trim().is_empty());
            let Some(collection) = collection else {
                eprintln!(
                    "index needs --collection <NAME>: every crawl belongs to a curated\n\
                     collection. For example:\n\
                     \n\
                     \x20 indice index archive/*.wacz --collection \"Ukraine Cultural Heritage\"\n\
                     \n\
                     Pick a name that says what these crawls are a part of and why you're\n\
                     keeping them; you can describe it further with: indice collection set"
                );
                std::process::exit(2);
            };

            // A collection.json stands for the WACZs it lists. Expanded after
            // the usage checks, so a mistake there costs no fetch, and before
            // the loop, so a bad package fails before anything is indexed.
            let locations = expand_packages(locations)?;

            // A progress bar makes a slow streaming index (each remote page
            // record is a separate HTTP range request) visible. Shown only on an
            // interactive stderr and not under -v (see `show_bar` above).
            let bar = show_bar.then(BarProgress::new);
            let progress = progress_sink(&bar);

            // Everything that does not vary per location, named once — so the
            // loop body below is literally "index this one".
            let ingest = indice_lib::index::Ingest::new(&home)
                .name(name.as_deref())
                .download(download)
                .force(force)
                .concurrency(concurrency)
                .progress(progress);

            let total = locations.len();
            for (i, (location, fetch)) in locations.iter().enumerate() {
                // No bar is active between WACZs (each begins/finishes its own),
                // so this logs cleanly without colliding with the bar.
                tracing::info!(
                    source = %without_secrets(location),
                    progress = format!("{}/{}", i + 1, total),
                    "indexing"
                );
                let result = ingest
                    .fetch_policy(*fetch)
                    .index_location(location, collection);
                if let Err(e) = result {
                    // Clear any spinner/bar left up by an aborted WACZ before the
                    // error propagates.
                    if let Some(b) = &bar {
                        b.clear();
                    }
                    return Err(e);
                }
            }

            // A batch ingest commits one segment per WACZ; if Tantivy's
            // background merges didn't keep up, the index is left fragmented and
            // every query (notably the homepage facet overview) slows down.
            // Compact it now so a big ingest leaves a tidy index — unless the
            // operator opted out, in which case point them at `optimize` rather
            // than staying silent.
            if no_optimize {
                indice_lib::index::warn_if_fragmented(&home);
            } else {
                match indice_lib::index::optimize_if_fragmented(&home, progress) {
                    Ok(Some((before, after))) => {
                        tracing::info!("compacted fragmented index: {before} → {after} segments");
                    }
                    Ok(None) => {}
                    Err(e) => {
                        if let Some(b) = &bar {
                            b.clear();
                        }
                        tracing::warn!(
                            "automatic index compaction failed ({e:#}); run \
                             `indice optimize` when you have free disk"
                        );
                    }
                }
            }
            tracing::info!("indexing complete");
        }

        Commands::Serve {
            bind,
            home,
            auth_proxy_header,
            auth_proxy_secret,
            site_url,
            allow_internal_fetch,
            replay_url,
            replay_bind,
        } => {
            // Who is trusted follows from two things already on the command
            // line: whether a proxy is named, and what we are bound to. There
            // used to be a `--manage` flag crossed with those, which made four
            // states for three meanings and left a read-only server as a shape
            // nobody wanted.
            let access = if let Some(header) = auth_proxy_header {
                let secret = auth_proxy_secret
                    .or_else(|| std::env::var("INDICE_AUTH_PROXY_SECRET").ok())
                    .filter(|s| !s.is_empty());
                let Some(secret) = secret else {
                    eprintln!(
                        "--auth-proxy-header requires a shared secret: pass --auth-proxy-secret \
                         (or set INDICE_AUTH_PROXY_SECRET). The proxy must send it in the \
                         X-Indice-Auth-Secret header."
                    );
                    std::process::exit(2);
                };
                // An empty or malformed name is accepted by clap and then matches
                // nothing: `HeaderMap::get("")` is `None` for every request, so the
                // server starts, logs that it is in forward-auth mode, serves reads,
                // and refuses every write whatever the proxy sends. Easy to produce
                // with `--auth-proxy-header "$AUTH_HEADER"` and the variable unset,
                // and proxy mode is the only networked shape, so this is the setting
                // that has to be hard to get wrong.
                //
                // A header name is an RFC 9110 token: non-empty, every byte a letter,
                // digit or one of a small set of marks. Checked by hand for the same
                // reason the redirect below is, since axum is only a dev-dependency
                // of this crate.
                let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
                if header.is_empty() || !header.bytes().all(token) {
                    eprintln!(
                        "--auth-proxy-header is not a usable header name: {header:?}\n\
                         Expected something like X-Forwarded-Email."
                    );
                    std::process::exit(2);
                }
                indice_lib::server::Access::proxy(header, secret)
            } else {
                // No proxy named, so every caller is the operator. `Access::local`
                // refuses anything but a loopback address. Resolve the bind string
                // first, since it may be a name: `serve_on_listeners` re-checks
                // against the real socket, but failing here names the flag.
                //
                // `lookup_host` rather than `ToSocketAddrs`, which would block the
                // runtime for the resolver timeout. And every resolved address, not
                // just the first: a name answering with both a public and a loopback
                // address should be refused on the strength of the public one.
                let resolved = match tokio::net::lookup_host(&bind).await {
                    Ok(addrs) => addrs.collect::<Vec<_>>(),
                    Err(e) => {
                        eprintln!("error: --bind {bind:?} could not be resolved: {e}");
                        std::process::exit(2);
                    }
                };
                let Some(first) = resolved.first().copied() else {
                    eprintln!("error: --bind {bind:?} resolved to no addresses");
                    std::process::exit(2);
                };
                let public = resolved.iter().find(|a| !a.ip().is_loopback()).copied();
                match indice_lib::server::Access::local(public.unwrap_or(first)) {
                    Ok(a) => a,
                    Err(e) => {
                        eprintln!(
                            "refusing to start: {e}.\n\
                             Pass --auth-proxy-header (and a secret) to run as a server, or \
                             bind 127.0.0.1 to work locally.\n\
                             See https://indice.page/docs/guides/deploy/"
                        );
                        std::process::exit(2);
                    }
                }
            };

            let access_is_local = access.is_local();
            let mut config = indice_lib::server::ServerConfig::new(access);
            config.allow_internal_fetch = allow_internal_fetch;

            // Where /logout sends the browser after clearing indice's display
            // cookie. Point it at the login service's sign-out URL (e.g.
            // `/oauth2/sign_out?rd=/`) so one click ends both sessions.
            config.logout_redirect = std::env::var("INDICE_LOGOUT_REDIRECT")
                .ok()
                .filter(|s| !s.is_empty());
            // Validated at startup, because the handler cannot. `Redirect::to`
            // panics on anything that is not a valid header value — a stray
            // newline out of a heredoc or a .env file is enough — and there is
            // no catch-panic layer, so the first curator to click Log out gets
            // a dropped connection and the operator gets a backtrace naming
            // neither the setting nor the cause. Fail here instead, where the
            // other configuration errors already exit(2).
            if let Some(dest) = &config.logout_redirect {
                // The same rule `HeaderValue` applies: visible ASCII, plus space
                // and tab. Checked here rather than by constructing a
                // `HeaderValue`, because axum is only a dev-dependency of this
                // crate and one predicate is cheaper than making it a real one.
                let usable = dest
                    .bytes()
                    .all(|b| b == b'\t' || (0x20..=0x7e).contains(&b));
                if !usable {
                    eprintln!(
                        "error: INDICE_LOGOUT_REDIRECT is not a usable redirect target: {dest:?}\n\
                         It must be a single line of printable ASCII, e.g. /oauth2/sign_out?rd=/"
                    );
                    std::process::exit(2);
                }
            }

            // A server's public URL: what the cross-site check compares Origin
            // with, who may frame replay, and what replay's host must differ
            // from. Required, because none of those can be worked out from
            // request headers that each proxy rewrites differently.
            let site_url = site_url.or_else(|| {
                std::env::var("INDICE_SITE_URL")
                    .ok()
                    .filter(|s| !s.is_empty())
            });
            // Not read at all on a workstation, where the cross-site check uses
            // the request's own loopback Host. Refusing to start over a typo in
            // a value this shape never uses would be wrong: one env file is
            // commonly shared between a server and a workstation.
            if !access_is_local {
                let Some(raw) = site_url else {
                    eprintln!(
                        "refusing to start: a server needs --site-url (or INDICE_SITE_URL), \
                         the URL readers use to reach it, e.g. --site-url \
                         https://archive.example.org.\n\
                         indice compares it with the Origin of every write, to refuse ones \
                         another site's page started, and checks that --replay-url is on a \
                         different host.\n\
                         See https://indice.page/docs/guides/security/"
                    );
                    std::process::exit(2);
                };
                if let Err(e) = config.set_site_url(&raw) {
                    eprintln!(
                        "--site-url must be an absolute URL with a host, e.g. \
                         https://archive.example.org: {e}"
                    );
                    std::process::exit(2);
                }
            }

            // A server's replay origin. Ignored on a workstation, which uses
            // its replay listener's own address, for the same shared-env-file
            // reason `--site-url` is.
            let replay_url = replay_url.or_else(|| {
                std::env::var("INDICE_REPLAY_URL")
                    .ok()
                    .filter(|s| !s.is_empty())
            });
            if !access_is_local {
                let Some(raw) = replay_url else {
                    eprintln!(
                        "refusing to start: a server needs --replay-url (or INDICE_REPLAY_URL).\n\
                         Archived pages run their own JavaScript, and replayed on indice's own \
                         origin that script could act as whoever views it. Give replay a \
                         hostname of its own, e.g. --replay-url https://replay.archive.example.org, \
                         and point it at the replay listener (--replay-bind).\n\
                         See https://indice.page/docs/guides/deploy/"
                    );
                    std::process::exit(2);
                };
                let origin = match indice_lib::server::ReplayOrigin::parse(&raw) {
                    Ok(o) => o,
                    Err(e) => {
                        eprintln!("error: --replay-url: {e}");
                        std::process::exit(2);
                    }
                };
                config.replay_origin = Some(origin);
                if let Err(e) = config.check_replay_host() {
                    eprintln!("error: --replay-url and --site-url: {e}");
                    std::process::exit(2);
                }
            }

            let ctrl_c = async {
                tokio::signal::ctrl_c()
                    .await
                    .expect("failed to listen for ctrl-c");
                tracing::info!("received shutdown signal");
            };

            #[cfg(unix)]
            let terminate = async {
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("failed to install SIGTERM handler")
                    .recv()
                    .await;
                tracing::info!("received SIGTERM");
            };

            #[cfg(not(unix))]
            let terminate = std::future::pending::<()>();

            // Resolver so Browsertrix-sourced crawls can be replayed (fresh
            // presigned URLs on demand). Logs in lazily with the env credentials,
            // so a server with no Browsertrix sources never needs them.
            let resolver: std::sync::Arc<dyn indice_lib::index::SourceResolver> =
                std::sync::Arc::new(BrowsertrixResolver::new());

            // Import providers (management UI): each is wired in only when its
            // credentials are configured; otherwise that import endpoint reports
            // itself unconfigured.
            let providers = indice_lib::server::Providers {
                browsertrix: browsertrix_configured().then(|| {
                    std::sync::Arc::new(EnvBrowsertrix)
                        as std::sync::Arc<dyn indice_lib::browsertrix::BrowsertrixProvider>
                }),
                archiveit: archiveit_configured().then(|| {
                    std::sync::Arc::new(EnvArchiveIt)
                        as std::sync::Arc<dyn indice_lib::archiveit::ArchiveItProvider>
                }),
                // Which model is config.yaml's business; the key is the
                // environment's, like the import credentials.
                llm_key: std::env::var("INDICE_LLM_API_KEY").ok(),
            };

            tokio::select! {
                result = indice_lib::server::serve_with_resolver(&bind, replay_bind.as_deref(), &home, Some(resolver), config, providers) => {
                    result?;
                }
                _ = ctrl_c => {}
                _ = terminate => {}
            }
        }

        Commands::Reindex {
            home,
            concurrency,
            verbose: _,
        } => {
            // A full reindex re-streams every source, so the progress bar is even
            // more welcome here than for `index`. Same gating (interactive, not -v).
            let bar = show_bar.then(BarProgress::new);
            let progress = progress_sink(&bar);
            // Resolver for any Browsertrix sources in the manifest (logs in
            // lazily, so a manifest without them needs no credentials).
            let resolver = BrowsertrixResolver::new();
            let result = indice_lib::index::Ingest::new(&home)
                .concurrency(concurrency)
                .resolver(Some(&resolver))
                .progress(progress)
                .reindex();
            if result.is_err() {
                // Clear any spinner/bar left up before the error propagates.
                if let Some(b) = &bar {
                    b.clear();
                }
            }
            result?;
        }

        Commands::Optimize {
            home,
            max_segments,
            verbose: _,
        } => {
            // Segment merges have no per-record total, so the indeterminate
            // spinner (begin/phase/finish) is the right fit — same gating as
            // the other commands (interactive, not -v).
            let bar = show_bar.then(BarProgress::new);
            let progress = progress_sink(&bar);
            // Measure the on-disk footprint before/after so we can report the
            // disk reclaimed — this includes orphaned segment files swept away
            // (leftovers from an interrupted merge/ingest), not just the merge.
            let before_bytes = indice_lib::index::index_stats(&home)
                .map(|s| s.total_bytes)
                .unwrap_or(0);
            let result = indice_lib::index::optimize(&home, max_segments, progress);
            match result {
                Ok((before, after)) => {
                    eprintln!("compacted index: {before} → {after} segment(s)");
                    let after_bytes = indice_lib::index::index_stats(&home)
                        .map(|s| s.total_bytes)
                        .unwrap_or(before_bytes);
                    if after_bytes < before_bytes {
                        eprintln!(
                            "reclaimed {} ({} → {})",
                            indice_lib::server::human_size(before_bytes - after_bytes),
                            indice_lib::server::human_size(before_bytes),
                            indice_lib::server::human_size(after_bytes),
                        );
                    }
                }
                Err(e) => {
                    if let Some(b) = &bar {
                        b.clear();
                    }
                    return Err(e);
                }
            }
        }

        Commands::SearchUrl { url, home } => {
            run_search_url(&url, &home)?;
        }

        Commands::Verify { home } => {
            let all_ok = run_verify(&home)?;
            if !all_ok {
                std::process::exit(1);
            }
        }

        Commands::Reconcile { home } => {
            let bar = show_bar.then(BarProgress::new);
            if !run_reconcile(&home, progress_sink(&bar))? {
                std::process::exit(1);
            }
        }

        Commands::Stats { home, fields } => run_stats(&home, fields)?,

        Commands::Health { url } => {
            if !run_health(&url) {
                std::process::exit(1);
            }
        }

        Commands::Config { home } => run_config(&home)?,

        Commands::Collection { action } => match action {
            CollectionCmd::Set {
                name,
                description,
                curator,
                creator,
                dates,
                rights,
                subjects,
                narrative,
                narrative_file,
                thumbnail,
                replay_search_all,
                home,
            } => {
                let narrative = match narrative_file {
                    Some(path) => Some(read_text_arg(&path)?),
                    None => narrative,
                };
                let fields = indice_lib::collections::CollectionFields {
                    description,
                    curator,
                    creator,
                    dates,
                    rights,
                    // An empty repeated --subject means "not provided" (leave as
                    // is); pass Some only when the curator gave at least one.
                    subjects: (!subjects.is_empty()).then_some(subjects),
                    narrative,
                    drafted: None,
                    replay_search_all,
                };
                // No request identity on the CLI; the edit is recorded as
                // unattributed rather than credited to an invented user.
                let id = indice_lib::index::set_collection(&home, &name, &fields, None)?;
                if let Some(file) = &thumbnail {
                    indice_lib::index::set_collection_thumbnail(&home, &name, file)?;
                }
                let readme = home.join("collections").join(&id).join("README.md");
                println!("collection \"{name}\" ({id}) updated");
                if fields.narrative.is_none() {
                    println!("  add a scope note by editing {}", readme.display());
                }
            }
            CollectionCmd::Draft {
                id,
                apply,
                replace,
                show_prompt,
                home,
            } => run_collection_draft(&home, &id, apply, &replace, show_prompt)?,
            CollectionCmd::List { home } => {
                run_collection_list(&home)?;
            }
            CollectionCmd::Delete {
                id,
                with_crawls,
                yes,
                home,
            } => {
                // Resolve the argument (id/slug or name) to a collection id.
                let manifest =
                    indice_lib::collections::Manifest::open(&indice_lib::index::index_dir(&home))?;
                // Accept either the id or the display name; fall back to
                // slugifying what was typed. All three routes produce a
                // validated CollectionId.
                let coll_id = if let Some(c) = manifest.collection_by_id(&id) {
                    c.id.clone()
                } else if let Some(c) = manifest.collections.iter().find(|c| c.name == id) {
                    c.id.clone()
                } else {
                    indice_lib::collections::CollectionId::from_name(&id)
                };
                drop(manifest);

                let plan = indice_lib::index::plan_collection_deletion(&home, &coll_id)?
                    .ok_or_else(|| anyhow::anyhow!("no collection with id \"{coll_id}\""))?;
                println!(
                    "About to delete collection {} \"{}\" ({} crawl(s))",
                    plan.id, plan.name, plan.member_count
                );
                if plan.member_count > 0 && !with_crawls {
                    eprintln!(
                        "  refusing: {} crawl(s) remain — pass --with-crawls to delete them too, \
                         or move/delete the crawls first",
                        plan.member_count
                    );
                    std::process::exit(2);
                }
                if plan.member_count > 0 {
                    println!(
                        "  --with-crawls: all {} member crawl(s) will be deleted (files + index docs)",
                        plan.member_count
                    );
                }
                if yes || confirm("Delete this collection? [y/N] ")? {
                    let done = indice_lib::index::delete_collection(&home, &coll_id, with_crawls)?;
                    println!(
                        "deleted collection {} ({} crawl(s) removed)",
                        done.id,
                        done.crawls_deleted.len()
                    );
                } else {
                    println!("aborted");
                }
            }
        },

        Commands::Crawl { action } => match action {
            CrawlCmd::Set {
                id,
                image,
                note,
                note_file,
                home,
            } => {
                let mut did = false;
                if let Some(file) = &image {
                    indice_lib::index::set_crawl_thumbnail(&home, &id, file)?;
                    println!("pinned thumbnail for crawl {id} from {}", file.display());
                    did = true;
                }
                let note = match note_file {
                    Some(path) => Some(read_text_arg(&path)?),
                    None => note,
                };
                if let Some(note) = note {
                    indice_lib::index::set_crawl_note(&home, &id, &note)?;
                    println!("note updated for crawl {id}");
                    did = true;
                }
                if !did {
                    eprintln!("nothing to set — pass --image <FILE> or --note <TEXT>");
                    std::process::exit(2);
                }
            }
            CrawlCmd::Delete { id, yes, home } => {
                let plan = indice_lib::index::plan_crawl_deletion(&home, &id)?;
                println!(
                    "About to delete crawl {} \"{}\" (collection: {})",
                    plan.id, plan.name, plan.collection
                );
                match &plan.local_file {
                    Some(p) => println!("  local WACZ to remove: {}", p.display()),
                    None => println!("  no local WACZ file (streamed/remote source)"),
                }
                if plan.last_in_collection {
                    println!(
                        "  note: last crawl in collection \"{}\" (the empty collection is kept)",
                        plan.collection
                    );
                }
                if yes || confirm("Delete this crawl? [y/N] ")? {
                    indice_lib::index::delete_crawl(&home, &id)?;
                    println!("deleted crawl {id}");
                } else {
                    println!("aborted");
                }
            }
            CrawlCmd::List { collection, home } => run_crawl_list(&home, collection.as_deref())?,
        },

        Commands::Import { action } => match action {
            ImportCmd::Browsertrix {
                host,
                org,
                home,
                public,
                collection,
                crawl,
                into,
                include_unreviewed,
                min_review,
                limit,
                dry_run,
                stream,
                concurrency,
                force,
                verbose: _,
            } => {
                let bar = show_bar.then(BarProgress::new);
                let progress = progress_sink(&bar);
                let opts = ImportOpts {
                    public,
                    collection: collection.as_deref(),
                    crawl: crawl.as_deref(),
                    into: into.as_deref(),
                    include_unreviewed,
                    min_review,
                    limit,
                    dry_run,
                    stream,
                    concurrency,
                    force,
                };
                let result = run_browsertrix(&host, org.as_deref(), &home, &opts, progress);
                if result.is_err() {
                    if let Some(b) = &bar {
                        b.clear();
                    }
                }
                result?;
            }
            ImportCmd::ArchiveIt {
                host,
                home,
                collection,
                crawl,
                into,
                crawl_time_after,
                crawl_time_before,
                limit,
                dry_run,
                force,
                include_deleted,
                verbose: _,
            } => {
                let bar = show_bar.then(BarProgress::new);
                let progress = progress_sink(&bar);
                let opts = ArchiveItOpts {
                    collection,
                    crawl,
                    into: into.as_deref(),
                    crawl_time_after: crawl_time_after.as_deref(),
                    crawl_time_before: crawl_time_before.as_deref(),
                    limit,
                    dry_run,
                    force,
                    include_deleted,
                };
                let result = run_archiveit(&host, &home, &opts, progress);
                if result.is_err() {
                    if let Some(b) = &bar {
                        b.clear();
                    }
                }
                result?;
            }
        },

        Commands::Wacz { action } => match action {
            WaczCmd::Build {
                warcs,
                collection,
                home,
                name,
                title,
                title_file,
                description,
                description_file,
                creator,
                software,
                main_page_url,
                keywords,
                licenses,
                yes,
                verbose: _,
            } => {
                run_wacz_build(WaczBuildArgs {
                    warcs,
                    collection,
                    home,
                    name,
                    title,
                    title_file,
                    description,
                    description_file,
                    creator,
                    software,
                    main_page_url,
                    keywords,
                    licenses,
                    yes,
                    show_bar,
                })?;
            }
        },
    }

    Ok(())
}

/// Flags for `wacz build`, threaded into `run_wacz_build`.
struct WaczBuildArgs {
    warcs: Vec<PathBuf>,
    collection: Option<String>,
    home: PathBuf,
    name: Option<String>,
    title: Option<String>,
    title_file: Option<PathBuf>,
    description: Option<String>,
    description_file: Option<PathBuf>,
    creator: Option<String>,
    software: Option<String>,
    main_page_url: Option<String>,
    keywords: Vec<String>,
    licenses: Vec<String>,
    yes: bool,
    show_bar: bool,
}

/// Package WARC files into a WACZ (metadata from flags, prompted when
/// interactive) and index it into the collection.
fn run_wacz_build(args: WaczBuildArgs) -> Result<()> {
    use indice_lib::wacz_build::{build_wacz, WaczBuildMeta};

    if args.warcs.is_empty() {
        eprintln!(
            "wacz build needs at least one WARC file. For example:\n\
             \n\
             \x20 indice wacz build crawl.warc.gz --collection \"My Crawl\"\n\
             \x20 indice wacz build *.warc.gz --collection \"My Crawl\" --title \"…\""
        );
        std::process::exit(2);
    }
    for warc in &args.warcs {
        if !warc.is_file() {
            eprintln!("no such WARC file: {}", warc.display());
            std::process::exit(2);
        }
    }

    let interactive = !args.yes && std::io::stdin().is_terminal();

    // Resolve --*-file into their inline counterparts first.
    let mut title = match args.title_file {
        Some(ref p) => Some(read_text_arg(p)?),
        None => args.title.clone(),
    };
    let mut description = match args.description_file {
        Some(ref p) => Some(read_text_arg(p)?),
        None => args.description.clone(),
    };
    let mut creator = args.creator.clone();

    // Collection is required; prompt for it when interactive, else error.
    let mut collection = args
        .collection
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    if collection.is_none() && interactive {
        // Re-prompt on an empty entry rather than aborting on the first blank
        // line; give up after a few tries so a stray EOF can't loop forever.
        for _ in 0..3 {
            collection = prompt_line("Collection name (required): ")?;
            if collection.is_some() {
                break;
            }
            eprintln!("A collection name is required.");
        }
    }
    let Some(collection) = collection else {
        eprintln!(
            "wacz build needs --collection <NAME>: every crawl belongs to a curated\n\
             collection. For example:\n\
             \n\
             \x20 indice wacz build crawl.warc.gz --collection \"My Crawl\""
        );
        std::process::exit(2);
    };

    // Optional metadata: prompt for anything missing when interactive (Enter skips).
    if interactive {
        if title.is_none() {
            title = prompt_line("Title (optional): ")?;
        }
        if description.is_none() {
            description = prompt_line("Description (optional): ")?;
        }
        if creator.is_none() {
            creator = prompt_line("Creator / organization (optional): ")?;
        }
    }

    let meta = WaczBuildMeta {
        title: title.clone(),
        description,
        creator,
        software: args.software.clone(),
        main_page_url: args.main_page_url.clone(),
        keywords: args.keywords.clone(),
        licenses: args.licenses.clone(),
        ..Default::default()
    };

    // Name the built file from --name/title/first WARC stem (slugified).
    let stem = args
        .name
        .clone()
        .or_else(|| title.clone())
        .or_else(|| {
            args.warcs[0]
                .file_stem()
                .map(|s| s.to_string_lossy().trim_end_matches(".warc").to_string())
        })
        .unwrap_or_else(|| "crawl".to_string());
    let out_name = indice_lib::collections::slugify(&stem);

    // Build into a temp dir; `index` copies the WACZ into <home>/archive/.
    let tmp = tempfile::tempdir().context("creating a temp dir for the build")?;
    tracing::info!(warcs = args.warcs.len(), "building WACZ");
    let built = build_wacz(&args.warcs, &meta, tmp.path(), &out_name)?;
    tracing::info!(
        records = built.warc_records,
        cdx = built.cdx_lines,
        pages = built.pages,
        "built {}",
        built.path.display()
    );

    // Index it (shows the same progress bar as `index`).
    let bar = args.show_bar.then(BarProgress::new);
    let progress = progress_sink(&bar);
    let result = indice_lib::index::Ingest::new(&args.home)
        .name(args.name.as_deref().or(title.as_deref()))
        .progress(progress)
        .index_location(&built.path.to_string_lossy(), &collection);
    if result.is_err() {
        if let Some(b) = &bar {
            b.clear();
        }
    }
    result?;
    tracing::info!("wacz build complete");
    Ok(())
}

/// Print each collection with its WACZ count and description.
fn run_collection_list(home: &std::path::Path) -> Result<()> {
    use indice_lib::collections::Manifest;

    let index_dir = indice_lib::index::index_dir(home);
    let manifest = Manifest::open(&index_dir)?;
    if manifest.collections.is_empty() {
        println!("No collections registered in {}", index_dir.display());
        return Ok(());
    }
    for c in &manifest.collections {
        let count = manifest.members_of(&c.id).count();
        let desc = c.description.as_deref().unwrap_or("");
        println!("{:<24} {:>3} WACZ  {}", c.name, count, desc);
    }
    Ok(())
}

/// List crawls as a flat table (id, collection slug, page count, date, name),
/// optionally filtered to one collection (by name or slug). The ids feed `crawl
/// delete`/`crawl set`.
fn run_crawl_list(home: &std::path::Path, collection: Option<&str>) -> Result<()> {
    use indice_lib::collections::{slugify, Manifest};

    let index_dir = indice_lib::index::index_dir(home);
    let manifest = Manifest::open(&index_dir)?;
    // A collection filter matches on the slug, so either the display name
    // ("DuckLake") or the slug ("ducklake") works.
    let want = collection.map(slugify);

    // Flat, greppable table — one self-contained line per crawl carrying its
    // collection slug, so a line copied or grepped out of context still says
    // which collection the id belongs to.
    let mut listed = 0usize;
    for c in &manifest.collections {
        if want.as_deref().is_some_and(|w| c.id != w) {
            continue;
        }
        for w in manifest.members_of(&c.id) {
            let pages = w.page_count.unwrap_or(0);
            let date = w
                .crawl_date
                .as_deref()
                .or(w.capture_start.as_deref())
                .unwrap_or("");
            // Dates are ISO/RFC3339; show just the calendar day when present.
            let date = date.get(..10).unwrap_or(date);
            println!(
                "{:<8}  {:<22}  {:>7} pages  {:<10}  {}",
                w.id, c.id, pages, date, w.name
            );
            listed += 1;
        }
    }
    if listed == 0 {
        match collection {
            Some(c) => println!(
                "No crawls in collection '{c}' under {}",
                index_dir.display()
            ),
            None => println!("No crawls registered in {}", index_dir.display()),
        }
    }
    Ok(())
}

/// Show the resolved operator config and where to edit it. The file is optional
/// and hand-edited (like the finding aids); settings apply on the next
/// index/reindex.
fn run_config(home: &std::path::Path) -> Result<()> {
    let path = indice_lib::config::Config::path(home);
    let cfg = indice_lib::config::Config::load(home)?;
    println!(
        "config file: {}{}",
        path.display(),
        if path.exists() {
            ""
        } else {
            " (not present — using defaults)"
        }
    );
    let cap = cfg.stored_body_cap_bytes();
    let resolved = if cap == usize::MAX {
        "unbounded (full body stored)".to_string()
    } else {
        format!("{} KiB stored per page", cap / 1024)
    };
    let set = cfg
        .index
        .stored_body_cap_kb
        .map(|k| k.to_string())
        .unwrap_or_else(|| "unset".to_string());
    println!("index.stored_body_cap_kb: {set}  ->  {resolved}");

    let heap_set = cfg
        .index
        .writer_heap_mb
        .map(|m| m.to_string())
        .unwrap_or_else(|| "unset".to_string());
    println!(
        "index.writer_heap_mb:     {heap_set}  ->  {} MiB indexing buffer",
        cfg.writer_heap_bytes() / (1024 * 1024)
    );

    let member_set = cfg
        .index
        .max_member_mb
        .map(|m| m.to_string())
        .unwrap_or_else(|| "unset".to_string());
    let member = cfg.max_member_bytes();
    let member_resolved = if member == u64::MAX {
        "no limit on what a WACZ member inflates to".to_string()
    } else {
        format!("{} MiB per WACZ member, inflated", member / (1024 * 1024))
    };
    println!("index.max_member_mb:      {member_set}  ->  {member_resolved}");

    let extract_set = cfg
        .index
        .max_extract_mb
        .map(|m| m.to_string())
        .unwrap_or_else(|| "unset".to_string());
    let extract = cfg.max_extract_bytes();
    let extract_resolved = if extract == usize::MAX {
        "no limit on what is read of a page for its text".to_string()
    } else {
        format!(
            "{} MiB of a page read for its text",
            extract / (1024 * 1024)
        )
    };
    println!("index.max_extract_mb:     {extract_set}  ->  {extract_resolved}");

    let set = |v: Option<u64>| v.map_or_else(|| "unset".to_string(), |n| n.to_string());
    let pdf = cfg.pdf_limits();
    let memory = match pdf.memory {
        None => "no limit on the memory reading one PDF may use".to_string(),
        Some(bytes) if cfg!(target_os = "linux") => {
            format!("{} MiB to read one PDF", bytes / (1024 * 1024))
        }
        Some(bytes) => format!(
            "{} MiB to read one PDF (not enforced on this platform)",
            bytes / (1024 * 1024)
        ),
    };
    println!(
        "index.pdf_memory_mb:      {}  ->  {memory}",
        set(cfg.index.pdf_memory_mb)
    );
    let timeout = match pdf.timeout {
        None => "no limit on how long reading one PDF may take".to_string(),
        Some(t) => format!("{}s to read one PDF", t.as_secs()),
    };
    println!(
        "index.pdf_timeout_secs:   {}  ->  {timeout}",
        set(cfg.index.pdf_timeout_secs)
    );

    // Unset is reported as "no limit" rather than left blank, because for these
    // two that is a decision with consequences: it is what a server exposing
    // its archive to curators it does not know should not be running with.
    let limit = |set: Option<u64>, unit: &str, per: &str, of: &str| match set {
        Some(n) => (n.to_string(), format!("{n} {unit} {per}")),
        None => ("unset".to_string(), format!("no limit on {of}")),
    };
    let (set, resolved) = limit(
        cfg.uploads.max_mb,
        "MiB",
        "per browser upload",
        "a browser upload",
    );
    println!("uploads.max_mb:           {set}  ->  {resolved}");
    let (set, resolved) = limit(
        cfg.uploads.max_total_gb,
        "GiB",
        "for the whole archive",
        "the archive",
    );
    println!("uploads.max_total_gb:     {set}  ->  {resolved}");

    let site = indice_lib::views::Site::new(&cfg.site);
    let set = |v: &Option<String>| if v.is_some() { "set" } else { "unset" };
    println!(
        "site.name:                {}  ->  {}",
        set(&cfg.site.name),
        site.name
    );
    println!(
        "site.tagline:             {}  ->  {}",
        set(&cfg.site.tagline),
        if cfg
            .site
            .tagline
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
        {
            "shown under the homepage heading".to_string()
        } else {
            // CLI output stays English; readers see the default in their own language.
            indice_lib::i18n::L10n::default().tr("site-tagline-default")
        }
    );

    match cfg.site.language() {
        Ok(lang) => println!(
            "site.language:            {}  ->  {lang}",
            set(&cfg.site.language)
        ),
        Err(e) => println!("site.language:            invalid  ->  {e:#}"),
    }

    match indice_lib::analytics::Analytics::from_config(&cfg.analytics) {
        Ok(Some(a)) => println!(
            "analytics:                set  ->  a snippet on every app page, {} inline script(s), talking to {}",
            a.script_hashes.len(),
            if a.origins.is_empty() {
                "no other origin".to_string()
            } else {
                a.origins.join(", ")
            }
        ),
        Ok(None) => println!("analytics:                unset  ->  none"),
        Err(e) => println!("analytics:                invalid  ->  {e:#}"),
    }

    match cfg.llm_settings(home) {
        Ok(Some((llm, describe))) => {
            println!(
                "llm:                      {} at {} (timeout {}s)",
                llm.model,
                llm.service(),
                llm.timeout.as_secs()
            );
            if llm.sends_in_clear() {
                println!(
                    "                          warning: plain http:// to a public host, so the \
                     key and archived text travel unencrypted; use https://"
                );
            }
            println!(
                "llm.notice:               {}",
                if llm.notice.is_some() {
                    "set  ->  shown before a draft is sent"
                } else {
                    "unset  ->  curators see only the model and service"
                }
            );
            println!(
                "describe:                 {} prompt, up to {} characters of material",
                if describe.prompt_is_custom {
                    "custom"
                } else {
                    "built-in"
                },
                describe.max_input_chars
            );
        }
        Ok(None) => println!("llm:                      unset  ->  no model; drafting is off"),
        Err(e) => println!("llm:                      invalid  ->  {e:#}"),
    }

    let wa = cfg.web_archive.clone().unwrap_or_default();
    let missing = wa.missing();
    match wa.check(&path) {
        Err(e) => println!("web_archive:              invalid  ->  {e:#}"),
        Ok(()) if missing.is_empty() => println!(
            "web_archive:              served  ->  /.well-known/web-archive.txt, id {}",
            wa.id.as_deref().unwrap_or_default().trim()
        ),
        Ok(()) => {
            println!(
                "web_archive:              off  ->  missing {}",
                missing.join(", ")
            );
            // The section the server's startup log points here for.
            println!(
                "\nTo publish web-archive.txt, add to {}:\n{}",
                path.display(),
                indice_lib::config::web_archive_section(&indice_lib::config::generate_archive_id())
            );
        }
    }
    Ok(())
}

/// `indice collection draft`: ask the configured model for a draft of a
/// collection's descriptive fields, print it, and with `apply` fill the empty
/// ones.
fn run_collection_draft(
    home: &std::path::Path,
    id: &str,
    apply: bool,
    replace: &[String],
    show_prompt: bool,
) -> Result<()> {
    use indice_lib::describe;
    let cfg = indice_lib::config::Config::load(home)?;
    let resolved = cfg.llm_settings(home)?;
    // Previewing the prompt needs no model, so it works before one is set up,
    // with the built-in prompt and budget.
    let describe_settings = match &resolved {
        Some((_, d)) => d.clone(),
        None => describe::DescribeSettings {
            max_input_chars: describe::DEFAULT_MAX_INPUT_CHARS,
            prompt: describe::BUILT_IN_PROMPT.to_string(),
            prompt_is_custom: false,
        },
    };
    let llm_settings = resolved.map(|(l, _)| l);
    if llm_settings.is_none() && !show_prompt {
        anyhow::bail!(
            "no model is configured: add an llm: section to {} (an OpenAI-compatible \
             endpoint and model). See https://indice.page/docs/reference/configuration/",
            indice_lib::config::Config::path(home).display()
        );
    }
    let index_dir = indice_lib::index::index_dir(home);
    let manifest = indice_lib::collections::Manifest::open(&index_dir)?;
    // The id, or the display name, as `collection delete` accepts.
    let coll_id = match manifest.collection_by_id(id) {
        Some(c) => c.id.clone(),
        None => match manifest.collections.iter().find(|c| c.name == id) {
            Some(c) => c.id.clone(),
            None => anyhow::bail!("no collection {id}; `indice collection list` shows them"),
        },
    };
    let search = indice_lib::search::SearchIndex::open_read_only(&index_dir.join("full_text"))?;
    let material = describe::gather(&manifest, &search, coll_id.as_str())?;
    drop(manifest);

    if show_prompt {
        println!("--- system ---\n{}", describe_settings.prompt.trim_end());
        println!(
            "--- user ---\n{}",
            describe::user_message(&material, describe_settings.max_input_chars)
        );
        return Ok(());
    }

    let key = std::env::var("INDICE_LLM_API_KEY").ok();
    let llm = indice_lib::llm::Llm::new(llm_settings.expect("checked above"), key);
    if llm.settings().sends_in_clear() {
        eprintln!(
            "warning: {} is plain http:// to a public host, so the key and the archived \
             text travel unencrypted; use https:// if the service offers it",
            llm.settings().service()
        );
    }
    if let Some(notice) = &llm.settings().notice {
        eprintln!("{}\n", notice.trim());
    }
    eprintln!(
        "drafting a description of \"{}\" with {} at {} ({} pages in the sample)…",
        material.collection.name,
        llm.settings().model,
        llm.settings().service(),
        material.pages.len()
    );
    let draft = describe::draft(&llm, &describe_settings, &material)?;
    println!(
        "# Drafted with {} at {}. A starting point: review before using.",
        llm.settings().model,
        llm.settings().service()
    );
    print!("{}", draft.to_yaml()?);

    if apply {
        let replace: Vec<&str> = replace.iter().map(String::as_str).collect();
        let (mut fields, filled) = draft.fill(&material.collection, &replace);
        if filled.is_empty() {
            println!(
                "\nnothing applied: every field the draft covers is already written \
                 (--replace FIELD overwrites one)"
            );
        } else {
            fields.drafted = Some(describe::provenance(&llm, &filled));
            indice_lib::index::set_collection(home, &material.collection.name, &fields, None)?;
            println!("\napplied to {}: {}", coll_id, filled.join(", "));
        }
    }
    Ok(())
}

/// Print the search-index footprint (the size/scale model): total bytes, a
/// breakdown by Tantivy file type with per-doc cost, and projections to larger
/// corpora at today's bytes-per-doc. Re-run after a change to compare.
fn run_stats(home: &std::path::Path, fields: bool) -> Result<()> {
    use indice_lib::server::human_size;
    let s = indice_lib::index::index_stats(home)?;
    if s.docs == 0 {
        println!("No indexed documents yet (nothing to measure).");
        return Ok(());
    }
    println!(
        "Search index: {} docs, {} on disk, {}/doc\n",
        s.docs,
        human_size(s.total_bytes),
        human_size(s.bytes_per_doc().round() as u64),
    );
    println!(
        "  {:<10} {:>11} {:>7}  {:>10}",
        "type", "size", "%", "per doc"
    );
    println!("  {:-<10} {:->11} {:->7}  {:->10}", "", "", "", "");
    for (label, bytes) in &s.by_type {
        println!(
            "  {:<10} {:>11} {:>6.1}%  {:>10}",
            label,
            human_size(*bytes),
            100.0 * *bytes as f64 / s.total_bytes as f64,
            human_size((*bytes as f64 / s.docs as f64).round() as u64),
        );
    }
    println!(
        "\n  Projected at {}/doc:",
        human_size(s.bytes_per_doc().round() as u64)
    );
    for (n, label) in [(1_000_000u64, "1M"), (100_000_000, "100M")] {
        println!("    {:>4} docs  ->  {}", label, human_size(s.project(n)));
    }

    // `--fields`: go one level into the doc store — which stored fields' text
    // dominates. Sampled (decompressing every doc would be slow on a big index),
    // and reported as uncompressed bytes (the on-disk .store is compressed).
    if fields {
        const SCAN_CAP: usize = 20_000;
        let full_text = indice_lib::index::index_dir(home).join("full_text");
        let idx = indice_lib::search::SearchIndex::open_read_only(&full_text)?;
        let fs = idx.stored_field_sizes(SCAN_CAP)?;
        let grand: u64 = fs.fields.iter().map(|(_, b, _)| *b).sum();
        let scope = if fs.scanned as u64 >= s.docs {
            "all docs".to_string()
        } else {
            format!("sampled {} of {} docs", fs.scanned, s.docs)
        };
        println!("\n  Stored text by field ({scope}, uncompressed):");
        println!(
            "  {:<14} {:>11} {:>7}  {:>10}",
            "field", "total", "%", "per doc"
        );
        println!("  {:-<14} {:->11} {:->7}  {:->10}", "", "", "", "");
        for (name, bytes, count) in &fs.fields {
            let pct = if grand > 0 {
                100.0 * *bytes as f64 / grand as f64
            } else {
                0.0
            };
            let avg = bytes.checked_div(*count).unwrap_or(0);
            println!(
                "  {:<14} {:>11} {:>6.1}%  {:>10}",
                name,
                human_size(*bytes),
                pct,
                human_size(avg)
            );
        }
    }
    Ok(())
}

/// Probe a running server's `/health` at `url`; returns true iff it responds 2xx.
/// Self-contained (its own short-timeout HTTP client), so a container HEALTHCHECK
/// can call the binary instead of needing curl in the image.
fn run_health(url: &str) -> bool {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(5)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    match agent.get(url).call() {
        Ok(resp) if resp.status().is_success() => true,
        Ok(resp) => {
            eprintln!("health: {url} -> HTTP {}", resp.status());
            false
        }
        Err(e) => {
            eprintln!("health: {url} -> {e}");
            false
        }
    }
}

/// Re-hash every WACZ registered in the manifest and compare against the SHA-256
/// recorded at index time. Reports each collection as OK / MODIFIED / MISSING
/// and returns `false` if any collection failed its fixity check.
fn run_verify(home: &std::path::Path) -> Result<bool> {
    use indice_lib::collections::{file_sha256, Manifest, Source};

    let index_dir = indice_lib::index::index_dir(home);
    let manifest = Manifest::open(&index_dir)?;
    if manifest.waczs.is_empty() {
        println!("No collections registered in {}", index_dir.display());
        return Ok(true);
    }

    let mut ok = 0usize;
    let mut missing = 0usize;
    let mut modified = 0usize;
    let mut remote = 0usize;

    for col in &manifest.waczs {
        let loc = col.source.location();
        // Remote sources would have to be re-downloaded to re-hash; skip them.
        if matches!(col.source, Source::Url(_)) {
            println!("REMOTE    {} ({loc}) - skipped (not re-fetched)", col.name);
            remote += 1;
            continue;
        }
        let path = col.source.resolve(home).unwrap();
        if !path.exists() {
            println!("MISSING   {} ({loc})", col.name);
            missing += 1;
            continue;
        }
        match file_sha256(&path) {
            Ok(hash) if hash == col.sha256 => {
                println!("OK        {} ({loc})", col.name);
                ok += 1;
            }
            Ok(hash) => {
                println!(
                    "MODIFIED  {} ({loc}) - expected {}… got {}…",
                    col.name,
                    short_hash(&col.sha256),
                    short_hash(&hash),
                );
                modified += 1;
            }
            Err(e) => {
                println!("ERROR     {} ({loc}) - {e}", col.name);
                missing += 1;
            }
        }
    }

    println!("\n{ok} OK, {missing} missing, {modified} modified, {remote} remote (skipped)");
    // Fixity is a different question from agreement: this pass says whether the
    // files still match what was recorded, and says nothing about whether the
    // search index and the manifest list the same crawls.
    println!(
        "(this checks file fixity; run `indice reconcile` to check the index against the manifest)"
    );
    Ok(missing == 0 && modified == 0)
}

/// Report where the index and the manifest disagree. Returns false if the
/// manifest confirms damage, which the caller turns into a non-zero exit.
///
/// Read-only on purpose. Each finding prints the command that repairs it rather
/// than repairing it here: re-indexing is safe and additive, but the other
/// remedy throws away the only surviving copy of a crawl's text, and that is a
/// decision to take one crawl at a time with the file path in view.
fn run_reconcile(
    home: &std::path::Path,
    progress: &dyn indice_lib::index::IndexProgress,
) -> Result<bool> {
    use indice_lib::index::{missing_remedy, orphan_remedy, unrecoverable_remedy, Outcome};

    let report = match indice_lib::index::reconcile(home, progress)? {
        // Not "everything agrees": there is no archive here to disagree. Saying
        // OK would be a lie the default `--home .` makes easy to hit.
        Outcome::NoIndex => {
            println!("No index in {} - nothing to reconcile", home.display());
            return Ok(true);
        }
        Outcome::Checked(report) => report,
    };

    if report.is_consistent() {
        println!(
            "OK  {} crawls, index and manifest agree",
            report.in_manifest
        );
        return Ok(true);
    }

    if !report.orphans.is_empty() {
        println!(
            "ORPHANED DOCUMENTS ({}) - in the search index, absent from the manifest.",
            report.orphans.len()
        );
        println!("These pages appear in search results, but the crawl page 404s.\n");
        for orphan in &report.orphans {
            println!("  {}  {} live page(s)", orphan.crawl_id, orphan.live_pages);
            match (&orphan.source, orphan_remedy(home, orphan)) {
                (Some(source), Some(command)) => {
                    println!("      file still on disk: {}", source.location());
                    println!("      repair: {command}");
                }
                // Nothing on disk hashes to the id, so there is nothing to
                // re-index from and these documents are the crawl. A rebuild is
                // what clears them; `crawl delete` cannot, because it plans
                // from the manifest entry that is missing.
                _ => {
                    println!("      no file on disk hashes to this id, so these documents are");
                    println!("      the only copy of the crawl left. Clearing them discards it.");
                    match unrecoverable_remedy(home, &report) {
                        Some(command) => println!("      clear with: {command}"),
                        None => println!(
                            "      the manifest is empty, so a rebuild would do nothing; \
                             remove {} to clear it",
                            indice_lib::index::index_dir(home).display()
                        ),
                    }
                }
            }
        }
        println!();
    }

    if !report.missing.is_empty() {
        println!(
            "MISSING DOCUMENTS ({}) - in the manifest, absent from the search index.",
            report.missing.len()
        );
        println!("These crawls render, but their pages are not searchable.\n");
        for missing in &report.missing {
            let note = match missing.recorded_pages {
                Some(n) if n > 0 => format!("{n} page(s) recorded at ingest"),
                _ => "no page count recorded, so it may never have had any".to_string(),
            };
            println!("  {}  {} - {note}", missing.crawl_id, missing.name);
            println!("      repair: {}", missing_remedy(home, missing));
        }
        println!();
    }

    let confirmed = report.confirmed_findings();
    println!(
        "{} crawls in the manifest, {} in the index, {confirmed} confirmed finding(s)",
        report.in_manifest, report.in_index
    );
    Ok(confirmed == 0)
}

/// First 8 characters of a hex hash for compact display.
fn short_hash(hash: &str) -> &str {
    hash.get(..8).unwrap_or(hash)
}

fn run_search_url(url: &str, home: &std::path::Path) -> Result<()> {
    use indice_lib::collections::Manifest;
    use indice_lib::wacz::search_cdx;

    let index_dir = indice_lib::index::index_dir(home);
    let manifest = Manifest::open(&index_dir)?;
    if manifest.waczs.is_empty() {
        println!("No collections registered in {}", index_dir.display());
        return Ok(());
    }

    let limit = indice_lib::config::Config::load(home)?.max_member_bytes();
    let mut found_any = false;
    for col in &manifest.waczs {
        // This debugging aid reads the CDX from the local WACZ; skip every remote
        // source (URL / Browsertrix), which has no local file to read — not just
        // `Source::Url`. (Missing this is what made `resolve().unwrap()` below
        // panic on a Browsertrix-sourced crawl.)
        if col.source.is_remote() {
            eprintln!(
                "skipping remote collection {} ({})",
                col.name,
                col.source.location()
            );
            continue;
        }
        let Some(path) = col.source.resolve(home) else {
            continue; // only remote sources lack a local path, and those are skipped above
        };
        if !path.exists() {
            eprintln!("warning: {} not found at {}", col.name, path.display());
            continue;
        }
        let records = search_cdx(&path, url, limit)?;
        if records.is_empty() {
            continue;
        }
        found_any = true;
        println!("Collection: {} ({})", col.name, path.display());
        for r in &records {
            println!("  url:       {}", r.url);
            println!("  timestamp: {}", r.timestamp);
            println!("  status:    {}", r.status);
            println!("  mime:      {}", r.mime);
            println!("  filename:  {}", r.filename);
            println!("  offset:    {}", r.offset);
            println!("  length:    {}", r.length);
            println!();
        }
    }

    if !found_any {
        println!("Not found: {url}");
    }

    Ok(())
}

/// Authenticate to Browsertrix, resolve the org, and import its archived items:
/// download each item's WACZ into `<home>/archive` and index it as a durable
/// local (File) source. `--dry-run` lists what would be imported instead.
///
/// Each WACZ is downloaded via its presigned `replay.json` URL (a flat, single
/// WACZ) rather than the combined per-item `/download` (which can be a nested
/// multi-WACZ), so each WACZ is one crawl. Downloading
/// (rather than streaming in place) keeps replay durable: the presigned URLs
/// expire in ~48 h, so they're an ingest artifact, not a replay source.
/// Options for a Browsertrix import (from the `browsertrix` subcommand).
struct ImportOpts<'a> {
    /// Use the unauthenticated public API (no login) — import a collection the
    /// org has published for anyone to view.
    public: bool,
    /// Import only this Browsertrix collection (its id); `None` = whole org.
    collection: Option<&'a str>,
    /// Import only this archived item by id; `None` = all selected.
    crawl: Option<&'a str>,
    /// Group imports into this indice collection; `None` = one per crawl.
    into: Option<&'a str>,
    /// Import crawls that haven't been QA'd too (default: reviewed-only).
    include_unreviewed: bool,
    /// Minimum QA review rating to import (implies reviewed-only).
    min_review: Option<u8>,
    limit: usize,
    dry_run: bool,
    /// Stream-index without downloading (index-only footprint); replay
    /// re-resolves a fresh presigned URL on demand.
    stream: bool,
    /// Concurrent record fetches while CDX-guided indexing each WACZ; `None`
    /// = per-source default (4 remote, CPU count local).
    concurrency: Option<usize>,
    force: bool,
}

/// Authenticate to Browsertrix, resolve the org, and import its archived items:
/// download each item's WACZ into `<home>/archive` and index it as a durable
/// local (File) source. `--dry-run` lists what would be imported instead.
///
/// By default only crawls a reviewer has QA'd in Browsertrix are imported (see
/// [`passes_review`]); `--include-unreviewed` and `--min-review` adjust that,
/// and naming a single `--crawl` always includes it.
///
/// Each WACZ is downloaded via its presigned `replay.json` URL (a flat, single
/// WACZ) rather than the combined per-item `/download` (which can be a nested
/// multi-WACZ), so each WACZ is one crawl. Downloading
/// (rather than streaming in place) keeps replay durable: the presigned URLs
/// expire in ~48 h, so they're an ingest artifact, not a replay source.
fn run_browsertrix(
    host: &str,
    org: Option<&str>,
    home: &std::path::Path,
    opts: &ImportOpts,
    progress: &dyn indice_lib::index::IndexProgress,
) -> Result<()> {
    use indice_lib::browsertrix::ItemQuery;

    if opts.public {
        return run_browsertrix_public(host, org, home, opts, progress);
    }

    let client = connect(host)?;
    let host = client.host().to_string();
    let orgs = client.orgs().context("listing organizations")?;
    let org = resolve_org(&orgs, org)?;
    tracing::info!(org = %org.name, id = %org.id, "using organization");

    // Resolve --collection (id, slug, or name) to the Browsertrix collection the
    // API's filter needs (by UUID).
    let selected_collection = match opts.collection {
        Some(sel) => {
            let colls = client.collections(&org.id).context("listing collections")?;
            Some(resolve_collection(&colls, sel)?)
        }
        None => None,
    };

    // Where imports land as a indice collection (every crawl belongs to one):
    // an explicit --into wins; otherwise importing a Browsertrix collection
    // yields a indice collection of the same name; otherwise (a whole-org or
    // single-crawl import) fall back to the org name — a meaningful collecting
    // body — rather than scattering singletons.
    let into: &str = opts
        .into
        .or(selected_collection.as_ref().map(|c| c.name.as_str()))
        .unwrap_or(&org.name);

    // Selection is server-side (a collection or a single item); the review
    // filter is applied client-side so we can report what was skipped.
    let query = ItemQuery {
        collection_id: selected_collection.as_ref().map(|c| c.id.as_str()),
        item_id: opts.crawl,
    };
    let items = client
        .items(&org.id, &query)
        .context("listing archived items")?;

    // A single named --crawl is an explicit choice, so import it regardless of
    // its review status.
    let include_unreviewed = opts.include_unreviewed || opts.crawl.is_some();
    let reviewed: Vec<&indice_lib::browsertrix::Item> = items
        .iter()
        .filter(|it| passes_review(it, include_unreviewed, opts.min_review))
        .collect();
    // User-facing status goes to stderr with eprintln (not tracing), so it's
    // visible even in bar mode, where the log level is raised to `warn`.
    let skipped_review = items.len() - reviewed.len();
    if skipped_review > 0 {
        eprintln!(
            "skipping {skipped_review} crawl(s) that aren't QA'd \
             (use --include-unreviewed to import them)"
        );
    }

    let count = if opts.limit == 0 {
        reviewed.len()
    } else {
        opts.limit.min(reviewed.len())
    };
    let selected = &reviewed[..count];

    if opts.dry_run {
        println!(
            "{} item(s) to import from \"{}\" ({}):",
            selected.len(),
            org.name,
            org.slug
        );
        for &item in selected {
            println!(
                "  {:<6} {:>10}  {:>4}  {}  {}",
                if item.is_upload() { "upload" } else { "crawl" },
                indice_lib::server::human_size(item.file_size),
                item.review_status
                    .map_or("—".to_string(), |s| format!("QA{s}")),
                item.id,
                item.name
            );
        }
        if count < reviewed.len() {
            println!(
                "  … {} more (raise --limit to import them)",
                reviewed.len() - count
            );
        }
        return Ok(());
    }

    if selected.is_empty() {
        eprintln!("nothing to import.");
        return Ok(());
    }
    eprintln!(
        "importing {} crawl(s) into {}…",
        selected.len(),
        home.display()
    );

    // Downloads land under the collection's archive subdir so the filesystem is
    // browsable by collection (archive/<slug>/<item-id>/…).
    let archive = indice_lib::index::archive_dir(home).join(indice_lib::collections::slugify(into));
    std::fs::create_dir_all(&archive)
        .with_context(|| format!("creating archive dir {}", archive.display()))?;

    // Incremental sync: skip resources already recorded in the manifest (by
    // host + item + content hash) so re-running against a large account is
    // cheap. `--force` re-imports regardless. `mut` so within-run duplicates are
    // skipped too.
    let mut seen = load_imported(home);

    // Resolves Browsertrix sources for `--stream` (re-resolves a fresh presigned
    // URL at index time). Lazy: unused when downloading.
    let resolver = BrowsertrixResolver::new();

    let mut imported = 0usize;
    let mut skipped = 0usize;
    for &item in selected {
        let resources = client
            .resources(&org.id, item)
            .with_context(|| format!("resolving resources for item {}", item.id))?;
        if resources.is_empty() {
            tracing::warn!(item = %item.name, id = %item.id, "no WACZ resources; skipping");
            continue;
        }
        // Each item's WACZ(s) land in their own subdirectory under archive/, so
        // two items whose resources share a filename can't clobber each other
        // (their crawl id is derived from the path, so a shared path would also
        // merge their manifest entries). The subdir is still under archive/, so
        // it satisfies the "local WACZ lives in archive/" rule.
        let item_dir = archive.join(indice_lib::index::safe_component(&item.id));
        std::fs::create_dir_all(&item_dir)
            .with_context(|| format!("creating {}", item_dir.display()))?;

        for (i, res) in resources.iter().enumerate() {
            let key = (host.clone(), item.id.clone(), res.hash.clone());
            if !opts.force && seen.contains(&key) {
                // Said, not just counted: Browsertrix lists the WACZs in no
                // fixed order, so a resumed import that skipped silently would
                // seem to start over on an unfamiliar one.
                eprintln!("= skipping {}, already imported", res.name);
                skipped += 1;
                continue;
            }

            let size = if res.size > 0 {
                format!(" ({})", indice_lib::server::human_size(res.size))
            } else {
                String::new()
            };

            // pdf-extract writes glyph diagnostics to stdout during indexing;
            // silence it (as `index`/`reindex` do) so it doesn't stomp the bar.
            let crawl_id = if opts.stream {
                // Index-only: record a Browsertrix source (stable identity) and
                // stream it in place; replay/reindex re-resolve a fresh URL.
                let source = indice_lib::collections::Source::Browsertrix {
                    host: host.clone(),
                    org: org.id.clone(),
                    item: item.id.clone(),
                    resource: res.name.clone(),
                };
                eprintln!("↻ streaming {}{size}", res.name);
                // Streamed in place (no download), forced because the
                // importer already decided what to bring in.
                let indexed = indice_lib::index::Ingest::new(home)
                    .name(Some(&item.name))
                    .force(true)
                    .concurrency(opts.concurrency)
                    .resolver(Some(&resolver))
                    .progress(progress)
                    .index_location(&source.location(), into);
                indexed.with_context(|| format!("streaming {}", res.name))?;
                indice_lib::collections::wacz_id(&source)
            } else {
                // Download a durable local copy and index it as a File source.
                let filename =
                    indice_lib::index::safe_wacz_filename(&res.name, &format!("resource-{i}"));
                let dest = item_dir.join(&filename);
                eprintln!("↓ downloading {filename}{size}");
                // Removed again if it fails to index (see `NewArchiveFile`).
                let fresh = indice_lib::index::NewArchiveFile::at(&dest);
                indice_lib::index::download_wacz(&res.path, &dest)?;
                // Already local, so no download; forced for the same reason.
                let indexed = indice_lib::index::Ingest::new(home)
                    .name(Some(&item.name))
                    .force(true)
                    .concurrency(opts.concurrency)
                    .progress(progress)
                    .index_location(&dest.to_string_lossy(), into);
                indexed.with_context(|| format!("indexing {}", dest.display()))?;
                fresh.keep();
                let abs = dest.canonicalize().unwrap_or(dest.clone());
                indice_lib::collections::wacz_id(&indice_lib::collections::Source::for_file(
                    &abs, home,
                ))
            };

            // Record provenance so a later run can skip this resource, and carry
            // the QA review rating (DACS Appraisal signal) onto the crawl.
            indice_lib::index::set_browsertrix_provenance_by_id(
                home,
                &crawl_id,
                &host,
                &item.id,
                &res.hash,
                item.review_status,
            )
            .context("recording provenance")?;
            seen.insert(key);
            imported += 1;
        }
    }

    // Seed the indice collection's finding aid from the Browsertrix metadata
    // (fill-gaps: only empty fields, so re-syncing never clobbers curator edits).
    let fields = browsertrix_collection_fields(&org, selected_collection.as_ref());
    if !fields.is_empty() {
        indice_lib::index::seed_collection(home, into, &fields)
            .context("seeding collection metadata")?;
    }

    eprintln!(
        "done: imported {imported} crawl(s){}",
        if skipped > 0 {
            format!(", skipped {skipped} already up to date")
        } else {
            String::new()
        }
    );
    Ok(())
}

/// Import a **public** Browsertrix collection — one an org has published for
/// anyone to view — without credentials, via the unauthenticated public API:
/// list the org's public collections, then pull each collection's WACZs from
/// its public `replay.json` and download + index them like the authenticated
/// path. Downloading a durable copy is the only mode here — `--stream` would
/// need replay to re-resolve public presigned URLs (a follow-up).
fn run_browsertrix_public(
    host: &str,
    org: Option<&str>,
    home: &std::path::Path,
    opts: &ImportOpts,
    progress: &dyn indice_lib::index::IndexProgress,
) -> Result<()> {
    use indice_lib::browsertrix::Client;

    let Some(org_slug) = org else {
        anyhow::bail!("--public needs --org <slug> (the public org's slug, e.g. `usgov-archive`)");
    };
    if opts.crawl.is_some() {
        anyhow::bail!("--crawl isn't supported with --public; select a --collection instead");
    }

    let client = Client::public(host);
    let host = client.host().to_string();
    let (org_meta, colls) = client
        .public_collections(org_slug)
        .with_context(|| format!("listing public collections for org \"{org_slug}\""))?;
    if colls.is_empty() {
        eprintln!("no public collections found for org \"{org_slug}\".");
        return Ok(());
    }

    // A specific --collection, else every public collection in the org.
    let selected: Vec<indice_lib::browsertrix::Collection> = match opts.collection {
        Some(sel) => vec![resolve_collection(&colls, sel)?],
        None => colls,
    };

    if opts.dry_run {
        println!(
            "{} public collection(s) to import from \"{org_slug}\":",
            selected.len()
        );
        for c in &selected {
            println!("  {:<24} {}", c.slug, c.name);
        }
        return Ok(());
    }

    let mut seen = load_imported(home);
    let mut imported = 0usize;
    let mut skipped = 0usize;
    // Re-resolves a public source to a fresh presigned URL for `--stream`
    // (index-only) mode; unused when downloading.
    let resolver = BrowsertrixResolver::new();

    'collections: for coll in &selected {
        // Each Browsertrix collection becomes a indice collection. --into only
        // makes sense when importing a single collection; otherwise use each
        // collection's own name.
        let into: &str = opts
            .into
            .filter(|_| selected.len() == 1)
            .unwrap_or(coll.name.as_str());

        // The public replay.json is addressed by org id; it rides on each
        // collection, with the org profile as a fallback.
        let oid = coll.oid.as_deref().unwrap_or(org_meta.id.as_str());
        if oid.is_empty() {
            anyhow::bail!(
                "public collection \"{}\" has no org id; cannot resolve its WACZs",
                coll.slug
            );
        }
        let resources = client
            .public_collection_resources(oid, &coll.id)
            .with_context(|| format!("resolving public WACZs for \"{}\"", coll.slug))?;
        if resources.is_empty() {
            eprintln!("collection \"{}\" has no public WACZs; skipping", coll.slug);
            continue;
        }

        let archive =
            indice_lib::index::archive_dir(home).join(indice_lib::collections::slugify(into));
        std::fs::create_dir_all(&archive)
            .with_context(|| format!("creating archive dir {}", archive.display()))?;
        eprintln!(
            "importing {} WACZ(s) from \"{}\" into {}…",
            resources.len(),
            coll.name,
            home.display()
        );

        for (i, res) in resources.iter().enumerate() {
            // --limit caps how many WACZs this run imports (0 = no cap) — handy
            // for sampling a large public collection (some have dozens of WACZs).
            if opts.limit != 0 && imported >= opts.limit {
                break 'collections;
            }
            // A public collection's resources are per-crawl; dedup on the crawl
            // id (falling back to the filename when the API omits it).
            let item_id = if res.crawl_id.is_empty() {
                res.name.clone()
            } else {
                res.crawl_id.clone()
            };
            let key = (host.clone(), item_id.clone(), res.hash.clone());
            if !opts.force && seen.contains(&key) {
                // Said, not just counted: the public API lists a collection's
                // WACZs in no fixed order, so a resumed import that skipped
                // silently would seem to start over on an unfamiliar one.
                eprintln!("= skipping {}, already imported", res.name);
                skipped += 1;
                continue;
            }

            let size = if res.size > 0 {
                format!(" ({})", indice_lib::server::human_size(res.size))
            } else {
                String::new()
            };
            let display = res.name.trim_end_matches(".wacz");

            let crawl_id = if opts.stream {
                // Index-only: record a public Browsertrix source (stable identity)
                // and stream it; replay/reindex re-resolve a fresh public URL.
                let source = indice_lib::collections::Source::BrowsertrixPublic {
                    host: host.clone(),
                    org: oid.to_string(),
                    collection: coll.id.clone(),
                    resource: res.name.clone(),
                };
                eprintln!("↻ streaming {}{size}", res.name);
                // Streamed in place (no download), forced because the
                // importer already decided what to bring in.
                let indexed = indice_lib::index::Ingest::new(home)
                    .name(Some(display))
                    .force(true)
                    .concurrency(opts.concurrency)
                    .resolver(Some(&resolver))
                    .progress(progress)
                    .index_location(&source.location(), into);
                indexed.with_context(|| format!("streaming {}", res.name))?;
                indice_lib::collections::wacz_id(&source)
            } else {
                // Each crawl's WACZ lands in its own subdir so shared filenames
                // can't collide (mirrors the authenticated path).
                let item_dir = archive.join(indice_lib::index::safe_component(&item_id));
                std::fs::create_dir_all(&item_dir)
                    .with_context(|| format!("creating {}", item_dir.display()))?;
                let filename =
                    indice_lib::index::safe_wacz_filename(&res.name, &format!("resource-{i}"));
                let dest = item_dir.join(&filename);
                eprintln!("↓ downloading {filename}{size}");
                // Removed again if it fails to index (see `NewArchiveFile`).
                let fresh = indice_lib::index::NewArchiveFile::at(&dest);
                indice_lib::index::download_wacz(&res.path, &dest)?;
                // Already local, so no download; forced for the same reason.
                let indexed = indice_lib::index::Ingest::new(home)
                    .name(Some(display))
                    .force(true)
                    .concurrency(opts.concurrency)
                    .progress(progress)
                    .index_location(&dest.to_string_lossy(), into);
                indexed.with_context(|| format!("indexing {}", dest.display()))?;
                fresh.keep();
                let abs = dest.canonicalize().unwrap_or(dest.clone());
                indice_lib::collections::wacz_id(&indice_lib::collections::Source::for_file(
                    &abs, home,
                ))
            };

            // Public replay.json carries no QA rating, so provenance records the
            // Browsertrix identity without a review status.
            indice_lib::index::set_browsertrix_provenance_by_id(
                home, &crawl_id, &host, &item_id, &res.hash, None,
            )
            .context("recording provenance")?;
            seen.insert(key);
            imported += 1;
        }

        // Seed the finding aid from the public org + collection metadata
        // (fill-gaps, so a re-sync never clobbers curator edits).
        let fields = browsertrix_collection_fields(&org_meta, Some(coll));
        if !fields.is_empty() {
            indice_lib::index::seed_collection(home, into, &fields)
                .context("seeding collection metadata")?;
        }
    }

    eprintln!(
        "done: imported {imported} WACZ(s){}",
        if skipped > 0 {
            format!(", skipped {skipped} already up to date")
        } else {
            String::new()
        }
    );
    Ok(())
}

/// Build the finding-aid seed for the indice collection from Browsertrix
/// metadata: the org is the collecting body (→ `creator`), and the selected
/// Browsertrix collection (when one was chosen) supplies scope/abstract/subjects/
/// dates. `access` is deliberately *not* mapped to rights (visibility ≠ reuse
/// license). All fill-gaps via [`index::seed_collection`].
fn browsertrix_collection_fields(
    org: &indice_lib::browsertrix::Org,
    coll: Option<&indice_lib::browsertrix::Collection>,
) -> indice_lib::collections::CollectionFields {
    let nonblank = |o: &Option<String>| {
        o.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    // Creator: the org name, with its website appended when set.
    let creator = {
        let name = org.name.trim();
        (!name.is_empty()).then(|| match nonblank(&org.website) {
            Some(url) => format!("{name} ({url})"),
            None => name.to_string(),
        })
    };

    let mut fields = indice_lib::collections::CollectionFields {
        creator,
        ..Default::default()
    };
    if let Some(c) = coll {
        fields.narrative = nonblank(&c.description);
        fields.description = nonblank(&c.caption);
        fields.subjects = (!c.tags.is_empty()).then(|| c.tags.clone());
        fields.dates = date_range(c.date_earliest.as_deref(), c.date_latest.as_deref());
    }
    fields
}

/// A human coverage-date string from a Browsertrix collection's ISO date range:
/// the years, e.g. `2022–2023` (or just `2022` when they match / only one is set).
fn date_range(earliest: Option<&str>, latest: Option<&str>) -> Option<String> {
    let year = |d: Option<&str>| d.and_then(indice_lib::index::year_prefix);
    match (year(earliest), year(latest)) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(a), Some(b)) => Some(format!("{a}\u{2013}{b}")),
        (Some(y), None) | (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// Resolve a `--collection` value (a Browsertrix collection id, slug, or name)
/// to the collection — we need its UUID for the API's item filter and its name
/// to default the indice target collection. Mirrors [`resolve_org`].
fn resolve_collection(
    colls: &[indice_lib::browsertrix::Collection],
    want: &str,
) -> Result<indice_lib::browsertrix::Collection> {
    colls
        .iter()
        .find(|c| c.id == want || c.slug == want || c.name == want)
        .cloned()
        .ok_or_else(|| {
            let slugs = colls
                .iter()
                .map(|c| c.slug.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::anyhow!("no collection matching \"{want}\"; available: {slugs}")
        })
}

/// Whether an item passes the QA-review filter. Reviewed-only is the default;
/// `include_unreviewed` lets everything through, and `min_review` (which implies
/// reviewed-only) requires at least that rating.
fn passes_review(
    item: &indice_lib::browsertrix::Item,
    include_unreviewed: bool,
    min_review: Option<u8>,
) -> bool {
    if include_unreviewed {
        return true;
    }
    match item.review_status {
        Some(s) => min_review.is_none_or(|m| s >= m),
        None => false,
    }
}

/// Load the set of already-imported Browsertrix resources — `(host, item_id,
/// resource_hash)` — from the manifest, for incremental-sync skip checks.
/// Returns empty when there's no manifest yet.
fn load_imported(home: &std::path::Path) -> std::collections::HashSet<(String, String, String)> {
    use indice_lib::collections::Manifest;

    let index_dir = indice_lib::index::index_dir(home);
    Manifest::open(&index_dir)
        .map(|m| {
            m.waczs
                .iter()
                .filter_map(|w| w.browsertrix.as_ref())
                .map(|b| (b.host.clone(), b.item_id.clone(), b.resource_hash.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Build a Browsertrix client from environment credentials, so secrets never
/// appear in argv. A `BROWSERTRIX_TOKEN` (an existing JWT) short-circuits login;
/// otherwise `BROWSERTRIX_USER` + `BROWSERTRIX_PASSWORD` are used.
fn connect(host: &str) -> Result<indice_lib::browsertrix::Client> {
    use indice_lib::browsertrix::Client;

    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some(token) = env("BROWSERTRIX_TOKEN") {
        return Ok(Client::with_token(host, &token));
    }
    match (env("BROWSERTRIX_USER"), env("BROWSERTRIX_PASSWORD")) {
        (Some(user), Some(password)) => {
            Client::login(host, &user, &password).context("logging in to Browsertrix")
        }
        _ => anyhow::bail!(
            "set BROWSERTRIX_USER and BROWSERTRIX_PASSWORD (or BROWSERTRIX_TOKEN) in the \
             environment to authenticate — they're read from the environment so credentials \
             stay out of the command line"
        ),
    }
}

/// Whether Browsertrix credentials are present in the environment (a token, or a
/// user+password), without attempting a login — used to decide whether to offer
/// the management UI's Browsertrix import.
fn browsertrix_configured() -> bool {
    let set = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).is_some();
    set("BROWSERTRIX_TOKEN") || (set("BROWSERTRIX_USER") && set("BROWSERTRIX_PASSWORD"))
}

/// Supplies authenticated Browsertrix clients to the server's import UI from the
/// same env credentials as [`connect`], keeping secrets in the binary (out of
/// `indice-lib`). Defaults the host to app.browsertrix.com when unspecified.
struct EnvBrowsertrix;

impl indice_lib::browsertrix::BrowsertrixProvider for EnvBrowsertrix {
    fn client(&self) -> Result<indice_lib::browsertrix::Client> {
        // The host is server-configured (never client-supplied), so the browser
        // can't point the server's credentials at an arbitrary instance.
        let host = std::env::var("BROWSERTRIX_HOST")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| "https://app.browsertrix.com".to_string());
        connect(&host)
    }
}

// ── Archive-It import ──────────────────────────────────────────────────────

/// Options for an Archive-It import run (see `ImportCmd::ArchiveIt`).
struct ArchiveItOpts<'a> {
    collection: Option<i64>,
    crawl: Option<i64>,
    into: Option<&'a str>,
    crawl_time_after: Option<&'a str>,
    crawl_time_before: Option<&'a str>,
    limit: usize,
    dry_run: bool,
    force: bool,
    include_deleted: bool,
}

/// Build an Archive-It client from environment credentials (basic auth), so
/// secrets never appear in argv.
fn connect_archiveit(host: &str) -> Result<indice_lib::archiveit::Client> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match (env("ARCHIVEIT_USER"), env("ARCHIVEIT_PASSWORD")) {
        (Some(user), Some(password)) => {
            Ok(indice_lib::archiveit::Client::new(host, &user, &password))
        }
        _ => anyhow::bail!(
            "set ARCHIVEIT_USER and ARCHIVEIT_PASSWORD in the environment to authenticate — \
             they're read from the environment so credentials stay out of the command line"
        ),
    }
}

/// Whether Archive-It credentials are present, so the server only mounts a
/// working import endpoint when it can actually authenticate.
fn archiveit_configured() -> bool {
    let set = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).is_some();
    set("ARCHIVEIT_USER") && set("ARCHIVEIT_PASSWORD")
}

/// Supplies authenticated Archive-It clients to the server's import UI from the
/// same env credentials as [`connect_archiveit`], keeping secrets in the binary.
/// The host is server-configured (`ARCHIVEIT_HOST`, default the public host), so
/// the browser can't point the server's credentials at an arbitrary instance.
struct EnvArchiveIt;

impl indice_lib::archiveit::ArchiveItProvider for EnvArchiveIt {
    fn client(&self) -> Result<indice_lib::archiveit::Client> {
        let host = std::env::var("ARCHIVEIT_HOST")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| indice_lib::archiveit::DEFAULT_HOST.to_string());
        connect_archiveit(&host)
    }
}

/// Drive an Archive-It import: resolve the target collection(s), list their WARC
/// files (WASAPI), and per crawl download → build a WACZ → index (via the shared
/// `archiveit::import_crawls`). `--dry-run` just lists what would be imported.
fn run_archiveit(
    host: &str,
    home: &std::path::Path,
    opts: &ArchiveItOpts,
    progress: &dyn indice_lib::index::IndexProgress,
) -> Result<()> {
    use indice_lib::archiveit::{self, WasapiQuery};

    use std::collections::{BTreeMap, HashMap, HashSet};

    let client = connect_archiveit(host)?;
    // Collection metadata (names + descriptive fields), fetched once to name each
    // crawl's indice collection and seed finding aids. The network phases can be
    // slow (esp. a whole-account run), so narrate them — visible with `-v`, and on
    // stderr for a dry-run so it never looks hung.
    tracing::info!("connecting to Archive-It at {host}; listing collections…");
    if opts.dry_run {
        eprintln!("Listing collections from {host}…");
    }
    let collections = client
        .collections(false)
        .context("listing Archive-It collections")?;
    tracing::info!("found {} collection(s)", collections.len());
    let by_id: HashMap<i64, archiveit::Collection> =
        collections.into_iter().map(|c| (c.id, c)).collect();

    // Selection is crawl-centric: WASAPI lists the WARC files, and --collection /
    // --crawl / crawl-time are filters (mirroring how Browsertrix's --collection
    // filters its item listing). A crawl in no Archive-It collection is reached
    // just like any other.
    let query = WasapiQuery {
        collection: opts.collection,
        crawl: opts.crawl,
        crawl_time_after: opts.crawl_time_after,
        crawl_time_before: opts.crawl_time_before,
    };
    tracing::info!("listing WARC files (WASAPI)…");
    if opts.dry_run {
        eprintln!("Listing WARC files (large accounts/collections page slowly)…");
    }
    let files = client
        .webdata(&query)
        .context("listing WARC files (WASAPI)")?;
    let mut plans = archiveit::plan_crawls(files);

    // Filter by crawl status from the Partner API (WASAPI has none): skip crawls
    // Archive-It marks deleted (unless --include-deleted) and any that didn't
    // finish. A crawl with no crawl_job row is kept (don't over-exclude on a
    // missing record).
    tracing::info!("listing crawl status (Partner API crawl_job)…");
    let jobs: HashMap<i64, archiveit::CrawlJob> = client
        .crawl_jobs(opts.collection)
        .context("listing Archive-It crawl jobs")?
        .into_iter()
        .map(|j| (j.id, j))
        .collect();
    let (mut deleted_skipped, mut unfinished_skipped) = (0usize, 0usize);
    plans.retain(|p| match jobs.get(&p.crawl_id) {
        Some(j) if j.is_deleted() && !opts.include_deleted => {
            deleted_skipped += 1;
            false
        }
        Some(j) if !j.is_finished() => {
            unfinished_skipped += 1;
            false
        }
        _ => true,
    });
    if deleted_skipped > 0 || unfinished_skipped > 0 {
        tracing::info!(
            deleted = deleted_skipped,
            unfinished = unfinished_skipped,
            "skipped crawls by status"
        );
        eprintln!(
            "Skipped {deleted_skipped} deleted and {unfinished_skipped} unfinished crawl(s)\
             {}.",
            if opts.include_deleted {
                ""
            } else {
                " (use --include-deleted to include deleted)"
            }
        );
    }

    // A crawl's Archive-It collection id (from its files); `None` = uncollected.
    let plan_collection = |p: &archiveit::CrawlPlan| p.files.iter().find_map(|f| f.collection);

    if opts.limit > 0 {
        // Cap *per Archive-It collection* (as --help/README promise), not
        // globally: keep the first N crawls (lowest crawl-id) of each collection,
        // so a whole-account run doesn't starve later collections.
        let mut kept: HashMap<i64, usize> = HashMap::new();
        plans.retain(|p| {
            let n = kept.entry(plan_collection(p).unwrap_or(0)).or_insert(0);
            *n += 1;
            *n <= opts.limit
        });
    }
    if plans.is_empty() {
        println!("No crawls match the selection.");
        return Ok(());
    }

    if opts.dry_run {
        // Group by Archive-It collection (uncollected under id 0) and list.
        let mut by_coll: BTreeMap<i64, Vec<&archiveit::CrawlPlan>> = BTreeMap::new();
        for p in &plans {
            by_coll
                .entry(plan_collection(p).unwrap_or(0))
                .or_default()
                .push(p);
        }
        for (cid, group) in &by_coll {
            let label = if *cid == 0 {
                "(uncollected — needs --into to import)".to_string()
            } else {
                by_id
                    .get(cid)
                    .map(|c| format!("{cid} \"{}\"", c.name))
                    .unwrap_or_else(|| cid.to_string())
            };
            let warcs: usize = group.iter().map(|p| p.files.len()).sum();
            println!(
                "Collection {label}: {} crawl(s), {warcs} WARC file(s)",
                group.len()
            );
            for p in group {
                println!("  crawl {} — {} WARC file(s)", p.crawl_id, p.files.len());
                for f in &p.files {
                    println!(
                        "    {}  {}  {}",
                        f.filename,
                        indice_lib::server::human_size(f.size),
                        f.crawl_time.as_deref().unwrap_or("")
                    );
                }
            }
        }
        return Ok(());
    }

    // Assign each crawl an indice collection: --into wins; else the crawl's
    // Archive-It collection name; else (uncollected, no --into) skip it.
    let mut groups: BTreeMap<String, Vec<archiveit::CrawlPlan>> = BTreeMap::new();
    let mut uncollected = 0usize;
    for p in plans {
        let into = match (opts.into, plan_collection(&p)) {
            (Some(name), _) => name.to_string(),
            (None, Some(cid)) => by_id
                .get(&cid)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| format!("Archive-It collection {cid}")),
            (None, None) => {
                uncollected += 1;
                continue;
            }
        };
        groups.entry(into).or_default().push(p);
    }

    // The crawl_job + collection records, for status/dates and for embedding each
    // crawl's `archiveit.crawl` / `archiveit.collection` provenance in its WACZ.
    let catalog = archiveit::Catalog {
        crawl_jobs: jobs,
        collections: by_id,
    };

    for (into, group) in &groups {
        // Seed the finding aid from the Archive-It collection only when this
        // indice collection maps 1:1 to one (not a user --into catch-all that
        // merges several); always record the crawl-time date range.
        let ait_ids: HashSet<i64> = group.iter().filter_map(&plan_collection).collect();
        let mut fields = if opts.into.is_none() && ait_ids.len() == 1 {
            catalog
                .collections
                .get(ait_ids.iter().next().unwrap())
                .map(archiveit::collection_fields)
                .unwrap_or_default()
        } else {
            indice_lib::collections::CollectionFields::default()
        };
        fields.dates = archiveit::crawl_year_range(group);
        let outcome = archiveit::import_crawls(
            &client,
            &indice_lib::index::Ingest::new(home).progress(progress),
            into,
            group,
            &fields,
            &catalog,
            opts.force,
        )?;
        tracing::info!(
            collection = %into,
            imported = outcome.imported,
            skipped = outcome.skipped,
            "imported into indice collection"
        );
    }

    if uncollected > 0 {
        let msg = format!(
            "{uncollected} crawl(s) aren't in an Archive-It collection and were skipped — \
             re-run with --into <NAME> (optionally --crawl <id>) to import them."
        );
        tracing::warn!("{msg}");
        eprintln!("{msg}");
    }
    Ok(())
}

/// Resolves stored Browsertrix sources (`Source::Browsertrix`) to fresh presigned
/// URLs, for both indexing (`import --stream`, `reindex`) and replay (`serve`).
/// Logs in lazily per host with the same env credentials as [`connect`] and
/// caches the client, so no login happens unless a Browsertrix source is
/// actually encountered.
struct BrowsertrixResolver {
    clients: std::sync::Mutex<
        std::collections::HashMap<String, std::sync::Arc<indice_lib::browsertrix::Client>>,
    >,
}

impl BrowsertrixResolver {
    fn new() -> Self {
        Self {
            clients: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// The item's WACZ resources, with fresh presigned URLs, using the cached
    /// client for `host` (logging in if there's none).
    ///
    /// The lock is held only to look the client up or put it in, never across
    /// a request to Browsertrix, so one slow host or item doesn't hold up the
    /// lookups for others. Two first lookups at once may each log in; the
    /// later login is the one kept.
    fn try_item(
        &self,
        host: &str,
        org: &str,
        item: &str,
    ) -> Result<Vec<indice_lib::browsertrix::Resource>> {
        let cached = self.clients.lock().unwrap().get(host).cloned();
        let client = match cached {
            Some(client) => client,
            None => {
                let client = std::sync::Arc::new(connect(host)?);
                self.clients
                    .lock()
                    .unwrap()
                    .insert(host.to_string(), client.clone());
                client
            }
        };
        client.item_resources(org, item)
    }
}

impl indice_lib::index::SourceResolver for BrowsertrixResolver {
    fn resolve(&self, source: &indice_lib::collections::Source) -> Result<String> {
        self.resolve_all(source)?
            .into_iter()
            .find(|r| &r.source == source)
            .map(|r| r.url)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "WACZ resource {} not found in Browsertrix",
                    source.location()
                )
            })
    }

    /// Every WACZ of the item or public collection `source` is in: one
    /// Browsertrix lookup returns them all, so the server caches them all.
    fn resolve_all(
        &self,
        source: &indice_lib::collections::Source,
    ) -> Result<Vec<indice_lib::index::Resolved>> {
        use indice_lib::collections::Source;
        let resolved =
            |r: indice_lib::browsertrix::Resource, source: Source| indice_lib::index::Resolved {
                source,
                expires: r.expires(),
                url: r.path,
            };
        match source {
            Source::Browsertrix {
                host, org, item, ..
            } => {
                let resources = match self.try_item(host, org, item) {
                    Ok(r) => r,
                    // The cached login may have gone stale (Browsertrix JWTs
                    // expire well under a long-lived server's lifetime). Drop it
                    // and retry once with a fresh login before giving up. Any
                    // non-auth failure just fails again and surfaces here.
                    Err(first) => {
                        tracing::debug!(%host, error = %first, "Browsertrix resolve failed; re-authenticating and retrying");
                        self.clients.lock().unwrap().remove(host);
                        self.try_item(host, org, item)
                            .with_context(|| format!("resolving Browsertrix item {item}"))?
                    }
                };
                Ok(resources
                    .into_iter()
                    .map(|r| {
                        let source = Source::Browsertrix {
                            host: host.clone(),
                            org: org.clone(),
                            item: item.clone(),
                            resource: r.name.clone(),
                        };
                        resolved(r, source)
                    })
                    .collect())
            }
            // Public sources need no credentials and no cached client: a new
            // public client per call is cheap (no login).
            Source::BrowsertrixPublic {
                host,
                org,
                collection,
                ..
            } => {
                let resources = indice_lib::browsertrix::Client::public(host)
                    .public_collection_resources(org, collection)
                    .with_context(|| {
                        format!("resolving public Browsertrix collection {collection}")
                    })?;
                Ok(resources
                    .into_iter()
                    .map(|r| {
                        let source = Source::BrowsertrixPublic {
                            host: host.clone(),
                            org: org.clone(),
                            collection: collection.clone(),
                            resource: r.name.clone(),
                        };
                        resolved(r, source)
                    })
                    .collect())
            }
            _ => anyhow::bail!("resolver only handles Browsertrix sources"),
        }
    }
}

/// Choose the org to import from. With `want` (a slug or id), match it exactly;
/// otherwise use the sole org, erroring if there are none or several.
fn resolve_org(
    orgs: &[indice_lib::browsertrix::Org],
    want: Option<&str>,
) -> Result<indice_lib::browsertrix::Org> {
    let slugs = || {
        orgs.iter()
            .map(|o| o.slug.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match want {
        Some(w) => orgs
            .iter()
            .find(|o| o.slug == w || o.id == w)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no org matching \"{w}\"; available: {}", slugs())),
        None => match orgs {
            [] => anyhow::bail!("no organizations are available for this account"),
            [only] => Ok(only.clone()),
            _ => anyhow::bail!("several orgs are available; pass --org <slug>: {}", slugs()),
        },
    }
}

#[cfg(test)]
mod tests {
    /// No log field can split a line or carry an escape to the terminal,
    /// whatever `RUST_LOG` lets through: rmcp puts what a client sent (a
    /// JSON-RPC id, say) into fields, as a span's or an event's.
    #[test]
    fn log_fields_hold_no_control_characters() {
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let sink = Sink(Arc::default());
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .fmt_fields(super::EscapedFields::default())
            .event_format(super::ColorLineFormat::default())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("request", path = %"/a\nb");
            let _in = span.enter();
            tracing::warn!(id = %"1\nFORGED \x1b[2J", "rejected {}", "c\rd");
        });
        let text = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        assert_eq!(text.matches('\n').count(), 1, "{text:?}");
        let line = text.strip_suffix('\n').unwrap();
        assert!(!line.chars().any(char::is_control), "{text:?}");
        // Escaped, not dropped: the operator still sees what was sent.
        assert!(line.contains(r"id=1\nFORGED \u{1b}[2J"), "{text:?}");
        assert!(line.contains(r"rejected c\rd"), "{text:?}");
        assert!(line.contains(r"path=/a\nb"), "{text:?}");
    }

    use super::parse_source_lines;
    use super::{passes_review, resolve_collection, resolve_org};
    use indice_lib::browsertrix::{Collection, Item, Org};

    #[test]
    fn date_range_years() {
        use super::date_range;
        assert_eq!(
            date_range(Some("2022-01-01"), Some("2023-12-31")).as_deref(),
            Some("2022\u{2013}2023")
        );
        assert_eq!(
            date_range(Some("2022-01-01"), Some("2022-06-01")).as_deref(),
            Some("2022")
        );
        assert_eq!(
            date_range(Some("2022-01-01"), None).as_deref(),
            Some("2022")
        );
        assert_eq!(
            date_range(None, Some("2023-01-01")).as_deref(),
            Some("2023")
        );
        assert_eq!(date_range(None, None), None);
        assert_eq!(date_range(Some("garbage"), None), None);
    }

    fn item(review: Option<u8>) -> Item {
        Item {
            id: "x".into(),
            name: "n".into(),
            item_type: "crawl".into(),
            file_size: 0,
            review_status: review,
            finished: None,
            created: None,
        }
    }

    fn org(id: &str, slug: &str) -> Org {
        Org {
            id: id.to_string(),
            slug: slug.to_string(),
            name: format!("{slug} name"),
            ..Default::default()
        }
    }

    #[test]
    fn resolve_org_uses_the_sole_org_by_default() {
        let orgs = vec![org("o1", "gov")];
        assert_eq!(resolve_org(&orgs, None).unwrap().id, "o1");
    }

    #[test]
    fn resolve_org_requires_a_choice_when_several_exist() {
        let orgs = vec![org("o1", "gov"), org("o2", "edu")];
        let err = resolve_org(&orgs, None).err().unwrap().to_string();
        assert!(err.contains("several"), "{err}");
        assert!(err.contains("gov") && err.contains("edu"), "{err}");
    }

    #[test]
    fn resolve_org_matches_slug_or_id() {
        let orgs = vec![org("o1", "gov"), org("o2", "edu")];
        assert_eq!(resolve_org(&orgs, Some("edu")).unwrap().id, "o2");
        assert_eq!(resolve_org(&orgs, Some("o1")).unwrap().slug, "gov");
    }

    #[test]
    fn resolve_org_errors_on_unknown_org() {
        let orgs = vec![org("o1", "gov")];
        let err = resolve_org(&orgs, Some("nope")).err().unwrap().to_string();
        assert!(err.contains("nope") && err.contains("gov"), "{err}");
    }

    #[test]
    fn resolve_collection_matches_id_slug_or_name() {
        let colls = vec![
            Collection {
                id: "uuid-1".into(),
                slug: "gov-arc".into(),
                name: "US Gov".into(),
                ..Default::default()
            },
            Collection {
                id: "uuid-2".into(),
                slug: "edu".into(),
                name: "Universities".into(),
                ..Default::default()
            },
        ];
        assert_eq!(resolve_collection(&colls, "gov-arc").unwrap().id, "uuid-1");
        assert_eq!(resolve_collection(&colls, "uuid-2").unwrap().id, "uuid-2");
        assert_eq!(
            resolve_collection(&colls, "Universities").unwrap().id,
            "uuid-2"
        );

        let err = resolve_collection(&colls, "nope")
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("nope") && err.contains("gov-arc"), "{err}");
    }

    #[test]
    fn passes_review_defaults_to_reviewed_only() {
        // Default: reviewed passes, unreviewed is skipped.
        assert!(passes_review(&item(Some(3)), false, None));
        assert!(!passes_review(&item(None), false, None));
    }

    #[test]
    fn passes_review_include_unreviewed_lets_everything_through() {
        assert!(passes_review(&item(None), true, None));
        assert!(passes_review(&item(Some(1)), true, None));
    }

    #[test]
    fn passes_review_min_review_is_a_threshold() {
        assert!(passes_review(&item(Some(5)), false, Some(4)));
        assert!(passes_review(&item(Some(4)), false, Some(4)));
        assert!(!passes_review(&item(Some(3)), false, Some(4)));
        assert!(!passes_review(&item(None), false, Some(4)));
    }

    #[test]
    fn parse_source_lines_skips_blanks_and_comments_and_trims() {
        let text = "\
# a list of WACZs
archive/one.wacz

  archive/two.wacz  
https://ex.org/three.wacz
   # indented comment
";
        assert_eq!(
            parse_source_lines(text),
            vec![
                "archive/one.wacz".to_string(),
                "archive/two.wacz".to_string(),
                "https://ex.org/three.wacz".to_string(),
            ]
        );
    }

    #[test]
    fn parse_source_lines_empty_input_yields_nothing() {
        assert!(parse_source_lines("").is_empty());
        assert!(parse_source_lines("# only a comment\n\n").is_empty());
    }
}
