//! The read model: what the instance, its collections and its crawls show a
//! visitor, as plain records.
//!
//! The JSON API serializes these records, and the crawl, collection and home
//! pages are built from the same ones, adding only formatting and
//! translation. A fact reaches the page and the JSON through one function
//! here or reaches neither, so the two cannot drift apart, and nothing a page
//! hides can appear in the JSON: custody is a display name, never the stored
//! `SubjectId`, and a local file is its name, never its place on the disk.
//!
//! Values are raw: sizes in bytes, timestamps in ISO 8601, a crawl note in its
//! Markdown source. A field with no value is left out rather than `null`.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::collections::{host_of, Collection, Manifest, Source, Wacz};
use crate::identity::SubjectId;

use super::*;

/// One crawl, as its page shows it.
#[derive(Serialize)]
pub(super) struct CrawlRecord {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The crawl note, as Markdown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `None` when the crawl's collection is missing from the manifest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<CollectionRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seed_pages: Vec<SeedPageRecord>,
    pub provenance: Provenance,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub status_counts: BTreeMap<u16, u64>,
    pub source: SourceRecord,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crawled: Option<String>,
    pub indexed: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_end: Option<String>,
    /// Whether the WACZ can be read now: a local file that is on disk, or a
    /// remote one.
    pub present: bool,
    /// Fetched from a remote host at replay time, not stored in the home.
    pub remote: bool,
    /// Who accessioned the crawl, by display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_by: Option<String>,
    pub url: String,
    pub api_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

/// The collection a record belongs to.
#[derive(Serialize)]
pub(super) struct CollectionRef {
    pub id: String,
    pub name: String,
    pub url: String,
    pub api_url: String,
}

#[derive(Serialize)]
pub(super) struct SeedPageRecord {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub timestamp: String,
    /// `None` for a URL that cannot form a replay link; the page still lists
    /// it, unlinked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_url: Option<String>,
}

/// How the crawl was produced, as the page's provenance panel lists it.
#[derive(Serialize)]
pub(super) struct Provenance {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub software: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub robots: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_part_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conforms_to: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub licenses: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nested_waczs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wacz_modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browsertrix: Option<BrowsertrixProvenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_it: Option<ArchiveItProvenance>,
}

/// A crawl imported from Browsertrix: the host without its scheme, and the
/// archived item, as the page shows them. The org and the resource hash stay
/// out.
#[derive(Serialize)]
pub(super) struct BrowsertrixProvenance {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_rating: Option<u8>,
}

/// A crawl built from an Archive-It crawl. The page hides a zero or empty
/// value, so the record leaves it out.
#[derive(Serialize)]
pub(super) struct ArchiveItProvenance {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crawl_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warc_count: Option<u64>,
}

/// Where the WACZ lives, reduced to what a visitor may see.
#[derive(Serialize)]
pub(super) struct SourceRecord {
    pub kind: SourceKind,
    /// A local file's name, or a Browsertrix resource's: never a path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A Browsertrix host, without its scheme or any path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// Which kind of [`Source`] a record describes, sent as `file`, `url`,
/// `browsertrix` or `browsertrix-public`.
#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum SourceKind {
    File,
    Url,
    Browsertrix,
    BrowsertrixPublic,
}

/// One collection, as its page shows it.
#[derive(Serialize)]
pub(super) struct CollectionRecord {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub finding_aid: FindingAid,
    pub crawl_count: usize,
    pub total_size_bytes: u64,
    /// Every tool that produced a member crawl, without repeats.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub software: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_end: Option<String>,
    /// The members' status counts, summed.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub status_counts: BTreeMap<u16, u64>,
    pub created: String,
    /// Who created the collection, by display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drafted: Option<DraftedRecord>,
    pub annotation_count: usize,
    /// Newest first, as the page lists them.
    pub crawls: Vec<CrawlSummary>,
    pub url: String,
    pub api_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

/// The curator's description of a collection.
#[derive(Serialize)]
pub(super) struct FindingAid {
    /// As Markdown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub narrative: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub curator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dates: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rights: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<String>,
}

/// Which parts of the finding aid a language model drafted, as the page's
/// note says. When it drafted them is not shown, so it stays out.
#[derive(Serialize)]
pub(super) struct DraftedRecord {
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub service: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// Whoever last saved the finding aid, by display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
}

/// A crawl in a collection's list.
#[derive(Serialize)]
pub(super) struct CrawlSummary {
    pub id: String,
    pub name: String,
    /// When its first capture was made: the date the list shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_start: Option<String>,
    pub present: bool,
    pub remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub software: Vec<String>,
    pub url: String,
    pub api_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

/// The instance: what it is and where its other routes are.
#[derive(Serialize)]
pub(super) struct InstanceRecord {
    /// The configured `site.name`, else indice's own.
    pub name: String,
    pub indice_version: &'static str,
    /// Bumped when a field is removed or renamed; adding one is not.
    pub api_version: u32,
    pub collection_count: usize,
    pub crawl_count: usize,
    /// What this instance serves beyond these records.
    pub capabilities: Vec<&'static str>,
    pub base_url: String,
    pub endpoints: Endpoints,
}

#[derive(Serialize)]
pub(super) struct Endpoints {
    pub collections: String,
    pub search: String,
}

pub(super) fn instance(state: &AppState, manifest: &Manifest) -> InstanceRecord {
    let origin = &state.origin;
    InstanceRecord {
        name: state.site.name.clone(),
        indice_version: env!("CARGO_PKG_VERSION"),
        api_version: 1,
        collection_count: manifest.collections.len(),
        crawl_count: manifest.waczs.len(),
        capabilities: vec!["search"],
        base_url: origin.clone(),
        endpoints: Endpoints {
            collections: format!("{origin}/api/collections"),
            search: format!("{origin}/api/search"),
        },
    }
}

/// A collection in the list, as its homepage card shows it.
#[derive(Serialize)]
pub(super) struct CollectionSummary {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub crawl_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_end: Option<String>,
    /// Whether any crawl is stored in this archive, and whether any is fetched
    /// from a remote host: both for a mixed collection.
    pub has_local: bool,
    pub has_remote: bool,
    pub url: String,
    pub api_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

/// Every collection, in the homepage's order.
pub(super) fn collections(state: &AppState, manifest: &Manifest) -> Vec<CollectionSummary> {
    let origin = &state.origin;
    manifest
        .collections
        .iter()
        .map(|c| {
            let members: Vec<&Wacz> = manifest.members_of(&c.id).collect();
            let (capture_start, capture_end) = capture_span(&members);
            let refs = collection_ref(state, c.id.as_ref(), &c.name);
            CollectionSummary {
                id: refs.id,
                name: refs.name,
                description: c.description.clone(),
                crawl_count: members.len(),
                capture_start,
                capture_end,
                has_local: members.iter().any(|w| !w.source.is_remote()),
                has_remote: members.iter().any(|w| w.source.is_remote()),
                url: refs.url,
                api_url: refs.api_url,
                replay_url: collection_replay_href(&c.id, collection_default_page(&members))
                    .map(|h| format!("{origin}{h}")),
                thumbnail_url: collection_thumbnail(state, c, &members)
                    .map(|h| format!("{origin}{h}")),
            }
        })
        .collect()
}

/// The earliest and latest captures across `members`, in ISO 8601.
fn capture_span(members: &[&Wacz]) -> (Option<String>, Option<String>) {
    (
        members
            .iter()
            .filter_map(|w| w.capture_start.as_deref())
            .min()
            .map(ts_to_iso),
        members
            .iter()
            .filter_map(|w| w.capture_end.as_deref())
            .max()
            .map(ts_to_iso),
    )
}

/// A collection's representative image: the one a curator set, else the
/// first member crawl's.
fn collection_thumbnail(state: &AppState, c: &Collection, members: &[&Wacz]) -> Option<String> {
    collection_thumb_href(&state.home, &c.id).or_else(|| {
        members
            .iter()
            .find_map(|w| thumb_href(&state.home, &state.index_dir, &w.collection, &w.id))
    })
}

/// The collection `id`, matched exactly, or `None` when there is no such
/// collection.
pub(super) fn collection(
    state: &AppState,
    manifest: &Manifest,
    id: &str,
) -> Option<CollectionRecord> {
    let c = manifest.collection_by_id(id)?;
    let origin = &state.origin;
    let members: Vec<&Wacz> = manifest.members_of(id).collect();
    let mut newest_first = members.clone();
    // A crawl with no recorded date sorts last.
    newest_first.sort_by(|a, b| b.capture_start.cmp(&a.capture_start));
    let refs = collection_ref(state, c.id.as_ref(), &c.name);
    let (capture_start, capture_end) = capture_span(&members);
    Some(CollectionRecord {
        id: refs.id,
        name: refs.name,
        description: c.description.clone(),
        finding_aid: FindingAid {
            narrative: c.narrative.clone(),
            curator: c.curator.clone(),
            creator: c.creator.clone(),
            dates: c.dates.clone(),
            rights: c.rights.clone(),
            subjects: c.subjects.clone(),
        },
        crawl_count: members.len(),
        total_size_bytes: members.iter().map(|w| w.file_size).sum(),
        software: collection_software(&members),
        capture_start,
        capture_end,
        status_counts: merged_status_counts(&members),
        created: c.created.clone(),
        created_by: c.created_by.as_ref().map(|s| custody_name(state, s)),
        drafted: drafted(state, c),
        annotation_count: crate::annotations::load(&state.home, &c.id)
            .map(|v| v.len())
            .unwrap_or(0),
        crawls: newest_first
            .iter()
            .map(|w| crawl_summary(state, w))
            .collect(),
        url: refs.url,
        api_url: refs.api_url,
        replay_url: collection_replay_href(&c.id, collection_default_page(&members))
            .map(|h| format!("{origin}{h}")),
        thumbnail_url: collection_thumbnail(state, c, &members).map(|h| format!("{origin}{h}")),
    })
}

fn drafted(state: &AppState, c: &Collection) -> Option<DraftedRecord> {
    let d = c.drafted.as_ref()?;
    Some(DraftedRecord {
        model: d.model.clone(),
        service: d.service.clone(),
        fields: d.fields.clone(),
        reviewed_by: c.updated_by.as_ref().map(|s| custody_name(state, s)),
    })
}

fn crawl_summary(state: &AppState, w: &Wacz) -> CrawlSummary {
    let origin = &state.origin;
    CrawlSummary {
        id: w.id.clone(),
        name: w.name.clone(),
        capture_start: w.capture_start.as_deref().map(ts_to_iso),
        present: w.is_present(&state.home),
        remote: w.source.is_remote(),
        page_count: w.page_count,
        software: w.software.clone(),
        url: format!("{origin}/crawl/{}", url_encode(&w.id)),
        api_url: format!("{origin}/api/crawls/{}", url_encode(&w.id)),
        thumbnail_url: thumb_href(&state.home, &state.index_dir, &w.collection, &w.id)
            .map(|h| format!("{origin}{h}")),
    }
}

/// The crawl `id`, matched exactly, or `None` when there is no such crawl.
pub(super) fn crawl(state: &AppState, manifest: &Manifest, id: &str) -> Option<CrawlRecord> {
    let c = manifest.wacz_by_id(id)?;
    let origin = &state.origin;
    let collection = manifest
        .collection_by_id(&c.collection)
        .map(|col| collection_ref(state, col.id.as_ref(), &col.name));
    let scope = ReplayScope::Crawl(&c.id);
    let seed_pages: Vec<SeedPageRecord> = c
        .seed_pages
        .iter()
        .map(|p| SeedPageRecord {
            url: p.url.clone(),
            title: p.title.clone(),
            timestamp: ts_to_iso(&p.ts),
            replay_url: replay_href(scope, &p.ts, &p.url).map(|h| format!("{origin}{h}")),
        })
        .collect();
    // The Replay button opens the first seed page that can be replayed.
    let replay_url = seed_pages.iter().find_map(|p| p.replay_url.clone());
    Some(CrawlRecord {
        id: c.id.clone(),
        name: c.name.clone(),
        description: c.description.clone(),
        note: crate::collections::read_crawl_note(&state.home, &c.collection, &c.id),
        collection,
        seed_pages,
        provenance: provenance(c),
        status_counts: c.status_counts.clone(),
        source: source_record(&c.source),
        size_bytes: c.file_size,
        sha256: c.sha256.clone(),
        crawled: c.crawl_date.clone(),
        indexed: c.date_indexed.clone(),
        capture_start: c.capture_start.as_deref().map(ts_to_iso),
        capture_end: c.capture_end.as_deref().map(ts_to_iso),
        present: c.is_present(&state.home),
        remote: c.source.is_remote(),
        added_by: c.added_by.as_ref().map(|s| custody_name(state, s)),
        url: format!("{origin}/crawl/{}", url_encode(&c.id)),
        api_url: format!("{origin}/api/crawls/{}", url_encode(&c.id)),
        replay_url,
        thumbnail_url: thumb_href(&state.home, &state.index_dir, &c.collection, &c.id)
            .map(|h| format!("{origin}{h}")),
    })
}

/// The name custody is shown by. Every page is public, so a stored
/// `SubjectId` is resolved through the roster rather than printed; a subject
/// the roster no longer lists still gets the roster's name for a stranger.
pub(super) fn custody_name(state: &AppState, subject: &SubjectId) -> String {
    state
        .users
        .current()
        .resolve(subject.clone())
        .display_name()
        .to_string()
}

fn collection_ref(state: &AppState, id: &str, name: &str) -> CollectionRef {
    let origin = &state.origin;
    CollectionRef {
        id: id.to_string(),
        name: name.to_string(),
        url: format!("{origin}/collection/{}", url_encode(id)),
        api_url: format!("{origin}/api/collections/{}", url_encode(id)),
    }
}

fn provenance(c: &Wacz) -> Provenance {
    Provenance {
        software: c.software.clone(),
        operator: c.operator.clone(),
        user_agent: c.user_agent.clone(),
        robots: c.robots.clone(),
        hostname: c.hostname.clone(),
        is_part_of: c.is_part_of.clone(),
        conforms_to: c.conforms_to.clone(),
        keywords: c.keywords.clone(),
        licenses: c.licenses.clone(),
        page_count: c.page_count,
        nested_waczs: c.nested_waczs,
        wacz_modified: c.modified.clone(),
        browsertrix: c.browsertrix.as_ref().map(|bt| BrowsertrixProvenance {
            host: host_of(&bt.host).to_string(),
            item_id: non_empty(&bt.item_id),
            review_rating: bt.review_status,
        }),
        archive_it: c.archive_it.as_ref().map(|ait| ArchiveItProvenance {
            host: host_of(&ait.host).to_string(),
            collection_title: non_empty(&ait.collection_title),
            crawl_id: (ait.crawl_id != 0).then_some(ait.crawl_id),
            warc_count: (ait.warc_count != 0).then_some(ait.warc_count),
        }),
    }
}

fn source_record(source: &Source) -> SourceRecord {
    match source {
        // A path outside the home is absolute, and would tell a stranger how
        // the server's disk is laid out.
        Source::File(p) => SourceRecord {
            kind: SourceKind::File,
            file: Some(
                p.file_name()
                    .unwrap_or(p.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
            ),
            url: None,
            host: None,
        },
        // A curator may add a WACZ by a presigned URL, or one with a password
        // in it; the page shows neither. wabac.js still reads the full URL,
        // through `/files/{id}`, to replay it.
        Source::Url(u) => SourceRecord {
            kind: SourceKind::Url,
            file: None,
            url: Some(crate::http_range::without_secrets(u)),
            host: None,
        },
        Source::Browsertrix { host, resource, .. } => SourceRecord {
            kind: SourceKind::Browsertrix,
            file: Some(resource.clone()),
            url: None,
            host: Some(host_of(host).to_string()),
        },
        Source::BrowsertrixPublic { host, resource, .. } => SourceRecord {
            kind: SourceKind::BrowsertrixPublic,
            file: Some(resource.clone()),
            url: None,
            host: Some(host_of(host).to_string()),
        },
    }
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}
