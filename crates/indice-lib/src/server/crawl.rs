//! The crawl detail page: one WACZ's provenance, fixity, and captures; and
//! the replay manifest and page list for a crawl written into several WACZs.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::collections::{Manifest, Wacz};
use crate::i18n::FluentArg;
use crate::views;

use super::*;

pub(super) async fn crawl_page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> impl IntoResponse {
    let l10n = super::i18n::negotiate_headers(&state, &headers);
    let manifest = match Manifest::open(&state.index_dir) {
        Ok(m) => m,
        Err(e) => return error_response(&l10n, e).into_response(),
    };
    // Everything the page shows comes from the record `/api/crawls/{id}`
    // serves, so the two agree; the page adds formatting and translation.
    let (Some(c), Some(record)) = (
        manifest.wacz_by_id(&id),
        super::catalog::crawl(&state, &manifest, &id),
    ) else {
        return not_found(&l10n, "error-crawl-not-found");
    };
    let local = |url: &str| on_site(&state, url);

    let display_name = c.display_name_in(&l10n);
    let crumb = record
        .collection
        .as_ref()
        .map(|col| (col.id.clone(), col.name.clone()));

    // Each seed page replays at its own address; one that cannot form a
    // replay link is still listed, unlinked, as the JSON lists it.
    let pages: Vec<views::PageItem> = record
        .seed_pages
        .iter()
        .map(|p| views::PageItem {
            href: p.replay_url.as_deref().map(local),
            title: p.title.clone().unwrap_or_else(|| p.url.clone()),
            url: p.url.clone(),
        })
        .collect();

    let chrome = chrome(&state, &headers);
    let l10n = &chrome.l10n;
    let provenance = provenance_rows(l10n, &record);

    // Match the handler's rule exactly: an admin may remove any crawl, a
    // curator only one they accessioned.
    let scope_id = id.clone();
    let crawl_overview = state
        .read_index(move |s| s.facet_overview_scoped(crate::search::FacetScope::Crawl(&scope_id)))
        .await
        .unwrap_or_default();
    let added_by = c.added_by.as_ref().map(|s| s.as_str());
    let can_delete =
        resolve_caller(&state, &headers).is_some_and(|(p, _)| p.may_delete_crawl(added_by));
    let page = views::CrawlPage {
        id: id.clone(),
        crumb,
        original_name: (display_name != record.name).then(|| record.name.clone()),
        name: display_name,
        description: record.description.clone(),
        note: record.note.as_deref().map(crate::markdown::render),
        thumb: record.thumbnail_url.as_deref().map(local),
        replay_href: record.replay_url.as_deref().map(local),
        remote: record.remote,
        provenance,
        status_counts: record.status_counts.iter().map(|(k, v)| (*k, *v)).collect(),
        source: source_line(l10n, &record.source),
        size: l10n.size(record.size_bytes),
        sha_short: record
            .sha256
            .get(..16)
            .unwrap_or(&record.sha256)
            .to_string(),
        sha_full: record.sha256.clone(),
        crawled: record.crawled.as_deref().map(|d| day_in_words(l10n, d)),
        indexed: day_in_words(l10n, &record.indexed),
        present: record.present,
        facets: scoped_facet_sections(l10n, &crawl_overview.facets, &format!("crawl:{id}")),
        pages,
        can_delete,
        chrome,
    };

    views::crawl(&page).into_response()
}

/// Where the WACZ lives, said for a reader, from the record the JSON sends,
/// so the page can show nothing the record holds back.
fn source_line(l10n: &L10n, s: &super::catalog::SourceRecord) -> String {
    use super::catalog::SourceKind;
    use crate::i18n::FluentArg::Str;
    let host = Str(s.host.as_deref().unwrap_or(""));
    let file = Str(s.file.as_deref().unwrap_or(""));
    match s.kind {
        SourceKind::File => l10n.tr_args("source-describe-file", &[("path", file)]),
        SourceKind::Url => l10n.tr_args(
            "source-describe-url",
            &[("url", Str(s.url.as_deref().unwrap_or("")))],
        ),
        SourceKind::Browsertrix => l10n.tr_args(
            "source-describe-browsertrix",
            &[("host", host), ("file", file)],
        ),
        SourceKind::BrowsertrixPublic => l10n.tr_args(
            "source-describe-browsertrix-public",
            &[("host", host), ("file", file)],
        ),
    }
}

