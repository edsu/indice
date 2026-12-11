//! The JSON APIs: full-text search, the read-only records of the instance,
//! its collections and its crawls (built in `catalog`), and the
//! page-annotations read/write endpoints.

use std::sync::Arc;

use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::annotations::{self, EditOutcome, UpdateResult};
use crate::collections::{CollectionId, Manifest};
use crate::events::Action;
use crate::identity::Principal;

use super::*;

#[derive(Deserialize)]
pub(super) struct SearchParams {
    q: String,
    limit: Option<usize>,
}

pub(super) async fn search_api(
    State(state): State<Arc<AppState>>,
    Query(params): Query<SearchParams>,
) -> impl IntoResponse {
    if let Some(refusal) = query_too_long(&L10n::default(), &params.q) {
        return refusal;
    }
    let limit = params.limit.unwrap_or(20).min(200);
    let q = params.q;
    match state
        .read_index(move |s| s.search_faceted(&q, limit, 0))
        .await
    {
        Ok(response) => {
            let body = serde_json::json!({
                "total": response.total_hits,
                "capped": response.capped,
                "results": response.results.iter().map(|r| serde_json::json!({
                    "doc_type": r.doc_type,
                    "url": r.url,
                    "domain": r.domain,
                    "timestamp": r.timestamp,
                    "title": r.title,
                    "author": r.author,
                    "crawl_id": r.crawl_id,
                    "crawl_name": r.crawl_name,
                    "collection": r.collection,
                    "snippet": r.snippet,
                    "capture_count": r.capture_count,
                    "status": r.status,
                })).collect::<Vec<_>>(),
                "facets": response.facets.iter().map(|g| serde_json::json!({
                    "field": g.field,
                    "label": g.label,
                    "buckets": g.buckets.iter().map(|b| serde_json::json!({
                        "value": b.value,
                        "count": b.count,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            });
            (StatusCode::OK, axum::Json(body)).into_response()
        }
        Err(e) => error_response(&L10n::default(), e),
    }
}

/// `GET /api/crawls/{id}`: the crawl's public record, as its page shows it.
pub(super) async fn crawl_api(
    State(state): State<Arc<AppState>>,
    id: Result<axum::extract::Path<String>, PathRejection>,
) -> Response {
    let resp = match (id, Manifest::open(&state.index_dir)) {
        (Err(e), _) => api_error(e.status(), &e.body_text()),
        (_, Err(e)) => api_failure(e),
        (Ok(axum::extract::Path(id)), Ok(manifest)) => {
            match super::catalog::crawl(&state, &manifest, &id) {
                Some(record) => Json(record).into_response(),
                None => api_not_found("crawl not found"),
            }
        }
    };
    with_public_cors(&state, resp)
}

/// `GET /api/`: the instance, and the URLs of the other routes.
pub(super) async fn instance_api(State(state): State<Arc<AppState>>) -> Response {
    let resp = match Manifest::open(&state.index_dir) {
        Err(e) => api_failure(e),
        Ok(manifest) => {
            let mut resp = Json(super::catalog::instance(&state, &manifest)).into_response();
            if let Some((k, v)) = super::web_archive::service_desc(&state) {
                resp.headers_mut().insert(k, v);
            }
            resp
        }
    };
    with_public_cors(&state, resp)
}

/// `GET /api/collections`: every collection, as the homepage's cards show
/// them. The guarded `POST` to the same path creates one.
pub(super) async fn collections_api(State(state): State<Arc<AppState>>) -> Response {
    let resp = match Manifest::open(&state.index_dir) {
        Err(e) => api_failure(e),
        // A struct rather than `json!`, which would sort each summary's
        // fields alphabetically on its way through a `Value`.
        Ok(manifest) => {
            #[derive(Serialize)]
            struct List {
                collections: Vec<super::catalog::CollectionSummary>,
            }
            Json(List {
                collections: super::catalog::collections(&state, &manifest),
            })
            .into_response()
        }
    };
    with_public_cors(&state, resp)
}

/// `GET /api/collections/{id}`: the collection's public record, with its
/// crawls, as its page shows it.
pub(super) async fn collection_api(
    State(state): State<Arc<AppState>>,
    id: Result<axum::extract::Path<String>, PathRejection>,
) -> Response {
    let resp = match (id, Manifest::open(&state.index_dir)) {
        (Err(e), _) => api_error(e.status(), &e.body_text()),
        (_, Err(e)) => api_failure(e),
        (Ok(axum::extract::Path(id)), Ok(manifest)) => {
            match super::catalog::collection(&state, &manifest, &id) {
                Some(record) => Json(record).into_response(),
                None => api_not_found("collection not found"),
            }
        }
    };
    with_public_cors(&state, resp)
}

#[derive(Deserialize)]
pub(super) struct ResolveParams {
    #[serde(default)]
    url: String,
    datetime: Option<String>,
    limit: Option<usize>,
}

/// `GET /api/resolve?url=`: every capture of one exact URL, across the
/// instance's crawls.
pub(super) async fn resolve_api(
    State(state): State<Arc<AppState>>,
    params: Result<Query<ResolveParams>, QueryRejection>,
) -> Response {
    let resp = resolve_answer(&state, params).await;
    with_public_cors(&state, resp)
}

async fn resolve_answer(
    state: &AppState,
    params: Result<Query<ResolveParams>, QueryRejection>,
) -> Response {
    let Query(p) = match params {
        Ok(p) => p,
        Err(e) => return api_error(e.status(), &e.body_text()),
    };
    if p.url.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "url is required");
    }
    let near = match p.datetime.as_deref().map(super::catalog::parse_datetime) {
        None => None,
        Some(Some(at)) => Some(at),
        Some(None) => return api_error(StatusCode::BAD_REQUEST, "datetime is not a date"),
    };
    let limit = p.limit.unwrap_or(100).min(1000);
    let url = p.url.clone();
    let hits = match state.read_index(move |s| s.captures(&url)).await {
        Ok(hits) => hits,
        Err(e) => return api_failure(e),
    };
    match Manifest::open(&state.index_dir) {
        Err(e) => api_failure(e),
        Ok(manifest) => Json(super::catalog::resolve(
            state, &manifest, &p.url, hits, near, limit,
        ))
        .into_response(),
    }
}

/// An `/api/` path that no route matches: answered in the API's shape rather
/// than as an empty `404`, so a client on another site can read why.
pub(super) async fn api_no_route(State(state): State<Arc<AppState>>) -> Response {
    with_public_cors(&state, api_not_found("no such route"))
}

/// A `404` for the read-only API. English and untranslated, like the rest of
/// the API, so a client can match on it.
pub(super) fn api_not_found(message: &str) -> Response {
    api_error(StatusCode::NOT_FOUND, message)
}

/// An error from the read-only API, as `{"error": message}`.
pub(super) fn api_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

/// A `500` for the read-only API. As [`error_response`], the cause goes to the
/// log under the request's id and the answer quotes only the id, since the
/// cause can name the server's directories.
pub(super) fn api_failure(e: anyhow::Error) -> Response {
    tracing::error!("{e:#}");
    let mut body = serde_json::json!({ "error": "internal error" });
    if let Some(id) = request_id() {
        body["reference"] = id.into();
    }
    (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response()
}

/// Let any site read `resp` on a server (`AppState::public_cors`). The records
/// hold only what the public pages show.
pub(super) fn with_public_cors(state: &AppState, mut resp: Response) -> Response {
    if let Some(origin) = state.public_cors() {
        resp.headers_mut().insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
            axum::http::HeaderValue::from_static(origin),
        );
    }
    resp
}

/// A `TextQuoteSelector` on the wire (used in both requests and responses).
#[derive(Serialize, Deserialize)]
struct SelectorDto {
    exact: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suffix: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct AnnotationListQuery {
    collection: CollectionId,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    ts: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct AnnotationCreateReq {
    collection: CollectionId,
    url: String,
    timestamp: String,
    note: String,
    #[serde(default)]
    selector: Option<SelectorDto>,
}

#[derive(Deserialize)]
pub(super) struct AnnotationUpdateReq {
    collection: CollectionId,
    note: String,
}

#[derive(Deserialize)]
pub(super) struct AnnotationDeleteReq {
    collection: CollectionId,
}

#[derive(Serialize)]
struct AnnotationView {
    id: String,
    created: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    url: String,
    timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    selector: Option<SelectorDto>,
    note_md: String,
    note_html: String,
    /// The note's own page (see `collection_annotation`); absent for a note
    /// whose id indice did not mint, which has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    href: Option<String>,
    /// Whether the current request's author may edit/delete this note.
    editable: bool,
}

#[derive(Serialize)]
struct AnnotationListResp {
    /// Whether the current request may create annotations (signed in / local admin).
    can_annotate: bool,
    annotations: Vec<AnnotationView>,
}

/// Who is reading, for the *public* annotation list: used only to decide which
/// notes to mark editable and whether to offer the composer. `None` when the
/// request may not annotate.
///
/// Deliberately accepts cookie evidence — this is rendering, and the actual
/// writes go through the [`Curator`] extractor, which does not.
fn annotation_viewer(state: &AppState, headers: &HeaderMap) -> Option<Principal> {
    resolve_caller(state, headers)
        .map(|(p, _)| p)
        .filter(|p| p.role().can_annotate())
}

fn annotation_view(
    a: &annotations::Annotation,
    collection: &str,
    viewer: Option<&Principal>,
) -> AnnotationView {
    let selector = a.target.selector.as_ref().map(|s| match s {
        annotations::Selector::TextQuoteSelector {
            exact,
            prefix,
            suffix,
        } => SelectorDto {
            exact: exact.clone(),
            prefix: prefix.clone(),
            suffix: suffix.clone(),
        },
    });
    // `may_edit` canonicalizes the stored key (so a note written before
    // identities were normalized is still recognized as its author's) and lets
    // an admin moderate anyone's note.
    let editable = viewer.is_some_and(|p| p.may_edit(a.creator.id.as_deref()));
    AnnotationView {
        id: a.id.clone(),
        created: a.created.clone(),
        modified: a.modified.clone(),
        // Never the raw stored name: it may be a login address (see
        // `Creator::public_name`), and this endpoint is public.
        author: a.creator.public_name().map(str::to_string),
        url: a.target.source.clone(),
        timestamp: a.target.timestamp.clone(),
        selector,
        note_md: a.body.value.clone(),
        note_html: crate::markdown::render(&a.body.value).0,
        href: super::collection::annotation_path(collection, &a.id),
        editable,
    }
}

/// GET /api/annotations — public. A capture's notes (with `url` + `ts`), or all
/// notes in the collection when they're omitted.
pub(super) async fn list_annotations(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<AnnotationListQuery>,
) -> Response {
    let viewer = annotation_viewer(&state, &headers);
    // url and ts pin a capture; require both, or neither (whole collection).
    match (q.url.is_some(), q.ts.is_some()) {
        (true, true) | (false, false) => {}
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                "url and ts must be provided together",
            )
                .into_response();
        }
    }
    let st = state.clone();
    let AnnotationListQuery {
        collection,
        url,
        ts,
    } = q;
    let scope = collection.to_string();
    let loaded = tokio::task::spawn_blocking(move || match (url.as_deref(), ts.as_deref()) {
        (Some(u), Some(t)) => annotations::list_by_page(&st.home, &collection, u, t),
        _ => annotations::load(&st.home, &collection),
    })
    .await;
    match loaded {
        Ok(Ok(list)) => {
            let views = list
                .iter()
                .map(|a| annotation_view(a, &scope, viewer.as_ref()))
                .collect();
            Json(AnnotationListResp {
                can_annotate: viewer.is_some(),
                annotations: views,
            })
            .into_response()
        }
        Ok(Err(e)) => error_response(&L10n::default(), e),
        Err(e) => error_response(
            &L10n::default(),
            anyhow::anyhow!("annotation task panicked: {e}"),
        ),
    }
}

/// POST /api/annotations — create (management-gated).
pub(super) async fn create_annotation(
    State(state): State<Arc<AppState>>,
    curator: Curator,
    Json(req): Json<AnnotationCreateReq>,
) -> Response {
    if req.note.trim().is_empty() {
        return bad_request(curator.l10n(), "error-note-empty");
    }
    if req.url.trim().is_empty() || req.timestamp.trim().is_empty() {
        return bad_request(curator.l10n(), "error-note-target-required");
    }
    // A note must attach to a collection the manifest knows about; otherwise a
    // well-formed but unknown slug would create an orphan collections/<slug>/ dir
    // and an orphan search doc for a collection that isn't listed anywhere.
    match Manifest::open(&state.index_dir) {
        Ok(m) if m.collection_by_id(&req.collection).is_some() => {}
        Ok(_) => return not_found(curator.l10n(), "error-collection-not-found"),
        Err(e) => return curator.error_response(e),
    }
    // No invented identity: if we can't say who is writing, we don't write.
    // (Unreachable while the route is gated, but it means this handler no longer
    // depends on the middleware for that guarantee.)
    let author = curator.principal().clone();
    // The id is compared and never shown; the name is shown and never compared.
    let creator = annotations::Creator::person(author.id().as_str(), author.display_name());
    let ann = match req.selector {
        Some(s) => annotations::Annotation::region(
            req.url,
            req.timestamp,
            annotations::Selector::TextQuoteSelector {
                exact: s.exact,
                prefix: s.prefix,
                suffix: s.suffix,
            },
            req.note,
            creator,
        ),
        None => annotations::Annotation::page(req.url, req.timestamp, req.note, creator),
    };
    let audit_target = ann.id.clone();
    let audit_actor = author.clone();
    let view = annotation_view(&ann, &req.collection, Some(&author));
    let st = state.clone();
    let collection = req.collection;
    let saved = tokio::task::spawn_blocking(move || {
        // Index lock before the in-process one: `index_annotation_upsert`
        // takes it too, and waiting on a cross-process lock from inside
        // `write_lock` would hang every other workroom write behind this
        // request (see `index::lock`'s ordering rule).
        let _index = match acquire_index_for_request(&st.home, "an annotation write")? {
            Ok(l) => l,
            Err(holder) => return Ok(Write::Busy(holder)),
        };
        let _guard = st.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        annotations::create(&st.home, &collection, &ann)?;
        // Audited after the write, not before the lock: a 503'd request must
        // not leave a record of a change the client was told was not saved.
        // A create has no permission branch to sit behind — any curator may
        // write a note — so this is the first point where it has happened.
        audit_detail(
            &st,
            &audit_actor,
            Action::AnnotationCreate,
            &audit_target,
            Some(serde_json::json!({ "collection": collection })),
        );
        // Keep full-text search in step with the new note, then publish it.
        crate::index::index_annotation_upsert(&st.home, &collection, &ann)?;
        st.reload_searcher()?;
        Ok::<_, anyhow::Error>(Write::Done(()))
    })
    .await;
    match saved {
        Ok(Ok(Write::Done(()))) => (StatusCode::CREATED, Json(view)).into_response(),
        Ok(Ok(Write::Busy(holder))) => busy_response(curator.l10n(), &holder),
        Ok(Err(e)) => curator.error_response(e),
        Err(e) => curator.error_response(anyhow::anyhow!("annotation task panicked: {e}")),
    }
}

/// POST /api/annotations/{id} — update the note text (author only).
pub(super) async fn update_annotation(
    State(state): State<Arc<AppState>>,
    curator: Curator,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(req): Json<AnnotationUpdateReq>,
) -> Response {
    if req.note.trim().is_empty() {
        return bad_request(curator.l10n(), "error-note-empty");
    }
    let author = curator.principal().clone();
    let audit_actor = author.clone();
    let audit_target = id.clone();
    let st = state.clone();
    let AnnotationUpdateReq { collection, note } = req;
    let scope = collection.to_string();
    let author_key = author.clone();
    let done = tokio::task::spawn_blocking(move || {
        // Index lock before the in-process one: `index_annotation_upsert`
        // takes it too, and waiting on a cross-process lock from inside
        // `write_lock` would hang every other workroom write behind this
        // request (see `index::lock`'s ordering rule).
        let _index = match acquire_index_for_request(&st.home, "an annotation write")? {
            Ok(l) => l,
            Err(holder) => return Ok(Write::Busy(holder)),
        };
        let _guard = st.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        // `may_edit`, not `owns`: an admin moderates anyone's notes.
        let res = annotations::update(&st.home, &collection, &id, &note, |k| {
            author_key.may_edit(k)
        })?;
        // Re-index the edited note (upsert by id) and publish, when it changed.
        if let UpdateResult::Updated(a) = &res {
            // Audited here: not before the lock (a 503'd request would log a
            // change that never happened) and not before this check (a 403 or
            // a 404 would log one too). Only the branch that actually wrote.
            audit_detail(
                &st,
                &audit_actor,
                Action::AnnotationUpdate,
                &audit_target,
                Some(serde_json::json!({ "collection": collection })),
            );
            crate::index::index_annotation_upsert(&st.home, &collection, a)?;
            st.reload_searcher()?;
        }
        Ok::<_, anyhow::Error>(Write::Done(res))
    })
    .await;
    match done {
        Ok(Ok(Write::Done(UpdateResult::Updated(a)))) => {
            Json(annotation_view(&a, &scope, Some(&author))).into_response()
        }
        Ok(Ok(Write::Done(UpdateResult::NotFound))) => {
            not_found(curator.l10n(), "error-annotation-none")
        }
        Ok(Ok(Write::Done(UpdateResult::Forbidden))) => (
            StatusCode::FORBIDDEN,
            curator.l10n().tr("error-annotation-not-yours"),
        )
            .into_response(),
        Ok(Ok(Write::Busy(holder))) => busy_response(curator.l10n(), &holder),
        Ok(Err(e)) => curator.error_response(e),
        Err(e) => curator.error_response(anyhow::anyhow!("annotation task panicked: {e}")),
    }
}

/// POST /api/annotations/{id}/delete — delete (author only).
pub(super) async fn delete_annotation(
    State(state): State<Arc<AppState>>,
    curator: Curator,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(req): Json<AnnotationDeleteReq>,
) -> Response {
    let author = curator.principal().clone();
    let audit_target = id.clone();
    let st = state.clone();
    let AnnotationDeleteReq { collection } = req;
    let done = tokio::task::spawn_blocking(move || {
        // Index lock before the in-process one: `index_annotation_upsert`
        // takes it too, and waiting on a cross-process lock from inside
        // `write_lock` would hang every other workroom write behind this
        // request (see `index::lock`'s ordering rule).
        let _index = match acquire_index_for_request(&st.home, "an annotation write")? {
            Ok(l) => l,
            Err(holder) => return Ok(Write::Busy(holder)),
        };
        let _guard = st.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = annotations::delete(&st.home, &collection, &id, |k| author.may_edit(k))?;
        // Drop the note from search and publish, when it was actually removed.
        if let EditOutcome::Done = outcome {
            // Audited only on the branch that wrote — see `update_annotation`.
            audit_detail(
                &st,
                &author,
                Action::AnnotationDelete,
                &audit_target,
                Some(serde_json::json!({ "collection": collection })),
            );
            crate::index::delete_annotation_from_index(&st.home, &id)?;
            st.reload_searcher()?;
        }
        Ok::<_, anyhow::Error>(Write::Done(outcome))
    })
    .await;
    match done {
        Ok(Ok(Write::Done(EditOutcome::Done))) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(Write::Busy(holder))) => busy_response(curator.l10n(), &holder),
        Ok(Ok(Write::Done(EditOutcome::NotFound))) => {
            not_found(curator.l10n(), "error-annotation-none")
        }
        Ok(Ok(Write::Done(EditOutcome::Forbidden))) => (
            StatusCode::FORBIDDEN,
            curator.l10n().tr("error-annotation-not-yours"),
        )
            .into_response(),
        Ok(Err(e)) => curator.error_response(e),
        Err(e) => curator.error_response(anyhow::anyhow!("annotation task panicked: {e}")),
    }
}
