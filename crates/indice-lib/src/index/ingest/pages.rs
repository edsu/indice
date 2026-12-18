//! Reading one WACZ into page documents: the read/extract/merge engine.
//!
//! [`index`] is the only door — give it a [`WaczAccess`] and it picks the right
//! strategy (flatten a nested multi-WACZ, CDX-guided streaming, or a full scan),
//! caches a thumbnail, and returns the [`CrawlStats`] the manifest needs. The
//! rest of the module is that machinery: fetching the records the CDX points at,
//! turning WARC records into [`RawRecord`]s, and merging them into one document
//! per URL.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rayon::prelude::*;
use tracing::{debug, info};

use crate::http_range::{RangeFetch, RangeReader};
use crate::index::{IndexProgress, Phase};
use crate::search::{extract_html_text, utf8_prefix, SearchIndex};
use crate::wacz::{extract_warc_from_wacz, iter_warc_paths};
use crate::warc::{iter_records, WarcRecord, Warcinfo};

use super::acquire::local_warcs_streamable;
use super::WaczAccess;

/// Which crawl (and collection) the documents being written belong to, and the
/// index they go into.
///
/// Every page-indexing function needs exactly this quartet, so it travels as one
/// named value rather than four parallel arguments — three of which are `&str`
/// in a fixed order, an easy thing to transpose and (because the manifest would
/// still be correct) an easy thing not to notice. Naming the fields at each
/// construction site is what makes that mistake visible; the guard is
/// `tests/integration.rs::a_page_document_is_tagged_with_its_own_crawl_and_collection`.
///
/// `Copy`, so a callee can destructure it and keep using the bare names.
#[derive(Clone, Copy)]
pub(super) struct Docs<'a> {
    /// The crawl's id, tagged on each page as `crawl_id`.
    pub crawl_id: &'a str,
    /// The crawl's display name, tagged as `crawl_name`.
    pub crawl_name: &'a str,
    /// The curated collection id (slug) the crawl belongs to.
    pub collection: &'a str,
    pub search: &'a Mutex<SearchIndex>,
    /// The most to inflate of any one WACZ member (`index.max_member_mb`). See
    /// [`crate::wacz::DEFAULT_MEMBER_LIMIT`].
    pub read_limit: u64,
    /// The most of one page to read for its text (`index.max_extract_mb`).
    /// See [`record_to_raw`].
    pub extract_limit: usize,
    /// What extracting one PDF may cost (`index.pdf_memory_mb`,
    /// `index.pdf_timeout_secs`). See [`crate::pdf`].
    pub pdf: crate::pdf::PdfLimits,
    /// What this WACZ may write to temp files. See [`crate::wacz::Scratch`].
    pub scratch: &'a crate::wacz::Scratch,
}

/// Everything the page-indexing pass needs beyond the WACZ itself: which crawl
/// and collection the pages belong to, where to write them, how wide to fan out,
/// and where a representative thumbnail should land.
pub(super) struct Ctx<'a> {
    pub docs: Docs<'a>,
    pub workers: usize,
    pub thumbs_dir: &'a Path,
    pub pinned_thumb: &'a Path,
    pub main_page_url: Option<&'a str>,
    pub progress: &'a dyn IndexProgress,
}

/// Index every page in one WACZ.
///
/// A nested multi-WACZ is detected and flattened first (see [`index_nested`]).
/// Otherwise the WACZ is read CDX-guided when its WARCs are Stored — remotely
/// over HTTP ranges, locally over the file — and only falls back to scanning
/// every WARC record when it can't be.
pub(super) fn index(access: &WaczAccess, ctx: &Ctx) -> Result<CrawlStats> {
    if let Some(nested) = index_nested(access, ctx)? {
        return Ok(nested);
    }
    match access {
        WaczAccess::Stream { url, fetch } => {
            info!(url = %url, "streaming remote WACZ index (no download)");
            let stream = crate::http_range::HttpFetch::open(url, *fetch)?;
            stream_with_thumbnail(stream, url, ctx)
        }
        WaczAccess::Local { path, .. } => {
            // CDX-guided when the WARCs are Stored (the WACZ spec's SHOULD, always
            // true for Browsertrix output) so a CDX offset maps to a byte
            // position; otherwise fall back to a full scan of every WARC record.
            if local_warcs_streamable(path).unwrap_or(false) {
                let fetch = crate::http_range::FileFetch::open(path)
                    .with_context(|| format!("opening {} for CDX-guided index", path.display()))?;
                stream_with_thumbnail(fetch, &path.display().to_string(), ctx)
            } else {
                // The scan path has no cheap up-front record total, so it stays on
                // the spinner (no determinate bar). Label it "scanning" - it reads
                // every WARC record, unlike the CDX-guided path.
                ctx.progress.phase(&Phase::Scanning);
                index_wacz(path, &ctx.docs)
            }
        }
    }
}

/// The CDX-guided path, shared by a remote stream and a local file — they differ
/// only in the [`RangeFetch`] behind them, so index and thumbnail once, here.
fn stream_with_thumbnail<F>(fetch: F, label: &str, ctx: &Ctx) -> Result<CrawlStats>
where
    F: RangeFetch + Clone + Send + Sync,
{
    let stats = index_wacz_streaming(fetch.clone(), &ctx.docs, label, ctx.workers, ctx.progress)?;
    cache_thumbnail(
        fetch,
        ctx.thumbs_dir,
        ctx.docs.crawl_id,
        ctx.main_page_url,
        ctx.pinned_thumb,
        ctx.docs.read_limit,
        ctx.docs.extract_limit,
    );
    Ok(stats)
}

/// A raw contribution to a page's search document, parsed from one WARC record.
enum RawRecord {
    /// An HTML response: source of the page title, description, headings, and a
    /// scraped-text fallback body. (PDF responses reuse this variant with just a
    /// title and body.)
    Html {
        url: String,
        timestamp: String,
        title: String,
        body: String,
        description: String,
        headings: String,
        keywords: String,
        author: String,
        /// `"html"` or `"pdf"`.
        media_type: String,
        /// `<html lang>` value (empty for PDFs).
        lang: String,
        /// HTTP response status code, if known.
        status: Option<u16>,
        /// Year from the HTTP `Last-Modified` header, if present.
        modified_year: Option<u64>,
    },
    /// Fully rendered (post-JS) page text - Browsertrix's `urn:text:` resource
    /// record, or the `text` field from `pages/*.jsonl`. Richer than scraped
    /// HTML, especially for SPAs. `title` is set only for the pages.jsonl source
    /// (used as a fallback when the HTML capture has no title).
    Text {
        url: String,
        timestamp: String,
        text: String,
        title: Option<String>,
    },
}

/// Accumulated per-URL data merged from all WARC records for that page.
#[derive(Default)]
struct MergedPage {
    timestamp: String,
    title: Option<String>,
    html_body: Option<String>,
    rendered_text: Option<String>,
    description: Option<String>,
    headings: Option<String>,
    keywords: Option<String>,
    author: Option<String>,
    media_type: Option<String>,
    lang: Option<String>,
    status: Option<u16>,
    modified_year: Option<u64>,
}

/// Provenance and capture stats gathered during one WACZ indexing pass, so the
/// manifest can record them without re-reading the WARCs.
#[derive(Default, Debug)]
pub(in crate::index) struct CrawlStats {
    pub pages: u64,
    pub earliest_capture: Option<String>,
    pub latest_capture: Option<String>,
    pub warcinfo: Option<Warcinfo>,
    /// For a nested multi-WACZ: how many inner WACZs were flattened into this
    /// crawl. `None` for an ordinary (flat) WACZ.
    pub nested_waczs: Option<u64>,
    /// HTTP status-code histogram tallied from the CDX (every capture, including
    /// the bodyless 4xx/5xx that never become search documents) — the derived
    /// "capture quality" / Appraisal signal.
    pub status_counts: BTreeMap<u16, u64>,
}

/// Tally HTTP status codes across every CDX record — the capture-quality signal.
fn tally_status(cdx: &[crate::wacz::CdxjRecord]) -> BTreeMap<u16, u64> {
    let mut counts = BTreeMap::new();
    for rec in cdx {
        if rec.status != 0 {
            *counts.entry(rec.status).or_insert(0) += 1;
        }
    }
    counts
}

/// Detect + index a **nested multi-WACZ** (a WACZ whose payload is other WACZ
/// files; see [`crate::wacz::nested_wacz_locations`]) — e.g. Browsertrix's
/// combined collection `/download`. Each inner `.wacz` is indexed under this
/// (outer) crawl's id, so the whole thing stays one manifest entry (flatten).
/// Returns `None` when the WACZ isn't nested, so the caller falls through to
/// ordinary indexing. Replay is unaffected — wabac.js already resolves nesting.
///
/// A Stored inner WACZ is a contiguous byte window of the outer file, so it's
/// streamed **in place** via a [`SubRangeFetch`] — no extraction, and a remote
/// outer fetches only the ranges it needs. (Only a compressed inner entry, or an
/// inner whose own WARCs aren't Stored, has to be materialized to a temp file —
/// not the Browsertrix case.)
///
/// [`SubRangeFetch`]: crate::http_range::SubRangeFetch
fn index_nested(access: &WaczAccess, ctx: &Ctx) -> Result<Option<CrawlStats>> {
    match access {
        WaczAccess::Local { path, .. } => index_nested_from(
            crate::http_range::FileFetch::open(path)?,
            &ctx.docs,
            ctx.workers,
            ctx.progress,
        ),
        WaczAccess::Stream { url, fetch } => index_nested_from(
            crate::http_range::HttpFetch::open(url, *fetch)?,
            &ctx.docs,
            ctx.workers,
            ctx.progress,
        ),
    }
}