/// The provenance panel: how the crawl was produced. Only rows with data show.
fn provenance_rows(l10n: &L10n, record: &super::catalog::CrawlRecord) -> Vec<views::MetaRow> {
    let p = &record.provenance;
    let mut rows = Vec::new();
    if let Some(bt) = &p.browsertrix {
        // Attribution for content pulled in via `indice import browsertrix`.
        rows.push(views::MetaRow::new(
            &l10n.tr("meta-source"),
            format!("Browsertrix ({})", bt.host),
        ));
        if let Some(rating) = bt.review_rating {
            rows.push(views::MetaRow::new(
                &l10n.tr("meta-review"),
                review_label(l10n, rating),
            ));
        }
        if let Some(item) = &bt.item_id {
            rows.push(views::MetaRow::mono(
                &l10n.tr("meta-browsertrix-item"),
                item.clone(),
            ));
        }
    }
    if let Some(ait) = &p.archive_it {
        // Attribution for content pulled in via `indice import archive-it`.
        rows.push(views::MetaRow::new(
            &l10n.tr("meta-source"),
            format!("Archive-It ({})", ait.host),
        ));
        if let Some(title) = &ait.collection_title {
            rows.push(views::MetaRow::new(
                &l10n.tr("meta-collection"),
                title.clone(),
            ));
        }
        if let Some(crawl) = ait.crawl_id {
            rows.push(views::MetaRow::mono(
                &l10n.tr("meta-crawl"),
                crawl.to_string(),
            ));
        }
        if let Some(n) = ait.warc_count {
            rows.push(views::MetaRow::new(
                &l10n.tr("meta-warc-files"),
                n.to_string(),
            ));
        }
    }
    if !p.software.is_empty() {
        rows.push(views::MetaRow::new(
            &l10n.tr("meta-software"),
            p.software.join(", "),
        ));
    }
    if let Some(op) = &p.operator {
        rows.push(views::MetaRow::new(&l10n.tr("meta-operator"), op.clone()));
    }
    if let Some(ua) = &p.user_agent {
        rows.push(views::MetaRow::mono(
            &l10n.tr("meta-user-agent"),
            ua.clone(),
        ));
    }
    if let Some(rb) = &p.robots {
        rows.push(views::MetaRow::new(&l10n.tr("meta-robots"), rb.clone()));
    }
    if let Some(h) = &p.hostname {
        rows.push(views::MetaRow::mono(&l10n.tr("meta-crawl-host"), h.clone()));
    }
    if let Some(part) = &p.is_part_of {
        rows.push(views::MetaRow::new(&l10n.tr("meta-part-of"), part.clone()));
    }
    if let Some(ct) = &p.conforms_to {
        rows.push(views::MetaRow::mono(
            &l10n.tr("meta-conforms-to"),
            ct.clone(),
        ));
    }
    if !p.keywords.is_empty() {
        rows.push(views::MetaRow::new(
            &l10n.tr("meta-keywords"),
            p.keywords.join(", "),
        ));
    }
    if !p.licenses.is_empty() {
        rows.push(views::MetaRow::new(
            &l10n.tr("meta-license"),
            p.licenses.join(", "),
        ));
    }
    if let Some(n) = p.nested_waczs {
        rows.push(views::MetaRow::new(
            &l10n.tr("meta-multi-wacz"),
            l10n.tr_args(
                "meta-multi-wacz-value",
                &[
                    (
                        "count",
                        FluentArg::Num(i64::try_from(n).unwrap_or(i64::MAX)),
                    ),
                    ("shown", FluentArg::Str(&l10n.number(n))),
                ],
            ),
        ));
    }
    if let Some(n) = p.page_count {
        rows.push(views::MetaRow::new(&l10n.tr("meta-pages"), l10n.number(n)));
    }
    if let Some(q) = capture_quality(l10n, &record.status_counts) {
        rows.push(views::MetaRow::new(&l10n.tr("meta-capture-quality"), q));
    }
    if let Some(range) = date_span(
        l10n,
        record.capture_start.as_deref(),
        record.capture_end.as_deref(),
    ) {
        rows.push(views::MetaRow::new(&l10n.tr("meta-capture-dates"), range));
    }
    if let Some(m) = &p.wacz_modified {
        rows.push(views::MetaRow::new(
            &l10n.tr("meta-wacz-modified"),
            day_in_words(l10n, m),
        ));
    }
    if let Some(name) = &record.added_by {
        rows.push(views::MetaRow::new(&l10n.tr("meta-added-by"), name.clone()));
    }
    rows
}

