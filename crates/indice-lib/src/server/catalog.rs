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

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use time::OffsetDateTime;

use crate::collections::{host_of, Collection, Manifest, Source, Wacz};
use crate::identity::SubjectId;
use crate::search::CaptureHit;

use super::*;

/// One crawl, as its page shows it.
#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct CollectionRef {
    pub id: String,
    pub name: String,
    pub url: String,
    pub api_url: String,
}

#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct BrowsertrixProvenance {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_rating: Option<u8>,
}

/// A crawl built from an Archive-It crawl. The page hides a zero or empty
/// value, so the record leaves it out.
#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(super) enum SourceKind {
    File,
    Url,
    Browsertrix,
    BrowsertrixPublic,
}

/// One collection, as its page shows it.
#[derive(Serialize, schemars::JsonSchema)]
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
    /// The sites (registrable domains) the collection's pages are on, busiest
    /// first, as the search page's Site facet counts them for it.
    pub sites: Vec<crate::search::FacetBucket>,
    /// Whether the collection is on more sites than `sites` lists.
    pub sites_capped: bool,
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
#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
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
#[derive(Serialize, schemars::JsonSchema)]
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

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct Endpoints {
    pub collections: String,
    pub search: String,
    pub resolve: String,
    pub mcp: String,
}

pub(super) fn instance(state: &AppState, manifest: &Manifest) -> InstanceRecord {
    let origin = &state.origin;
    InstanceRecord {
        name: state.site.name.clone(),
        indice_version: env!("CARGO_PKG_VERSION"),
        api_version: 1,
        collection_count: manifest.collections.len(),
        crawl_count: manifest.waczs.len(),
        capabilities: vec!["search", "resolve", "memento", "mcp"],
        base_url: origin.clone(),
        endpoints: Endpoints {
            collections: format!("{origin}/api/collections"),
            search: format!("{origin}/api/search"),
            resolve: format!("{origin}/api/resolve"),
            mcp: format!("{origin}{}", super::mcp::PATH),
        },
    }
}

/// A collection in the list, as its homepage card shows it.
#[derive(Serialize, schemars::JsonSchema)]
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

/// Every collection, as `GET /api/collections` sends them.
// A struct rather than `json!`, which would sort each summary's fields
// alphabetically on its way through a `Value`.
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct CollectionList {
    pub collections: Vec<CollectionSummary>,
}