/// Core of [`index_nested`], generic over the outer WACZ's byte source
/// (`FileFetch` locally, `HttpFetch` remotely).
pub(super) fn index_nested_from<F: RangeFetch + Clone + Send + Sync>(
    outer: F,
    docs: &Docs,
    workers: usize,
    progress: &dyn IndexProgress,
) -> Result<Option<CrawlStats>> {
    let inners = {
        let mut zip = zip::ZipArchive::new(RangeReader::new(outer.clone()))
            .context("opening WACZ to check for nesting")?;
        // Every WACZ indexed comes through here first.
        crate::wacz::ensure_entries_apart(&zip)?;
        crate::wacz::nested_wacz_locations(&mut zip)
    };
    if inners.is_empty() {
        return Ok(None);
    }
    info!(count = inners.len(), "indexing a nested multi-WACZ");

    let mut agg = CrawlStats::default();
    for (i, inner) in inners.iter().enumerate() {
        progress.phase(&Phase::NestedWacz {
            n: i + 1,
            of: inners.len(),
        });
        let stats = match inner.inline {
            // Stored: read it in place as a window of the outer file.
            Some((base, len)) => index_inner(
                crate::http_range::SubRangeFetch::new(outer.clone(), base, len),
                &inner.name,
                docs,
                workers,
                progress,
            )?,
            // Compressed inner entry: inflate it to a temp file, then read
            // that like a stored one, so its own stored WARCs are streamed
            // rather than copied out a second time. Rare — not produced by
            // Browsertrix.
            None => {
                let mut zip = zip::ZipArchive::new(RangeReader::new(outer.clone()))?;
                let entry = zip.by_name(&inner.name)?;
                let declared = entry.size();
                let tmp =
                    crate::wacz::inflate_to_temp(entry, declared, &inner.name, "", docs.scratch)
                        .with_context(|| format!("extracting nested {}", inner.name))?;
                let fetch = crate::http_range::FileFetch::open(tmp.path())?;
                if warcs_streamable(&fetch) {
                    index_wacz_streaming(fetch, docs, &inner.name, workers, progress)?
                } else {
                    // Already a local file: scan it where it is, rather than
                    // copying it to a second temp file as `index_inner` would.
                    index_wacz(tmp.path(), docs)?
                }
            }
        };
        agg.pages += stats.pages;
        merge_min(&mut agg.earliest_capture, stats.earliest_capture);
        merge_max(&mut agg.latest_capture, stats.latest_capture);
        if agg.warcinfo.is_none() {
            agg.warcinfo = stats.warcinfo;
        }
        for (code, n) in stats.status_counts {
            *agg.status_counts.entry(code).or_insert(0) += n;
        }
    }
    agg.nested_waczs = Some(inners.len() as u64);
    Ok(Some(agg))
}

/// Index one inner WACZ presented as a [`RangeFetch`] window. CDX-guided
/// (streaming, no extraction) when its WARCs are Stored; otherwise the window is
/// materialized to a temp file and full-scanned (rare).
fn index_inner<F: RangeFetch + Clone + Send + Sync>(
    fetch: F,
    label: &str,
    docs: &Docs,
    workers: usize,
    progress: &dyn IndexProgress,
) -> Result<CrawlStats> {
    if warcs_streamable(&fetch) {
        index_wacz_streaming(fetch, docs, label, workers, progress)
    } else {
        let tmp = materialize_fetch(&fetch, label, docs.scratch)
            .context("materializing nested WACZ for scan")?;
        index_wacz(tmp.path(), docs)
    }
}

/// Whether the WACZ behind `fetch` stores its WARCs, so they can be read in
/// place by range rather than inflated.
fn warcs_streamable<F: RangeFetch + Clone>(fetch: &F) -> bool {
    zip::ZipArchive::new(RangeReader::new(fetch.clone()))
        .ok()
        .map(|mut z| crate::wacz::warcs_stored(&mut z).unwrap_or(false))
        .unwrap_or(false)
}

/// Copy an entire [`RangeFetch`] to a temp file (chunked), for the fallback
/// paths that need a seekable local file. Its length is known, so it is
/// charged to `scratch` before anything is written.
fn materialize_fetch<F: RangeFetch>(
    fetch: &F,
    label: &str,
    scratch: &crate::wacz::Scratch,
) -> Result<tempfile::NamedTempFile> {
    use std::io::Write;
    const CHUNK: u64 = 4 * 1024 * 1024;
    let total = fetch.total_len();
    scratch.charge(total, label)?;
    let mut tmp = scratch.tempfile(".wacz")?;
    let mut pos = 0u64;
    while pos < total {
        let end = (pos + CHUNK).min(total);
        tmp.as_file_mut().write_all(&fetch.fetch(pos, end)?)?;
        pos = end;
    }
    Ok(tmp)
}

/// Keep the smaller of two optional 14-digit capture timestamps (they sort
/// lexicographically), for aggregating a nested WACZ's capture range.
fn merge_min(acc: &mut Option<String>, v: Option<String>) {
    if let Some(v) = v {
        if acc.as_ref().is_none_or(|a| v < *a) {
            *acc = Some(v);
        }
    }
}
/// Keep the larger of two optional 14-digit capture timestamps.
fn merge_max(acc: &mut Option<String>, v: Option<String>) {
    if let Some(v) = v {
        if acc.as_ref().is_none_or(|a| v > *a) {
            *acc = Some(v);
        }
    }
}

/// Index a WACZ whose WARCs are compressed inside the zip, so a CDX offset
/// cannot be turned into a position in the WACZ (the WACZ spec says SHOULD be
/// stored; Browsertrix always stores them, some tools do not).
///
/// Each WARC is inflated to a temp file and a CDX is built for it by reading
/// its records once, keeping their positions and types but not their payloads.
/// From there it is indexed like any other WACZ, a page at a time; see
/// [`index_pages`].
pub(super) fn index_wacz(wacz_path: &Path, docs: &Docs) -> Result<CrawlStats> {
    let warc_paths: Vec<_> = iter_warc_paths(wacz_path)?
        .collect::<Result<Vec<_>>>()
        .with_context(|| format!("listing WARC entries in {}", wacz_path.display()))?;
    let limit = docs.read_limit;

    let mut files = Vec::new();
    let mut cdx = Vec::new();
    let mut warcinfo: Option<Warcinfo> = None;
    for (i, entry_name) in warc_paths.iter().enumerate() {
        let tmp = extract_warc_from_wacz(wacz_path, entry_name, docs.scratch)
            .with_context(|| format!("extracting {} from {}", entry_name, wacz_path.display()))?;
        let name = format!("warc-{i}");
        for record in iter_records(tmp.path(), limit)? {
            let record = match record {
                Ok(r) => r,
                Err(e) if crate::wacz::is_too_large(&e) => {
                    tracing::warn!(warc = %entry_name, "skipping a record: {e:#}");
                    continue;
                }
                Err(e) => return Err(e.context(format!("reading {entry_name}"))),
            };
            // Captured before the page filter, since warcinfo records carry no
            // WARC-Target-URI.
            if warcinfo.is_none() {
                if let Some(info) = Warcinfo::from_record(&record) {
                    if !info.is_empty() {
                        warcinfo = Some(info);
                    }
                }
            }
            let entry = crate::wacz::CdxjRecord {
                url: record.target_uri,
                timestamp: record.timestamp,
                mime: record.content_type,
                status: record.http_status.unwrap_or(0),
                filename: name.clone(),
                offset: record.offset,
                length: record.record_length,
            };
            if is_page_record(&entry) {
                cdx.push(entry);
            }
        }
        files.push((name, tmp));
    }
    let (fetch, starts) = ConcatFetch::open(&files)?;

    // The status tally reads the WACZ's own CDX, which lists every capture,
    // including the bodyless ones built above would not keep. A nicety, so an
    // unreadable CDX is skipped; one that inflates past the limit is not.
    let mut status_counts = BTreeMap::new();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(wacz_path)?)?;
    match crate::wacz::cdx_records(&mut zip, limit) {
        Ok(all) => status_counts = tally_status(&all),
        Err(e) if crate::wacz::is_too_large(&e) => return Err(e),
        Err(_) => {}
    }

    let label = wacz_path.display().to_string();
    let mut stats = index_pages(
        PageSource {
            fetch,
            cdx: &cdx,
            starts: &starts,
            open_lists: || -> Result<_> {
                Ok(zip::ZipArchive::new(std::fs::File::open(wacz_path)?)?)
            },
        },
        &Run {
            docs,
            label: &label,
            concurrency: default_concurrency(false),
            progress: crate::index::no_progress(),
        },
    )?;
    stats.warcinfo = warcinfo;
    stats.status_counts = status_counts;
    Ok(stats)
}