/// `GET /crawl/{id}/replay.json`: a wabac multi-WACZ manifest of every WACZ
/// the crawl was written into (`Manifest::crawl_files`), for replaying a page
/// of a Browsertrix crawl whose stylesheets and scripts sit in another of its
/// files, and for a streamed Browsertrix crawl of one file, which is read
/// through it from a presigned URL (`replay_manifest`). Any other crawl in one
/// WACZ replays its `/files/{id}` directly instead (`crawl_replay_source`),
/// but is answered here too.
pub(super) async fn crawl_replay_json(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let manifest = match Manifest::open(&state.index_dir) {
        Ok(m) => m,
        Err(e) => return error_response(&L10n::default(), e),
    };
    let Some(w) = manifest.wacz_by_id(&id) else {
        return (StatusCode::NOT_FOUND, "crawl not found").into_response();
    };
    let files = manifest.crawl_files(w);
    // One crawl is one Browsertrix item or collection: one lookup at most.
    let presigned = match &state.resolver {
        Some(resolver) => super::presigned::urls_for(&state.presigned, resolver, &files).await,
        None => HashMap::new(),
    };
    // Each file is its own crawl to wabac, which then tries the first three
    // by name for a resource a page's file lacks: the crawl's first files.
    let named: Vec<ReplayFile> = crawl_file_names(&files)
        .into_iter()
        .map(|(name, wacz)| ReplayFile {
            crawl: name.clone(),
            name,
            wacz,
        })
        .collect();
    replay_manifest(
        &named,
        &presigned,
        Some(format!("/crawl/{}/pages", url_encode(&w.id))),
        // English: the manifest is read by ReplayWeb.page on the replay origin,
        // which answers the same bytes to every reader.
        &w.display_name(),
        w.description.as_deref(),
    )
}

/// `GET /crawl/{id}/pages`: where wabac asks which of a crawl's WACZs holds a
/// page, for `crawl_replay_json`. Answers only for the crawl's own files.
pub(super) async fn crawl_pages(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Query(params): Query<PagesParams>,
) -> Response {
    let manifest = match Manifest::open(&state.index_dir) {
        Ok(m) => m,
        Err(e) => return error_response(&L10n::default(), e),
    };
    let Some(w) = manifest.wacz_by_id(&id) else {
        return (StatusCode::NOT_FOUND, "crawl not found").into_response();
    };
    let files = crawl_file_names(&manifest.crawl_files(w))
        .into_iter()
        .map(|(name, f)| (f.id.clone(), name))
        .collect();
    pages_response(&state, PagesFor::Crawls(files), params).await
}

/// The names a crawl's files go by in its manifest: each file's place in
/// `crawl_files`, zero-padded, then its id (`00-6bdd2cb1`, `01-…`).
///
/// For a resource that isn't in its page's file, wabac tries the first three
/// files by name, in sorted order, which is how it reads them back from its
/// cache whatever order the manifest gives; and it puts a name that looks like
/// an integer before all the others. A file's bare id is eight hex digits,
/// sometimes all digits. Named by place, the files sort in the crawl's own
/// order, earliest first, so the first three are the crawl's first files,
/// where a crawl fetches the stylesheets and scripts every page shares.
pub(super) fn crawl_file_names<'a>(files: &[&'a Wacz]) -> Vec<(String, &'a Wacz)> {
    let width = files.len().saturating_sub(1).to_string().len();
    files
        .iter()
        .enumerate()
        .map(|(i, w)| (format!("{i:0width$}-{}", w.id), *w))
        .collect()
}

/// What replay loads for a page of crawl `w`: the crawl's `replay.json`, which
/// lists every file the crawl was written into, for a crawl of several files
/// or a streamed Browsertrix one (read from presigned URLs); else its own
/// `/files/{id}`.
pub(super) fn crawl_replay_source(manifest: &Manifest, w: &Wacz) -> String {
    if manifest.crawl_files(w).len() > 1 || super::presigned::is_presigned(w) {
        format!("/crawl/{}/replay.json", url_encode(&w.id))
    } else {
        viewer_source(w)
    }
}