/// What `GET /api/collections` and MCP's `list_collections` answer.
pub(super) fn collection_list(state: &AppState, manifest: &Manifest) -> CollectionList {
    CollectionList {
        collections: collections(state, manifest),
    }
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
/// collection. An error is the index failing to give its sites.
pub(super) async fn collection(
    state: &AppState,
    manifest: &Manifest,
    id: &str,
) -> anyhow::Result<Option<CollectionRecord>> {
    if manifest.collection_by_id(id).is_none() {
        return Ok(None);
    }
    let overview = collection_overview(state, id).await?;
    Ok(collection_record(state, manifest, id, &overview))
}

/// What the index holds of collection `id`: the facet counts its record's
/// sites come from, and the browse aids its page shows.
pub(super) async fn collection_overview(
    state: &AppState,
    id: &str,
) -> anyhow::Result<crate::search::ScopedOverview> {
    let id = id.to_string();
    state
        .read_index(move |s| s.facet_overview_scoped(crate::search::FacetScope::Collection(&id)))
        .await
}

/// [`collection`], given the collection's `overview` from the index, which
/// its page reads once for the record and its browse aids both.
pub(super) fn collection_record(
    state: &AppState,
    manifest: &Manifest,
    id: &str,
    overview: &crate::search::ScopedOverview,
) -> Option<CollectionRecord> {
    let c = manifest.collection_by_id(id)?;
    let site_facet = overview.facets.iter().find(|g| g.field == "site");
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
        sites: site_facet.map(|g| g.buckets.clone()).unwrap_or_default(),
        sites_capped: site_facet.is_some_and(|g| g.capped),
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

/// The captures of one URL, as `GET /api/resolve` sends them.
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct CaptureList {
    pub url: String,
    /// Every capture the instance holds, however many `captures` lists.
    pub total: usize,
    pub captures: Vec<CaptureRecord>,
}

/// One capture of a URL: when, in which crawl, and where it replays.
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct CaptureRecord {
    pub url: String,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub crawl: CrawlRef,
    pub collection: CollectionRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_url: Option<String>,
}

/// The crawl a capture belongs to.
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct CrawlRef {
    pub id: String,
    pub name: String,
    pub url: String,
    pub api_url: String,
}

/// What the `/api/` routes and the MCP tools say for a crawl or collection
/// that isn't there.
pub(super) const CRAWL_NOT_FOUND: &str = "crawl not found";
pub(super) const COLLECTION_NOT_FOUND: &str = "collection not found";

/// Why a search or a resolve gave no record. Each surface that asks (the
/// `/api/` routes, the MCP tools) answers it in its own shape, from the same
/// message. A crawl or collection that isn't there is `None` from [`crawl`] or
/// [`collection`], answered with [`CRAWL_NOT_FOUND`] or
/// [`COLLECTION_NOT_FOUND`].
pub(super) enum Refusal {
    /// The request itself is wrong, in words a client can act on.
    Bad(String),
    /// Something broke on the server. The cause can name its directories, so
    /// it goes to the log, never to the client.
    Failed(anyhow::Error),
}

/// One page of search results, as `GET /api/search` sends them.
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct SearchResults {
    /// Every distinct result, however many `results` lists.
    pub total: usize,
    /// Whether more captures matched than were scanned, so `total` is a floor.
    pub capped: bool,
    pub results: Vec<SearchHit>,
    pub facets: Vec<crate::search::FacetGroup>,
}

/// One search result.
// A copy of `search::SearchResult`'s public fields rather than that struct
// itself: a field the search module adds for the HTML page (as
// `annotation_id`, `description` and `body_excerpt` are) stays out of the API
// until it is added here.
#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct SearchHit {
    pub doc_type: String,
    pub url: String,
    pub domain: String,
    pub timestamp: String,
    pub title: String,
    pub author: String,
    pub crawl_id: String,
    pub crawl_name: String,
    pub collection: String,
    pub snippet: String,
    pub capture_count: usize,
    pub status: Option<u16>,
    /// The absolute address that opens the result in replay, as the search
    /// page links it (`search_result_href`). `null` like the record's other
    /// absent fields.
    pub replay_url: Option<String>,
}

/// The first `limit` results for `query` (20 when unset, at most 200), for
/// `GET /api/search` and MCP's `search`. A query over the length limit is
/// refused before it reaches the index.
pub(super) async fn search(
    state: &AppState,
    query: String,
    limit: Option<usize>,
) -> Result<SearchResults, Refusal> {
    if let Some(message) = query_too_long_message(&L10n::default(), &query) {
        return Err(Refusal::Bad(message));
    }
    let limit = limit.unwrap_or(20).min(200);
    let response = state
        .read_index(move |s| s.search_faceted(&query, limit, 0))
        .await
        .map_err(|e| {
            // As `error_response` decides for the HTML search: a query the
            // index cannot run is the reader's to change.
            if e.is::<crate::search::UnsearchableQuery>() {
                Refusal::Bad(L10n::default().tr("error-query-unsearchable"))
            } else {
                Refusal::Failed(e)
            }
        })?;
    Ok(SearchResults {
        total: response.total_hits,
        capped: response.capped,
        results: response
            .results
            .into_iter()
            .map(|r| SearchHit {
                replay_url: search_result_href(&r).map(|href| format!("{}{href}", state.origin)),
                doc_type: r.doc_type,
                url: r.url,
                domain: r.domain,
                timestamp: r.timestamp,
                title: r.title,
                author: r.author,
                crawl_id: r.crawl_id,
                crawl_name: r.crawl_name,
                collection: r.collection,
                snippet: r.snippet,
                capture_count: r.capture_count,
                status: r.status,
            })
            .collect(),
        facets: response.facets,
    })
}

/// The captures of exactly `url`, nearest `datetime` when given, else oldest
/// first, at most `limit` of them (100 when unset, at most 1000), for
/// `GET /api/resolve` and MCP's `resolve_url`.
pub(super) async fn resolve_captures(
    state: &AppState,
    url: String,
    datetime: Option<&str>,
    limit: Option<usize>,
) -> Result<CaptureList, Refusal> {
    if url.is_empty() {
        return Err(Refusal::Bad("url is required".into()));
    }
    let near = match datetime.map(parse_datetime) {
        None => None,
        Some(Some(at)) => Some(at),
        Some(None) => return Err(Refusal::Bad("datetime is not a date".into())),
    };
    let limit = limit.unwrap_or(100).min(1000);
    let wanted = url.clone();
    let hits = state
        .read_index(move |s| s.captures(&wanted))
        .await
        .map_err(Refusal::Failed)?;
    let manifest = Manifest::open(&state.index_dir).map_err(Refusal::Failed)?;
    Ok(resolve(state, &manifest, &url, hits, near, limit))
}

/// The captures of `url` among `hits` (from `SearchIndex::captures`): oldest
/// first, or nearest `near`, at most `limit` of them. The resolver Memento's
/// TimeMap and TimeGate, and MCP's `resolve_url`, are built on. The index
/// keeps one page document per URL per WACZ, so this is one capture per crawl
/// file, at the latest page capture of it. A hit whose crawl or collection the
/// manifest no longer holds (the index and the manifest out of step) is left
/// out, and not counted.
pub(super) fn resolve(
    state: &AppState,
    manifest: &Manifest,
    url: &str,
    hits: Vec<CaptureHit>,
    near: Option<OffsetDateTime>,
    limit: usize,
) -> CaptureList {
    let origin = &state.origin;
    let waczs: HashMap<&str, &Wacz> = manifest.waczs.iter().map(|w| (w.id.as_str(), w)).collect();
    // A hit whose crawl or collection the manifest no longer holds is dropped
    // before counting, so `total` is what a client can follow.
    let mut owned: Vec<_> = hits
        .into_iter()
        .filter_map(|h| {
            let w = *waczs.get(h.crawl_id.as_str())?;
            let col = manifest.collection_by_id(&w.collection)?;
            Some((h, w, col))
        })
        .collect();
    let total = owned.len();
    order(&mut owned, near, |(h, _, _)| h);
    let captures = owned
        .into_iter()
        .take(limit)
        .map(|(h, w, col)| CaptureRecord {
            timestamp: ts_to_iso(&h.timestamp),
            status: h.status,
            title: non_empty(&h.title),
            crawl: CrawlRef {
                id: w.id.clone(),
                name: w.name.clone(),
                url: format!("{origin}/crawl/{}", url_encode(&w.id)),
                api_url: format!("{origin}/api/crawls/{}", url_encode(&w.id)),
            },
            collection: collection_ref(state, col.id.as_ref(), &col.name),
            replay_url: replay_href(ReplayScope::Crawl(&w.id), &h.timestamp, &h.url)
                .map(|href| format!("{origin}{href}")),
            url: h.url,
        })
        .collect();
    CaptureList {
        url: url.to_string(),
        total,
        captures,
    }
}

/// Oldest first by `hit(item)`'s 14-digit timestamp, or with `near`, nearest
/// it first, the earlier of two as near as each other first, and a timestamp
/// that isn't a date last. Captures made at the same second go by crawl id, so
/// the order is the same on every request: the index hands its matches back in
/// no fixed order.
pub(super) fn order<T>(
    items: &mut [T],
    near: Option<OffsetDateTime>,
    hit: impl Fn(&T) -> &CaptureHit,
) {
    match near {
        None => items.sort_by(|a, b| {
            let (a, b) = (hit(a), hit(b));
            (&a.timestamp, &a.crawl_id).cmp(&(&b.timestamp, &b.crawl_id))
        }),
        Some(near) => items.sort_by_cached_key(|item| {
            let h = hit(item);
            let away = digits_datetime(&h.timestamp).map(|at| (at - near).abs());
            (
                away.unwrap_or(time::Duration::MAX),
                h.timestamp.clone(),
                h.crawl_id.clone(),
            )
        }),
    }
}

/// A `datetime=` for the resolver: RFC 3339, an ISO date (`2025-04-01`), or
/// Wayback-style digits, 4 to 14 of them in whole fields (`2025`, `202504`,
/// …), the rest filled from the start of that period. `None` for anything
/// else, or for a date or time that doesn't exist.
pub(super) fn parse_datetime(s: &str) -> Option<OffsetDateTime> {
    if let Some(at) = crate::timestamp::parse(s) {
        return Some(at);
    }
    let b = s.as_bytes();
    let digits = if b.len() == 10 && b[4] == b'-' && b[7] == b'-' {
        s.replace('-', "")
    } else {
        s.to_string()
    };
    if !matches!(digits.len(), 4 | 6 | 8 | 10 | 12 | 14) {
        return None;
    }
    digits_datetime(&format!("{digits}{}", &"00000101000000"[digits.len()..]))
}

/// A 14-digit timestamp as a time, or `None` if it isn't one.
pub(super) fn digits_datetime(ts: &str) -> Option<OffsetDateTime> {
    if ts.len() != 14 || !ts.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |r: std::ops::Range<usize>| ts[r].parse::<u8>().ok();
    let year = ts[0..4].parse::<i32>().ok()?;
    let month = time::Month::try_from(n(4..6)?).ok()?;
    let date = time::Date::from_calendar_date(year, month, n(6..8)?).ok()?;
    let at = time::Time::from_hms(n(8..10)?, n(10..12)?, n(12..14)?).ok()?;
    Some(date.with_time(at).assume_utc())
}