/// Index a WACZ whose WARCs are stored, over any [`RangeFetch`] (a local file
/// or an HTTP range reader): read its CDX, then index it a page at a time,
/// fetching only the records the CDX says can become a page. See
/// [`index_pages`].
pub(super) fn index_wacz_streaming<F>(
    fetch: F,
    docs: &Docs,
    label: &str,
    concurrency: usize,
    progress: &dyn IndexProgress,
) -> Result<CrawlStats>
where
    F: crate::http_range::RangeFetch + Clone + Send + Sync,
{
    use crate::wacz;
    progress.phase(&Phase::ReadingIndex);
    let limit = docs.read_limit;
    let (cdx, starts, warcinfo) = {
        let mut zip =
            zip::ZipArchive::new(RangeReader::new(fetch.clone())).context("opening WACZ ZIP")?;
        // Again for an inner WACZ of a multi-WACZ, which is a zip of its own.
        wacz::ensure_entries_apart(&zip)?;
        wacz::ensure_warcs_stored(&mut zip)?;
        let cdx = wacz::cdx_records(&mut zip, limit)?;
        let starts = wacz::warc_data_starts(&mut zip)?;
        let warcinfo = wacz::find_warcinfo_streaming(&mut zip, limit)?;
        (cdx, starts, warcinfo)
    };
    let status_counts = tally_status(&cdx);
    let mut stats = index_pages(
        PageSource {
            fetch: fetch.clone(),
            cdx: &cdx,
            starts: &starts,
            open_lists: || -> Result<_> {
                Ok(zip::ZipArchive::new(RangeReader::new(fetch.clone()))?)
            },
        },
        &Run {
            docs,
            label,
            concurrency,
            progress,
        },
    )?;
    stats.warcinfo = warcinfo;
    stats.status_counts = status_counts;
    Ok(stats)
}

/// Whether a CDX record can become a page: an HTML or PDF response, or a
/// `urn:text:` record of rendered text. Media and other pseudo-records are
/// never fetched.
fn is_page_record(c: &crate::wacz::CdxjRecord) -> bool {
    // A content type's case is not significant (`Text/HTML` is HTML), and
    // record_to_raw, which decides in the end, lowercases it too.
    let mime = c.mime.to_ascii_lowercase();
    c.length != 0
        && (c.url.starts_with("urn:text:") || mime.contains("html") || mime.contains("pdf"))
}

/// Index one WACZ a page at a time, from its CDX.
///
/// A page's search document draws on up to three sources that arrive apart:
/// its HTML response record; a `urn:text:` record of Browsertrix's rendered
/// text; and a line of `pages.jsonl`/`extraPages.jsonl`, with rendered text and
/// a title. Rendered text, when there is any, wins over the body scraped from
/// the HTML, and the page lists' last line for a page wins over a `urn:text:`
/// record. Tantivy writes a document once, so a page's sources have to meet
/// before it is written, and this is how they meet without holding the crawl:
///
/// 1. The page lists are streamed once to note which pages have text there,
///    keeping the URL, where the page's last line is, and the first title and
///    timestamp the lines give, but not the text.
/// 2. The CDX's page records are grouped by page (a `urn:text:` record joins
///    its page) and each page's records are fetched and merged together, one
///    page per worker. A page with no page-list text is written there and then.
///    One with page-list text keeps only its metadata, since its body would
///    lose anyway.
/// 3. The page lists are streamed again, and each page's last line is merged
///    with that metadata and written.
///
/// So memory holds the CDX, the listed URLs, the waiting pages' metadata
/// (capped per field, see [`cap`]), and a page per worker: never the crawl's
/// text, which for a large crawl is gigabytes and for a hostile one is
/// whatever it asks for.
fn index_pages<F, L, R>(source: PageSource<'_, F, L>, run: &Run) -> Result<CrawlStats>
where
    F: RangeFetch + Clone + Send + Sync,
    L: Fn() -> Result<zip::ZipArchive<R>>,
    R: std::io::Read + std::io::Seek,
{
    use crate::wacz::{self, PageTextPos};
    use std::sync::atomic::{AtomicU64, Ordering};
    let PageSource {
        fetch,
        cdx,
        starts,
        open_lists,
    } = source;
    let Run {
        docs,
        label,
        concurrency,
        progress,
    } = *run;
    let (limit, extract, pdf) = (docs.read_limit, docs.extract_limit, docs.pdf);
    let started = std::time::Instant::now();

    // 1. Which pages the page lists give text for.
    #[derive(Default)]
    struct Listed {
        last: PageTextPos,
        title: Option<String>,
        timestamp: String,
    }
    // The page lists are read twice. A remote WACZ's are copied out once
    // first, so the second read is from disk rather than a second download of
    // what is usually the crawl's largest member.
    let spooled = if fetch.is_remote() {
        Some(wacz::spool_page_lists(
            &mut open_lists()?,
            limit,
            docs.scratch,
        )?)
    } else {
        None
    };
    let each_page_text =
        |f: &mut dyn FnMut(PageTextPos, wacz::PageText) -> Result<()>| match &spooled {
            Some(files) => wacz::for_each_spooled_page_text(files, f),
            None => wacz::for_each_page_text(&mut open_lists()?, limit, f),
        };
    let mut listed: HashMap<String, Listed> = HashMap::new();
    each_page_text(&mut |pos, page| {
        let e = listed.entry(page.url).or_default();
        e.last = pos;
        if e.title.is_none() {
            e.title = page.title.map(|t| cap(t, TITLE_CAP));
        }
        if e.timestamp.is_empty() {
            e.timestamp = page.ts;
        }
        Ok(())
    })?;

    // 2. The CDX's page records, grouped by page in CDX order, which within a
    //    page is capture order, so a later capture's fields win as they should.
    let wanted: Vec<&crate::wacz::CdxjRecord> = cdx.iter().filter(|c| is_page_record(c)).collect();
    progress.set_total(wanted.len() as u64);
    let mut slot: HashMap<&str, usize> = HashMap::new();
    let mut groups: Vec<(&str, Vec<&crate::wacz::CdxjRecord>)> = Vec::new();
    for c in &wanted {
        let page = c.url.strip_prefix("urn:text:").unwrap_or(&c.url);
        match slot.get(page) {
            Some(&i) => groups[i].1.push(c),
            None => {
                slot.insert(page, groups.len());
                groups.push((page, vec![c]));
            }
        }
    }

    // A record more than one page lists, and the page that lists it first.
    // A gzip member can hold several pages' records, so each of those pages
    // fetches it; but a CDX can also point any number of pages at one record,
    // and fetching it for each would extract it again for each. So only the
    // first page takes whatever the record holds, and any other fetches it
    // only if one of the record's own URLs is that page's.
    let mut owner: HashMap<(&str, u64), usize> = HashMap::new();
    let mut shared = std::collections::HashSet::new();
    for (i, (_, records)) in groups.iter().enumerate() {
        for c in records {
            let key = (c.filename.as_str(), c.offset);
            if *owner.entry(key).or_insert(i) != i {
                shared.insert(key);
            }
        }
    }
    owner.retain(|key, _| shared.contains(key));
    // The URLs each shared record holds, once a page has fetched it. Until one
    // has, any page fetches it, so at most a worker each.
    let holds: Mutex<HashMap<(&str, u64), Vec<String>>> = Mutex::new(HashMap::new());

    let writer = PageWriter::new(docs);
    let waiting: Mutex<HashMap<String, MergedPage>> = Mutex::new(HashMap::new());
    // Taken by a worker whose record grows past SMALL_RECORD, and held until
    // that page is written or set aside; see records_from_slice_gated.
    let large = Mutex::new(());
    let done = AtomicU64::new(0);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(concurrency)
        .build()
        .context("building record-fetch thread pool")?;
    pool.install(|| {
        groups
            .par_iter()
            .enumerate()
            .try_for_each(|(i, (page, records))| -> Result<()> {
                let mut merged = MergedPage::default();
                let mut held = None;
                // One gzip member can hold several records, each with its own CDX
                // line at the member's offset; fetch it once.
                let mut fetched = std::collections::HashSet::new();
                for c in records {
                    let key = (c.filename.as_str(), c.offset);
                    let first = owner.get(&key).is_none_or(|&o| o == i);
                    let not_ours = || {
                        holds
                            .lock()
                            .unwrap()
                            .get(&key)
                            .is_some_and(|urls| !urls.iter().any(|u| u == page))
                    };
                    if fetched.insert(key) && (first || !not_ours()) {
                        let gate = Gate {
                            lock: &large,
                            held: &mut held,
                        };
                        let raws =
                            fetch_raw_records(&fetch, starts, c, limit, extract, &pdf, gate)?;
                        if owner.contains_key(&key) {
                            holds.lock().unwrap().entry(key).or_insert_with(|| {
                                raws.iter().map(|r| r.url().to_string()).collect()
                            });
                        }
                        for raw in raws {
                            if belongs_to(raw.url(), page, &slot, first) {
                                merge_raw(&mut merged, raw);
                            }
                        }
                    }
                    progress.set_records(done.fetch_add(1, Ordering::Relaxed) + 1);
                }
                if listed.contains_key(*page) {
                    merged.html_body = None;
                    merged.rendered_text = None;
                    waiting.lock().unwrap().insert(page.to_string(), merged);
                    Ok(())
                } else {
                    writer.write(page, merged)
                }
            })
    })?;

    // 3. The page lists again: each page's last line, with its waiting metadata.
    progress.phase(&Phase::BuildingIndex);
    let mut waiting = waiting.into_inner().unwrap();
    let mut completed = 0usize;
    each_page_text(&mut |pos, page| {
        let Some(l) = listed.get(&page.url) else {
            return Ok(());
        };
        if l.last != pos {
            return Ok(());
        }
        let mut merged = waiting.remove(&page.url).unwrap_or_default();
        if merged.timestamp.is_empty() {
            merged.timestamp = l.timestamp.clone();
        }
        // Capped like a record's text, so a page reads the same however its
        // rendered text was stored.
        merged.rendered_text = Some(cap(page.text, extract));
        // Rendered text always comes from an HTML page.
        merged.media_type.get_or_insert_with(|| "html".to_string());
        // A page-list title fills in only when the HTML capture gave none.
        if let Some(t) = &l.title {
            merged.title.get_or_insert_with(|| t.clone());
        }
        completed += 1;
        writer.write(&page.url, merged)
    })?;
    // The second pass must reach every page the first one listed. It reads the
    // same bytes, so the only way it falls short is a read that failed this
    // time, a remote range after its retries, say; and then the pages it did
    // not reach would be written without their text, or not at all, under a
    // crawl that reported success. Refuse instead, so a retry can finish it.
    if completed != listed.len() {
        anyhow::bail!(
            "the page lists could not be read in full a second time ({completed} of {} \
             pages); nothing from this crawl was committed, so it can be retried",
            listed.len()
        );
    }
    debug_assert!(waiting.is_empty(), "every waiting page is a listed one");

    debug!(
        records = wanted.len(),
        pages = groups.len(),
        listed = listed.len(),
        ms = started.elapsed().as_millis() as u64,
        concurrency,
        "indexed pages a page at a time"
    );
    let stats = writer.finish();
    info!(pages = stats.pages, wacz = %label, "indexed pages from WACZ");
    Ok(stats)
}

/// Whether a record fetched for `page` is that page's to merge. A gzip member
/// can hold another page's record, which that page's own group merges; any
/// other record is this page's, even when its WARC URI is spelled differently
/// from the CDX's key (a different indexer's normalisation, say), which would
/// otherwise drop it unseen. That goes only for the `first` page to list the
/// record, though, or a CDX pointing many pages at one record would copy it
/// into each.
fn belongs_to(url: &str, page: &str, pages: &HashMap<&str, usize>, first: bool) -> bool {
    url == page || (first && !pages.contains_key(url))
}

/// What [`index_pages`] reads: the WACZ's bytes, the CDX that says where its
/// records are, each WARC's offset in those bytes, and a way to open the zip
/// again to stream its page lists.
struct PageSource<'a, F, L> {
    fetch: F,
    cdx: &'a [crate::wacz::CdxjRecord],
    starts: &'a HashMap<String, u64>,
    open_lists: L,
}

/// How [`index_pages`] runs: where the documents go, what to call the WACZ in
/// logs, how many records to fetch at once, and where to report progress.
#[derive(Clone, Copy)]
struct Run<'a> {
    docs: &'a Docs<'a>,
    label: &'a str,
    concurrency: usize,
    progress: &'a dyn IndexProgress,
}

/// How far a record inflates before its worker has to take the shared lock,
/// which it keeps until its page is written, so through the record's text
/// extraction as well as its fetch. Nearly every page is far smaller, so
/// records are read in parallel; one that is not waits its turn.
///
/// It is this low because extraction, not the bytes, is what costs: a PDF
/// takes up to 225 times its size to read (a 3.3 MB one peaked
/// at 750 MB, a 12 MB one at 1 GB). At 16 MiB, four workers could each be
/// extracting a PDF just under it, and PDFs that size took up to 1.2 GB each,
/// more than a 4 GB server could hold. At 2 MiB the parallel
/// workers hold a few hundred MB between them, and only the largest few
/// percent of records, all PDFs in a crawl of mostly PDFs, wait their turn.
const SMALL_RECORD: u64 = 2 * 1024 * 1024;

/// How much longer than `index.max_extract_mb` a PDF's record may be in the
/// CDX and still be fetched. The record holds the WARC and HTTP headers as well
/// as the PDF, and gzip grows an incompressible body by about 0.03%, so a
/// record a little past the limit may hold a PDF within it. 1 MiB covers both,
/// up to a limit of a few GB. Past it the PDF is certainly too large to read,
/// and [`fetch_raw_records`] indexes it by its file name without fetching it.
const PDF_RECORD_HEADROOM: u64 = 1024 * 1024;

/// The shared lock a worker takes for a large record, and its hold on it,
/// kept until the worker's page is written or set aside.
struct Gate<'a, 'g> {
    lock: &'g Mutex<()>,
    held: &'a mut Option<std::sync::MutexGuard<'g, ()>>,
}

/// Fetch one CDX record and turn what it holds into page contributions, each
/// read for at most `extract` bytes of text. A record that cannot be read,
/// including one that inflates past the limit, is skipped with a warning: one
/// bad record should not cost the crawl.
///
/// A host that stalled is the exception, and fails the crawl: every record
/// after it is on the same host, and skipping each in turn would hold the
/// index for as long as the crawl has records.
fn fetch_raw_records<F: RangeFetch>(
    fetch: &F,
    starts: &HashMap<String, u64>,
    c: &crate::wacz::CdxjRecord,
    limit: u64,
    extract: usize,
    pdf: &crate::pdf::PdfLimits,
    gate: Gate<'_, '_>,
) -> Result<Vec<RawRecord>> {
    let base = c.filename.rsplit('/').next().unwrap_or(&c.filename);
    let Some(&start) = starts.get(base) else {
        return Ok(Vec::new());
    };
    let (from, len) = (start + c.offset, c.length);
    // The CDX says how long the record is, and the fetch allocates that much
    // before reading, so a length past the limit is refused unfetched.
    if len > limit {
        tracing::warn!(url = %c.url, "skipping a CDX record longer than the limit ({len} bytes)");
        return Ok(Vec::new());
    }
    // A PDF can't be read in part, so one whose record is already past the
    // text limit would be fetched only to be thrown away, and held whole in
    // memory meanwhile. Its file name is all it can be found by, and the CDX
    // has that.
    if c.mime.to_ascii_lowercase().contains("pdf")
        && len > (extract as u64).saturating_add(PDF_RECORD_HEADROOM)
    {
        tracing::warn!(
            url = c.url.as_str(),
            bytes = len,
            "PDF larger than index.max_extract_mb; indexed by its file name only"
        );
        let status = (c.status != 0).then_some(c.status);
        return Ok(vec![pdf_record(
            &c.url,
            &c.timestamp,
            status,
            None,
            String::new(),
        )]);
    }
    // A record already large as fetched waits its turn before the fetch, not
    // after it: the bytes themselves are what would be held at once.
    if len > SMALL_RECORD && gate.held.is_none() {
        *gate.held = Some(gate.lock.lock().unwrap_or_else(|e| e.into_inner()));
    }
    match fetch
        .fetch(from, from + len)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            crate::wacz::records_from_slice_gated(
                &bytes,
                from,
                len,
                limit,
                SMALL_RECORD,
                gate.lock,
                gate.held,
            )
        }) {
        Ok(mut records) => Ok(records
            .iter_mut()
            .filter_map(|r| {
                let gate = Gate {
                    lock: gate.lock,
                    held: &mut *gate.held,
                };
                decode_payload(r, extract, limit, gate);
                record_to_raw(r, extract, pdf)
            })
            .collect()),
        Err(e) if crate::http_range::is_stall(&e) => Err(e),
        Err(e) => {
            tracing::warn!(url = %c.url, "skipping unreadable CDX record: {e:#}");
            Ok(Vec::new())
        }
    }
}

/// Decode a fetched response's body in place, as its headers say
/// ([`crate::http_body`]), so its text is read as a browser would show it: a
/// WARC keeps a response as it came over the wire, so a crawler that accepted
/// compression stores compressed bytes. Only the HTML and PDF responses
/// [`record_to_raw`] reads are decoded.
///
/// A body inflates no further than `extract` plus a byte, so a PDF that
/// inflates past the limit is seen to, and never past `member`, the limit a
/// record is held to as stored. One that inflates past [`SMALL_RECORD`] takes
/// the large-record lock before it is held whole, as a record that large as
/// stored does, and is inflated again in full: that is rare, and simpler than
/// resuming. A body that won't decode, as one a crawler decoded but kept the
/// header of, is left as it was before its `Content-Encoding` and named in a
/// warning.
fn decode_payload(record: &mut WarcRecord, extract: usize, member: u64, gate: Gate<'_, '_>) {
    if record.payload.is_empty() || !record.warc_type.eq_ignore_ascii_case("response") {
        return;
    }
    let mime = record.content_type.to_ascii_lowercase();
    if !mime.contains("html") && !mime.contains("pdf") {
        return;
    }
    let limit = extract
        .saturating_add(1)
        .min(usize::try_from(member).unwrap_or(usize::MAX));
    let small = SMALL_RECORD as usize;
    let mut bytes = decoded(record, limit.min(small + 1));
    if limit > small + 1 && bytes.as_ref().is_some_and(|b| b.len() > small) {
        if gate.held.is_none() {
            *gate.held = Some(gate.lock.lock().unwrap_or_else(|e| e.into_inner()));
        }
        bytes = decoded(record, limit);
    }
    if let Some(bytes) = bytes {
        record.payload = bytes;
    }
}

/// `record`'s body decoded to at most `limit` bytes, or `None` to read it as
/// stored.
fn decoded(record: &WarcRecord, limit: usize) -> Option<Vec<u8>> {
    match crate::http_body::decode(&record.http_headers, &record.payload, limit) {
        Ok(std::borrow::Cow::Owned(bytes)) => Some(bytes),
        Ok(std::borrow::Cow::Borrowed(_)) => None,
        Err(e) => {
            tracing::warn!(url = %record.target_uri, "{e}; read without decoding");
            e.body.into_owned().into()
        }
    }
}

/// The most of each metadata field a page keeps. A page waits in memory with
/// its metadata until its page-list text arrives, and a hostile page can carry
/// a gigabyte of headings, so each field is capped well above anything a real
/// page has. The body is not capped: it is the page's text, and is indexed in
/// full.
const TITLE_CAP: usize = 2 * 1024;
const DESCRIPTION_CAP: usize = 8 * 1024;
const HEADINGS_CAP: usize = 64 * 1024;
const KEYWORDS_CAP: usize = 4 * 1024;
const AUTHOR_CAP: usize = 1024;
const LANG_CAP: usize = 64;

/// `s`, cut to at most `max` bytes on a character boundary.
fn cap(mut s: String, max: usize) -> String {
    let end = utf8_prefix(s.as_bytes(), max).len();
    s.truncate(end);
    s
}

/// Fold one record's contribution into its page. Later contributions win,
/// field by field, except where noted: the caller feeds them in capture order.
fn merge_raw(e: &mut MergedPage, raw: RawRecord) {
    match raw {
        RawRecord::Html {
            url: _,
            timestamp,
            title,
            body,
            description,
            headings,
            keywords,
            author,
            media_type,
            lang,
            status,
            modified_year,
        } => {
            // The HTML capture is the authoritative timestamp for replay.
            e.timestamp = timestamp;
            if !title.is_empty() {
                e.title = Some(cap(title, TITLE_CAP));
            }
            if !body.is_empty() {
                e.html_body = Some(body);
            }
            if !description.is_empty() {
                e.description = Some(cap(description, DESCRIPTION_CAP));
            }
            if !headings.is_empty() {
                e.headings = Some(cap(headings, HEADINGS_CAP));
            }
            if !keywords.is_empty() {
                e.keywords = Some(cap(keywords, KEYWORDS_CAP));
            }
            if !author.is_empty() {
                e.author = Some(cap(author, AUTHOR_CAP));
            }
            if !media_type.is_empty() {
                e.media_type = Some(media_type);
            }
            if !lang.is_empty() {
                e.lang = Some(cap(lang, LANG_CAP));
            }
            if status.is_some() {
                e.status = status;
            }
            if modified_year.is_some() {
                e.modified_year = modified_year;
            }
        }
        RawRecord::Text {
            url: _,
            timestamp,
            text,
            title,
        } => {
            if e.timestamp.is_empty() {
                e.timestamp = timestamp;
            }
            e.rendered_text = Some(text);
            // Rendered text always comes from an HTML page.
            e.media_type.get_or_insert_with(|| "html".to_string());
            if let Some(t) = title.filter(|t| !t.is_empty()) {
                e.title.get_or_insert_with(|| cap(t, TITLE_CAP));
            }
        }
    }
}

/// Writes merged pages into the search index, shared by the workers, and
/// keeps the crawl's page count and capture range as it goes.
struct PageWriter<'a> {
    docs: &'a Docs<'a>,
    stats: Mutex<CrawlStats>,
}

impl<'a> PageWriter<'a> {
    fn new(docs: &'a Docs<'a>) -> Self {
        Self {
            docs,
            stats: Mutex::new(CrawlStats::default()),
        }
    }

    fn write(&self, url: &str, m: MergedPage) -> Result<()> {
        use crate::search::Page;
        // Prefer the fully rendered text; fall back to scraped HTML.
        let body = m.rendered_text.or(m.html_body).unwrap_or_default();
        let title = m.title.unwrap_or_default();
        let description = m.description.unwrap_or_default();
        if title.is_empty() && body.is_empty() && description.is_empty() {
            return Ok(());
        }
        self.docs.search.lock().unwrap().index_page(&Page {
            url,
            timestamp: &m.timestamp,
            title: &title,
            body: &body,
            description: &description,
            headings: m.headings.as_deref().unwrap_or_default(),
            keywords: m.keywords.as_deref().unwrap_or_default(),
            author: m.author.as_deref().unwrap_or_default(),
            media_type: m.media_type.as_deref().unwrap_or_default(),
            lang: m.lang.as_deref().unwrap_or_default(),
            status: m.status,
            modified_year: m.modified_year,
            crawl_id: self.docs.crawl_id,
            crawl_name: self.docs.crawl_name,
            collection: self.docs.collection,
        })?;
        let mut stats = self.stats.lock().unwrap();
        stats.pages += 1;
        // 14-digit timestamps sort chronologically as plain strings.
        if !m.timestamp.is_empty() {
            merge_min(&mut stats.earliest_capture, Some(m.timestamp.clone()));
            merge_max(&mut stats.latest_capture, Some(m.timestamp));
        }
        Ok(())
    }

    fn finish(self) -> CrawlStats {
        self.stats.into_inner().unwrap()
    }
}

/// Several files read as one [`RangeFetch`], each at its own base offset, so
/// the CDX built for a WACZ's extracted WARCs can address all of them. A
/// record never spans two files.
#[derive(Clone)]
struct ConcatFetch {
    files: std::sync::Arc<Vec<(u64, crate::http_range::FileFetch)>>,
    total: u64,
}

impl ConcatFetch {
    /// The fetch over `files`, and each file's base offset by name, which is
    /// what [`fetch_raw_records`] adds a record's offset to.
    fn open(files: &[(String, tempfile::NamedTempFile)]) -> Result<(Self, HashMap<String, u64>)> {
        let mut parts = Vec::new();
        let mut starts = HashMap::new();
        let mut base = 0u64;
        for (name, tmp) in files {
            let f = crate::http_range::FileFetch::open(tmp.path())?;
            starts.insert(name.clone(), base);
            let len = f.total_len();
            parts.push((base, f));
            base += len;
        }
        Ok((
            Self {
                files: std::sync::Arc::new(parts),
                total: base,
            },
            starts,
        ))
    }
}

impl RangeFetch for ConcatFetch {
    fn total_len(&self) -> u64 {
        self.total
    }

    fn fetch(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
        let Some((base, file)) = self.files.iter().rev().find(|(base, _)| *base <= start) else {
            return Err(std::io::Error::other("offset before the first file"));
        };
        if end - base > file.total_len() {
            return Err(std::io::Error::other("a record past the end of its file"));
        }
        file.fetch(start - base, end - base)
    }
}

/// Cache a representative thumbnail for a crawl (best-effort). Any failure - no
/// main page, no `og:image`, or an image we can't fetch/decode - is logged at
/// debug and ignored; the UI falls back to a CSS placeholder.
fn cache_thumbnail<F>(
    fetch: F,
    thumbs_dir: &Path,
    crawl_id: &str,
    main_page_url: Option<&str>,
    pinned_dest: &Path,
    read_limit: u64,
    extract: usize,
) where
    F: crate::http_range::RangeFetch + Clone + Send + Sync,
{
    let Some(url) = main_page_url else {
        return;
    };
    match crate::thumbnail::generate(
        fetch,
        thumbs_dir,
        crawl_id,
        url,
        pinned_dest,
        read_limit,
        extract,
    ) {
        Ok(true) => debug!(crawl_id, "cached representative thumbnail"),
        Ok(false) => {}
        Err(e) => debug!(crawl_id, "thumbnail generation failed: {e:#}"),
    }
}

/// Per-host ceiling on fetch concurrency. Even when a user asks for more (or the
/// local core count is very high), we never run more than this many concurrent
/// range requests against a single WACZ's host — a proactive politeness cap that
/// bounds simultaneous load and defends against a mis-typed `--concurrency`. 64 is
/// generous for object stores like S3 while still a hard bound for small servers.
pub(super) const MAX_CONCURRENCY: usize = 64;

/// Default worker count for the concurrent CDX-guided record fetch+extract, when
/// `--concurrency` isn't given.
///
/// Remote defaults to a deliberately gentle 4: a single WACZ's requests all hit
/// one host, and indice is meant to be pointed at arbitrary (often small)
/// servers, so it's polite by default while still ~4x faster than serial. Users
/// hitting an object store (e.g. S3) can raise it with `--concurrency`.
///
/// Local defaults to the core count: it's your own disk (no politeness concern)
/// and the work is CPU-bound text extraction, so cores are the sweet spot.
pub(super) fn default_concurrency(remote: bool) -> usize {
    if remote {
        4
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    }
}

impl RawRecord {
    /// The page this contributes to.
    fn url(&self) -> &str {
        match self {
            RawRecord::Html { url, .. } | RawRecord::Text { url, .. } => url,
        }
    }
}

/// A PDF's body from how extracting it went: its text; empty for one stopped
/// at a limit, which is still a capture, found by its file name like one too
/// large to read; or `None`, skipping a PDF with no text.
fn pdf_body(uri: &str, bytes: usize, outcome: crate::pdf::Extracted) -> Option<String> {
    match outcome {
        crate::pdf::Extracted::Text(text) => Some(text),
        crate::pdf::Extracted::Nothing => {
            debug!(url = uri, "PDF text extraction yielded nothing; skipping");
            None
        }
        crate::pdf::Extracted::Stopped(why) => {
            tracing::warn!(
                url = uri,
                bytes,
                "PDF text extraction stopped ({why}); indexed by its file name only"
            );
            Some(String::new())
        }
    }
}

/// Transform one WARC record into an indexable [`RawRecord`], or `None` if it is
/// not a page: warcinfo, `dns:`, other `urn:` pseudo-records (pageinfo,
/// thumbnail, …), non-HTML/PDF responses, or empty payloads. Both extraction
/// paths come through here, via [`index_pages`], so both index identically.
///
/// No more than `extract` bytes of a record are read for text, whatever its
/// type, because reading a PDF's text costs many times its size (see
/// [`crate::config::DEFAULT_EXTRACT_BYTES`]). Text past it is not searchable.
/// A PDF can't be read in part, so one larger is indexed by its file name,
/// and the text read from a smaller one is cut at `extract` too: a
/// compressed PDF can hold more text than its size.
fn record_to_raw(
    record: &WarcRecord,
    extract: usize,
    pdf: &crate::pdf::PdfLimits,
) -> Option<RawRecord> {
    let uri = record.target_uri.as_str();
    if uri.is_empty() || uri.starts_with("dns:") {
        return None;
    }

    // Browsertrix stores fully rendered page text as a `urn:text:<url>` resource
    // record (WARC-Type: resource). Map it back to the real URL as the body.
    if let Some(real_url) = uri.strip_prefix("urn:text:") {
        let text = String::from_utf8_lossy(utf8_prefix(&record.payload, extract))
            .trim()
            .to_string();
        if text.is_empty() {
            return None;
        }
        return Some(RawRecord::Text {
            url: real_url.to_string(),
            timestamp: record.timestamp.clone(),
            text,
            title: None,
        });
    }

    // Skip other urn: pseudo-records (pageinfo, thumbnail, view, …).
    if uri.starts_with("urn:") || !record.warc_type.eq_ignore_ascii_case("response") {
        return None;
    }
    let mime = record.content_type.to_ascii_lowercase();

    // PDF responses: extract text as the body, title from the URL's filename.
    if mime.contains("pdf") {
        if record.payload.is_empty() {
            return None;
        }
        let body = if record.payload.len() > extract {
            tracing::warn!(
                url = uri,
                bytes = record.payload.len(),
                "PDF larger than index.max_extract_mb; indexed by its file name only"
            );
            String::new()
        } else {
            let outcome = crate::pdf::extract(&record.payload, extract, pdf);
            pdf_body(uri, record.payload.len(), outcome)?
        };
        return Some(pdf_record(
            uri,
            &record.timestamp,
            record.http_status,
            last_modified_year(&record.http_headers),
            body,
        ));
    }

    if !mime.contains("html") || record.payload.is_empty() {
        return None;
    }
    let html = extract_html_text(utf8_prefix(&record.payload, extract));
    if html.title.is_empty() && html.body.is_empty() && html.description.is_empty() {
        return None;
    }
    Some(RawRecord::Html {
        url: uri.to_string(),
        timestamp: record.timestamp.clone(),
        title: html.title,
        body: html.body,
        description: html.description,
        headings: html.headings,
        keywords: html.keywords,
        author: html.author,
        media_type: "html".to_string(),
        lang: html.lang,
        status: record.http_status,
        modified_year: last_modified_year(&record.http_headers),
    })
}

/// The year from an HTTP `Last-Modified` header, or `None` if the header is
/// absent or unparseable. Only the modern IMF-fixdate form (RFC 7231, e.g.
/// `Wed, 21 Oct 2015 07:28:00 GMT`) is parsed — the two obsolete HTTP-date
/// formats (RFC 850 and asctime) are rare and yield `None`. So does a year
/// before 1900, which RFC 2822 doesn't allow and no real page was modified in.
pub(super) fn last_modified_year(headers: &[(String, String)]) -> Option<u64> {
    let value = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("last-modified"))
        .map(|(_, v)| v.as_str())?;
    // IMF-fixdate is RFC 2822-compatible, "GMT" being one of its obsolete zones.
    let dt =
        time::OffsetDateTime::parse(value.trim(), &time::format_description::well_known::Rfc2822)
            .ok()?;
    u64::try_from(dt.year()).ok()
}

/// A PDF's search document: its text as `body`, titled by its file name.
fn pdf_record(
    url: &str,
    timestamp: &str,
    status: Option<u16>,
    modified_year: Option<u64>,
    body: String,
) -> RawRecord {
    RawRecord::Html {
        url: url.to_string(),
        timestamp: timestamp.to_string(),
        title: pdf_title_from_url(url),
        body,
        description: String::new(),
        headings: String::new(),
        keywords: String::new(),
        author: String::new(),
        media_type: "pdf".to_string(),
        lang: String::new(),
        status,
        modified_year,
    }
}

/// Derive a page title for a PDF from the last path segment of its URL
/// (e.g. `https://x.org/docs/report.pdf` -> `report.pdf`), falling back to the
/// full URL when there is no usable segment.
fn pdf_title_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/')
        .find(|seg| !seg.is_empty())
        .unwrap_or(url)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No limits; the in-process extractor ignores them anyway.
    const PDF: crate::pdf::PdfLimits = crate::pdf::PdfLimits {
        memory: None,
        timeout: None,
    };

    /// A PDF stopped at a limit is kept, with no text, so it is found by its
    /// file name; one with no text is skipped. On every platform, since the
    /// end-to-end test of a stopped PDF needs Linux's memory limit.
    #[test]
    fn a_stopped_pdf_is_kept_with_no_text_and_an_empty_one_is_skipped() {
        use crate::pdf::Extracted;
        assert_eq!(
            pdf_body("u", 1, Extracted::Stopped("took longer than 60s".into())),
            Some(String::new())
        );
        assert_eq!(pdf_body("u", 1, Extracted::Nothing), None);
        assert_eq!(
            pdf_body("u", 1, Extracted::Text("words".into())),
            Some("words".into())
        );
    }

    /// A fetch that must not be called.
    #[derive(Clone)]
    struct NoFetch;
    impl RangeFetch for NoFetch {
        fn total_len(&self) -> u64 {
            u64::MAX
        }
        fn fetch(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
            panic!("fetched {start}..{end}, which should have been refused");
        }
    }

    /// The CDX's length is allocated before reading, so one past the limit is
    /// refused without fetching anything.
    #[test]
    fn a_cdx_length_past_the_limit_is_not_fetched() {
        let starts = HashMap::from([("w.warc.gz".to_string(), 0)]);
        let c = crate::wacz::CdxjRecord {
            url: "https://ex.test/".into(),
            timestamp: String::new(),
            mime: "text/html".into(),
            status: 200,
            filename: "w.warc.gz".into(),
            offset: 0,
            length: 100 * 1024 * 1024 * 1024,
        };
        let lock = Mutex::new(());
        let mut held = None;
        let gate = Gate {
            lock: &lock,
            held: &mut held,
        };
        assert!(
            fetch_raw_records(&NoFetch, &starts, &c, 1024 * 1024, usize::MAX, &PDF, gate)
                .unwrap()
                .is_empty()
        );
    }

    /// A PDF whose record is already longer than the text limit is indexed by
    /// its file name from the CDX alone. A PDF can't be read in part, so
    /// fetching it would only hold it in memory to throw it away: a crawl's
    /// 475 MB PDFs took an import past its memory limit that way.
    #[test]
    fn a_pdf_longer_than_the_extract_limit_is_indexed_by_name_unfetched() {
        let starts = HashMap::from([("w.warc.gz".to_string(), 0)]);
        let c = crate::wacz::CdxjRecord {
            url: "https://ex.test/docs/big.pdf?v=2".into(),
            timestamp: "20130321120000".into(),
            mime: "Application/PDF".into(),
            status: 200,
            filename: "w.warc.gz".into(),
            offset: 0,
            length: 60 * 1024 * 1024,
        };
        let lock = Mutex::new(());
        let mut held = None;
        let gate = Gate {
            lock: &lock,
            held: &mut held,
        };
        let records = fetch_raw_records(
            &NoFetch,
            &starts,
            &c,
            1024 * 1024 * 1024,
            50 * 1024 * 1024,
            &PDF,
            gate,
        )
        .unwrap();
        let [RawRecord::Html {
            url,
            timestamp,
            title,
            body,
            media_type,
            status,
            ..
        }] = records.as_slice()
        else {
            panic!("one PDF record");
        };
        assert_eq!(url, "https://ex.test/docs/big.pdf?v=2");
        assert_eq!(timestamp, "20130321120000");
        assert_eq!(title, "big.pdf");
        assert_eq!(body, "", "no text: it was never read");
        assert_eq!(media_type, "pdf");
        assert_eq!(*status, Some(200));
    }

    /// A fetch that notes it was called, then fails.
    #[derive(Clone, Default)]
    struct NotedFetch(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl RangeFetch for NotedFetch {
        fn total_len(&self) -> u64 {
            u64::MAX
        }
        fn fetch(&self, _: u64, _: u64) -> std::io::Result<Vec<u8>> {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(std::io::Error::other("noted"))
        }
    }

    /// The record holds the WARC and HTTP headers as well as the PDF, and
    /// gzip can grow an incompressible PDF slightly, so a record a little
    /// longer than the limit may hold a PDF within it, and is still read; so
    /// is any record that isn't a PDF, which is read in part.
    #[test]
    fn a_record_within_the_headroom_or_not_a_pdf_is_still_fetched() {
        let starts = HashMap::from([("w.warc.gz".to_string(), 0)]);
        let extract = 50 * 1024 * 1024;
        for (mime, length) in [
            ("application/pdf", extract as u64 + PDF_RECORD_HEADROOM),
            ("text/html", extract as u64 * 2),
        ] {
            let c = crate::wacz::CdxjRecord {
                url: "https://ex.test/a".into(),
                timestamp: String::new(),
                mime: mime.into(),
                status: 200,
                filename: "w.warc.gz".into(),
                offset: 0,
                length,
            };
            let lock = Mutex::new(());
            let mut held = None;
            let gate = Gate {
                lock: &lock,
                held: &mut held,
            };
            let fetch = NotedFetch::default();
            let records =
                fetch_raw_records(&fetch, &starts, &c, 1024 * 1024 * 1024, extract, &PDF, gate)
                    .unwrap();
            assert!(records.is_empty(), "{mime}: the fetch failed");
            assert!(
                fetch.0.load(std::sync::atomic::Ordering::SeqCst),
                "{mime} of {length} bytes is fetched"
            );
        }
    }

    #[test]
    fn a_content_types_case_does_not_matter() {
        let record = |mime: &str| crate::wacz::CdxjRecord {
            url: "https://ex.test/".into(),
            timestamp: String::new(),
            mime: mime.into(),
            status: 200,
            filename: "w".into(),
            offset: 0,
            length: 10,
        };
        for mime in ["text/html", "Text/HTML; charset=UTF-8", "APPLICATION/PDF"] {
            assert!(is_page_record(&record(mime)), "{mime}");
        }
        assert!(!is_page_record(&record("image/png")));
    }

    #[test]
    fn a_record_belongs_to_its_page_unless_another_page_claims_it() {
        let pages = HashMap::from([("https://ex.test/a", 0), ("https://ex.test/b", 1)]);
        assert!(belongs_to(
            "https://ex.test/a",
            "https://ex.test/a",
            &pages,
            true
        ));
        assert!(
            !belongs_to("https://ex.test/b", "https://ex.test/a", &pages, true),
            "another page's record, fetched in the same member, is that page's"
        );
        assert!(
            belongs_to("https://ex.test/a/", "https://ex.test/a", &pages, true),
            "a URI spelled differently from the CDX key is still this page's"
        );
        assert!(
            !belongs_to("https://ex.test/a/", "https://ex.test/b", &pages, false),
            "but only the first page's, of the pages that list the record"
        );
        assert!(belongs_to(
            "https://ex.test/b",
            "https://ex.test/b",
            &pages,
            false
        ));
    }

    /// A record already large as fetched is fetched with the lock held, so
    /// the workers cannot each download one at once.
    #[test]
    fn a_long_record_is_fetched_with_the_lock_held() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct LockedFetch<'a> {
            lock: &'a Mutex<()>,
            held_during_fetch: &'a AtomicBool,
        }
        impl RangeFetch for LockedFetch<'_> {
            fn total_len(&self) -> u64 {
                u64::MAX
            }
            fn fetch(&self, _: u64, _: u64) -> std::io::Result<Vec<u8>> {
                self.held_during_fetch
                    .store(self.lock.try_lock().is_err(), Ordering::SeqCst);
                Ok(Vec::new())
            }
        }
        let lock = Mutex::new(());
        let held_during_fetch = AtomicBool::new(false);
        let fetch = LockedFetch {
            lock: &lock,
            held_during_fetch: &held_during_fetch,
        };
        let starts = HashMap::from([("w".to_string(), 0)]);
        let c = crate::wacz::CdxjRecord {
            url: "https://ex.test/".into(),
            timestamp: String::new(),
            mime: "text/html".into(),
            status: 200,
            filename: "w".into(),
            offset: 0,
            length: SMALL_RECORD + 1,
        };
        let mut held = None;
        let gate = Gate {
            lock: &lock,
            held: &mut held,
        };
        fetch_raw_records(&fetch, &starts, &c, u64::MAX, usize::MAX, &PDF, gate).unwrap();
        assert!(held_during_fetch.load(Ordering::SeqCst));
    }

    /// A record whose host stalled fails the crawl; any other unreadable
    /// record is skipped. Skipped, a stall would be waited out again for
    /// every record after it.
    #[test]
    fn a_stalled_host_fails_the_crawl_where_a_bad_record_is_skipped() {
        struct Failing(std::io::ErrorKind);
        impl RangeFetch for Failing {
            fn total_len(&self) -> u64 {
                u64::MAX
            }
            fn fetch(&self, _: u64, _: u64) -> std::io::Result<Vec<u8>> {
                Err(std::io::Error::new(self.0, "no"))
            }
        }
        let starts = HashMap::from([("w".to_string(), 0)]);
        let c = crate::wacz::CdxjRecord {
            url: "https://ex.test/".into(),
            timestamp: String::new(),
            mime: "text/html".into(),
            status: 200,
            filename: "w".into(),
            offset: 0,
            length: 10,
        };
        let lock = Mutex::new(());
        let fetch = |kind| {
            let mut held = None;
            let gate = Gate {
                lock: &lock,
                held: &mut held,
            };
            fetch_raw_records(
                &Failing(kind),
                &starts,
                &c,
                u64::MAX,
                usize::MAX,
                &PDF,
                gate,
            )
        };
        assert!(fetch(std::io::ErrorKind::TimedOut).is_err());
        assert!(fetch(std::io::ErrorKind::ConnectionReset)
            .unwrap()
            .is_empty());
    }

    /// A record of a few MiB is read alone, not just one near the extract limit: PDFs
    /// just under 16 MiB took up to 1.2 GB each to extract, and four workers
    /// could be reading them at once, more than a 4 GB server holds. The guard
    /// is kept after the fetch, so it covers the record's extraction too.
    #[test]
    fn a_multi_megabyte_record_is_read_alone() {
        struct Empty;
        impl RangeFetch for Empty {
            fn total_len(&self) -> u64 {
                u64::MAX
            }
            fn fetch(&self, _: u64, _: u64) -> std::io::Result<Vec<u8>> {
                Ok(Vec::new())
            }
        }
        let starts = HashMap::from([("w".to_string(), 0)]);
        let c = crate::wacz::CdxjRecord {
            url: "https://ex.test/report.pdf".into(),
            timestamp: String::new(),
            mime: "application/pdf".into(),
            status: 200,
            filename: "w".into(),
            offset: 0,
            length: 3 * 1024 * 1024,
        };
        let lock = Mutex::new(());
        let mut held = None;
        let gate = Gate {
            lock: &lock,
            held: &mut held,
        };
        fetch_raw_records(&Empty, &starts, &c, u64::MAX, usize::MAX, &PDF, gate).unwrap();
        assert!(held.is_some(), "a 3 MiB record should wait its turn");
    }

    /// A response record of `content_type` at `uri`, holding `payload`.
    fn response(uri: &str, content_type: &str, payload: &[u8]) -> WarcRecord {
        WarcRecord {
            record_id: String::new(),
            concurrent_to: None,
            target_uri: uri.into(),
            timestamp: "20241117102601".into(),
            warc_type: if uri.starts_with("urn:") {
                "resource".into()
            } else {
                "response".into()
            },
            http_status: Some(200),
            content_type: content_type.into(),
            digest: String::new(),
            payload: payload.to_vec(),
            http_headers: Vec::new(),
            offset: 0,
            record_length: 0,
        }
    }

    /// `rec` as a fetched record reaches text extraction: its body decoded
    /// ([`decode_payload`]), under no member limit, then read for at most
    /// `extract` bytes.
    fn read(mut rec: WarcRecord, extract: usize) -> Option<RawRecord> {
        let lock = Mutex::new(());
        let mut held = None;
        decode_payload(
            &mut rec,
            extract,
            u64::MAX,
            Gate {
                lock: &lock,
                held: &mut held,
            },
        );
        record_to_raw(&rec, extract, &PDF)
    }

    /// [`response`], recorded with `headers`, as a crawler that kept the
    /// response's encoding stores it.
    fn encoded(
        uri: &str,
        content_type: &str,
        headers: &[(&str, &str)],
        payload: &[u8],
    ) -> WarcRecord {
        let mut rec = response(uri, content_type, payload);
        rec.http_headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        rec
    }

    fn gzip(b: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    fn brotli(b: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut out = Vec::new();
        {
            let mut w = ::brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
            w.write_all(b).unwrap();
        }
        out
    }

    const HYPERMAIL: &[u8] =
        b"<html><head><title>RE: Change language</title></head><body><p>POST or GET</p></body></html>";

    /// A response recorded as it was sent, compressed, is read as its text:
    /// lists.w3.org's pages came brotli-encoded, with a `chunked` header on a
    /// body the crawler had already unframed.
    #[test]
    fn a_compressed_page_is_read_as_its_text() {
        let lists = encoded(
            "https://lists.w3.org/Archives/Public/www-talk/2008NovDec/0044.html",
            "text/html",
            &[("Transfer-Encoding", "chunked"), ("Content-Encoding", "br")],
            &brotli(HYPERMAIL),
        );
        let gzipped = encoded(
            "https://ex.test/",
            "text/html",
            &[("Content-Encoding", "gzip")],
            &gzip(HYPERMAIL),
        );
        for rec in [lists, gzipped] {
            let uri = rec.target_uri.clone();
            let Some(RawRecord::Html { title, body, .. }) = read(rec, 1 << 20) else {
                panic!("{uri} should be a page");
            };
            assert_eq!(title, "RE: Change language");
            assert!(body.contains("POST or GET"), "{body}");
        }
    }

    /// A crawler that decoded the body but kept the header stores a body that
    /// isn't what the header says: it is read as stored.
    #[test]
    fn a_page_its_header_wrongly_calls_compressed_is_read_as_stored() {
        let rec = encoded(
            "https://ex.test/",
            "text/html",
            &[("Content-Encoding", "gzip")],
            HYPERMAIL,
        );
        let Some(RawRecord::Html { title, .. }) = read(rec, 1 << 20) else {
            panic!("the stored page should be read");
        };
        assert_eq!(title, "RE: Change language");
    }

    /// The extract limit counts decoded bytes: a compressed PDF that inflates
    /// past it is indexed by its file name, unread, however small it was
    /// stored.
    #[test]
    fn a_compressed_pdf_past_the_limit_once_inflated_is_unread() {
        let rec = encoded(
            "https://ex.test/report.pdf",
            "application/pdf",
            &[("Content-Encoding", "gzip")],
            &gzip(&[b'x'; 64]),
        );
        assert!(rec.payload.len() < 32);
        let Some(RawRecord::Html { title, body, .. }) = read(rec, 32) else {
            panic!("a PDF past the limit should still be a page");
        };
        assert_eq!(title, "report.pdf");
        assert!(body.is_empty());
    }

    /// With `index.max_extract_mb: 0`, no limit on text, a compressed body is
    /// still inflated no further than the record limit, which bounds a
    /// stored one.
    #[test]
    fn a_compressed_body_inflates_no_further_than_the_record_limit() {
        let mut rec = encoded(
            "https://ex.test/",
            "text/html",
            &[("Content-Encoding", "gzip")],
            &gzip(&vec![b'a'; 1 << 20]),
        );
        let lock = Mutex::new(());
        let mut held = None;
        decode_payload(
            &mut rec,
            usize::MAX,
            1000,
            Gate {
                lock: &lock,
                held: &mut held,
            },
        );
        assert!(rec.payload.len() <= 1000, "{}", rec.payload.len());
    }

    /// A body that inflates past `SMALL_RECORD` takes the large-record lock
    /// before it is held whole, as a record that large as stored does, so
    /// workers don't each hold one at once. A small one doesn't.
    #[test]
    fn a_body_inflating_past_a_small_record_waits_its_turn() {
        let lock = Mutex::new(());
        let big = SMALL_RECORD as usize + 1;
        for (size, takes_lock) in [(1000, false), (big, true)] {
            let page = [b"<html><body>".as_slice(), &vec![b'a'; size]].concat();
            let mut rec = encoded(
                "https://ex.test/",
                "text/html",
                &[("Content-Encoding", "br")],
                &brotli(&page),
            );
            let mut held = None;
            decode_payload(
                &mut rec,
                usize::MAX,
                u64::MAX,
                Gate {
                    lock: &lock,
                    held: &mut held,
                },
            );
            assert_eq!(rec.payload, page, "{size}");
            assert_eq!(held.is_some(), takes_lock, "{size}");
        }
    }

    /// A PDF can't be read in part, so one past the limit isn't parsed. It is
    /// still a page, found by its file name, rather than left out of search.
    #[test]
    fn a_pdf_past_the_extract_limit_is_indexed_by_name_unread() {
        // Not a PDF at all: if it were parsed it would yield nothing, and the
        // record would be dropped rather than indexed.
        let rec = response(
            "https://ex.test/docs/ART-2016-Report.pdf?x=1",
            "application/pdf",
            &[b'x'; 64],
        );
        let Some(RawRecord::Html {
            title,
            body,
            media_type,
            ..
        }) = record_to_raw(&rec, 32, &PDF)
        else {
            panic!("a PDF past the limit should still be a page");
        };
        assert_eq!(title, "ART-2016-Report.pdf");
        assert!(body.is_empty());
        assert_eq!(media_type, "pdf");
        // Within the limit the same bytes are parsed, find no PDF, and drop.
        assert!(record_to_raw(&rec, 64, &PDF).is_none());
    }

    /// HTML and rendered text are read only as far as the limit, and a cut in
    /// the middle of a character drops the whole character.
    #[test]
    fn text_past_the_extract_limit_is_not_read() {
        let html = response(
            "https://ex.test/",
            "text/html",
            b"<html><body><p>kept</p><p>dropped</p></body></html>",
        );
        let Some(RawRecord::Html { body, .. }) = record_to_raw(&html, 25, &PDF) else {
            panic!("the page's start should be read");
        };
        assert!(body.contains("kept") && !body.contains("dropped"), "{body}");

        // "é" is two bytes, so 5 bytes in falls inside the third one.
        let text = response("urn:text:https://ex.test/", "text/plain", "éééé".as_bytes());
        let Some(RawRecord::Text { text, .. }) = record_to_raw(&text, 5, &PDF) else {
            panic!("rendered text should be read");
        };
        assert_eq!(text, "éé");
    }

    /// A record that many pages' CDX lines point at is fetched once, and
    /// copied into only the first of them, rather than extracted again for
    /// each (pen test #228). A record that does hold several pages' records
    /// still reaches each of them.
    #[test]
    fn a_record_many_pages_point_at_is_fetched_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        #[derive(Clone)]
        struct Counting(Arc<Vec<u8>>, Arc<AtomicUsize>);
        impl RangeFetch for Counting {
            fn total_len(&self) -> u64 {
                self.0.len() as u64
            }
            fn fetch(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
                self.1.fetch_add(1, Ordering::SeqCst);
                Ok(self.0[start as usize..end as usize].to_vec())
            }
        }
        let record = |uri: &str, words: &str| {
            let html = format!("<html><title>{words}</title><body>{words}</body></html>");
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{html}",
                html.len()
            );
            format!(
                "WARC/1.0\r\nWARC-Type: response\r\nWARC-Target-URI: {uri}\r\n\
                 WARC-Date: 2024-11-17T10:26:01Z\r\nWARC-Record-ID: <urn:uuid:{uri}>\r\n\
                 Content-Type: application/http; msgtype=response\r\n\
                 Content-Length: {}\r\n\r\n{http}\r\n\r\n",
                http.len()
            )
        };
        let line = |url: &str, length: usize| crate::wacz::CdxjRecord {
            url: url.into(),
            timestamp: "20241117102601".into(),
            mime: "text/html".into(),
            status: 200,
            filename: "w.warc".into(),
            offset: 0,
            length: length as u64,
        };
        let no_lists = {
            let mut buf = Vec::new();
            zip::ZipWriter::new(std::io::Cursor::new(&mut buf))
                .finish()
                .unwrap();
            buf
        };
        let index = |warc: String, cdx: Vec<crate::wacz::CdxjRecord>| {
            let fetches = Arc::new(AtomicUsize::new(0));
            let tmp = tempfile::TempDir::new().unwrap();
            let search = Mutex::new(SearchIndex::open(tmp.path()).unwrap());
            let docs = Docs {
                crawl_id: "c",
                crawl_name: "c",
                collection: "c",
                search: &search,
                read_limit: crate::wacz::DEFAULT_MEMBER_LIMIT,
                extract_limit: crate::config::DEFAULT_EXTRACT_BYTES,
                pdf: PDF,
                scratch: &crate::wacz::Scratch::new(None),
            };
            let stats = index_pages(
                PageSource {
                    fetch: Counting(Arc::new(warc.into_bytes()), fetches.clone()),
                    cdx: &cdx,
                    starts: &HashMap::from([("w.warc".to_string(), 0)]),
                    open_lists: || -> Result<_> {
                        Ok(zip::ZipArchive::new(std::io::Cursor::new(
                            no_lists.clone(),
                        ))?)
                    },
                },
                &Run {
                    docs: &docs,
                    label: "t",
                    concurrency: 1,
                    progress: crate::index::no_progress(),
                },
            )
            .unwrap();
            (stats.pages, fetches.load(Ordering::SeqCst))
        };

        // One record, under a URL no line names, and a thousand lines at it.
        let warc = record("https://ex.test/real", "real");
        let cdx = (0..1000)
            .map(|i| line(&format!("https://ex.test/{i}"), warc.len()))
            .collect();
        assert_eq!(index(warc, cdx), (1, 1), "(pages, fetches)");

        // Two pages' records in one member, each with its line at it.
        let warc = record("https://ex.test/a", "aaa") + &record("https://ex.test/b", "bbb");
        let cdx = vec![
            line("https://ex.test/a", warc.len()),
            line("https://ex.test/b", warc.len()),
        ];
        assert_eq!(index(warc, cdx), (2, 2), "(pages, fetches)");
    }

    /// The second pass over the page lists must reach every page the first
    /// listed; if a read falls short the second time, the crawl is refused
    /// rather than written with pages missing their text.
    #[test]
    fn a_second_pass_that_falls_short_is_refused() {
        use std::io::Write;
        let lists = |lines: &[&str]| {
            let mut buf = Vec::new();
            {
                let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
                zw.start_file(
                    "pages/extraPages.jsonl",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
                for line in lines {
                    writeln!(zw, "{line}").unwrap();
                }
                zw.finish().unwrap();
            }
            buf
        };
        let full = lists(&[
            r#"{"url":"https://ex.test/a","text":"aaa"}"#,
            r#"{"url":"https://ex.test/b","text":"bbb"}"#,
        ]);
        let short = lists(&[r#"{"url":"https://ex.test/a","text":"aaa"}"#]);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let open_lists = || -> Result<_> {
            let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let bytes = if n == 0 { full.clone() } else { short.clone() };
            Ok(zip::ZipArchive::new(std::io::Cursor::new(bytes))?)
        };
        let tmp = tempfile::TempDir::new().unwrap();
        let search = Mutex::new(SearchIndex::open(tmp.path()).unwrap());
        let docs = Docs {
            crawl_id: "c",
            crawl_name: "c",
            collection: "c",
            search: &search,
            read_limit: crate::wacz::DEFAULT_MEMBER_LIMIT,
            extract_limit: crate::config::DEFAULT_EXTRACT_BYTES,
            pdf: PDF,
            scratch: &crate::wacz::Scratch::new(None),
        };
        let err = index_pages(
            PageSource {
                fetch: NoFetch,
                cdx: &[],
                starts: &HashMap::new(),
                open_lists,
            },
            &Run {
                docs: &docs,
                label: "t",
                concurrency: 1,
                progress: crate::index::no_progress(),
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("1 of 2"), "{err}");
    }

    /// Extracted WARCs read as one address space: each at its base, and no
    /// record across two files.
    #[test]
    fn concat_fetch_reads_each_file_at_its_base() {
        use std::io::Write;
        let file = |bytes: &[u8]| {
            let mut f = tempfile::NamedTempFile::new().unwrap();
            f.write_all(bytes).unwrap();
            f
        };
        let files = vec![
            ("one".to_string(), file(b"abc")),
            ("two".to_string(), file(b"defgh")),
        ];
        let (fetch, starts) = ConcatFetch::open(&files).unwrap();
        assert_eq!(fetch.total_len(), 8);
        assert_eq!(starts["one"], 0);
        assert_eq!(starts["two"], 3);
        assert_eq!(fetch.fetch(0, 3).unwrap(), b"abc");
        assert_eq!(fetch.fetch(4, 6).unwrap(), b"ef");
        assert!(
            fetch.fetch(2, 5).is_err(),
            "a span across two files is refused"
        );
    }
}
