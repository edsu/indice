//! Memento (RFC 7089): a URL's TimeMaps under `/api/timemap/` and its
//! TimeGate under `/api/timegate/`, which takes its time from
//! `Accept-Datetime` or from the path (`/api/timegate/{datetime}/{url}`),
//! built on the resolver `/api/resolve` uses, so the two can't disagree
//! about what the instance holds.
//!
//! The URL is the request path's tail, taken as sent, so it matches exactly
//! as `/api/resolve?url=` does: Memento clients build these addresses by
//! appending the URL to a prefix, and the index stores URLs unnormalized.

use std::borrow::Cow;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use time::OffsetDateTime;

use crate::collections::Manifest;

use super::api::{api_error, api_failure, with_public_cors};
use super::catalog;
use super::util::{repair_scheme_slash, ts_to_14digit, url_in_path};
use super::AppState;

const TIMEMAP_LINK: &str = "/api/timemap/link/";
const TIMEMAP_JSON: &str = "/api/timemap/json/";
const TIMEGATE: &str = "/api/timegate/";

/// The routes' prefixes, each followed by a URL, which the log leaves out.
pub(super) const ROUTES: [&str; 3] = [TIMEMAP_LINK, TIMEMAP_JSON, TIMEGATE];

/// Where Memento lives: any path under these may hold a URL someone looked
/// up, whether or not it names a route, so the log leaves out the rest.
pub(super) const PREFIXES: [&str; 2] = ["/api/timemap/", TIMEGATE];

/// The URL after `prefix` in a request's path, plus its query: the `{url}`
/// of a Memento route, or `None` when there is none.
///
/// Read from the raw path, not axum's `Path`, which would decode the URL's
/// own escapes and so match a different URL than the one stored. The one
/// repair is the `//` after the scheme, which something on the way may fold
/// to one slash (`repair_scheme_slash`, as replay paths are repaired).
pub(super) fn memento_url(path: &str, query: Option<&str>, prefix: &str) -> Option<String> {
    url_with_query(path.strip_prefix(prefix)?, query)
}

/// `tail` and `query` as a Memento route's `{url}`, as [`memento_url`] reads
/// it.
fn url_with_query(tail: &str, query: Option<&str>) -> Option<String> {
    let mut url = tail.to_string();
    if url.is_empty() {
        return None;
    }
    repair_scheme_slash(&mut url);
    if let Some(q) = query {
        url.push('?');
        url.push_str(q);
    }
    Some(url)
}

/// `url` with what a URI can't hold percent-encoded: controls, space,
/// non-ASCII and the characters RFC 3986 leaves out. A stored URL is what its
/// source gave, so it may hold them, and written raw into a `Link` header or
/// a link-format TimeMap it would break the syntax. A `%` that starts an
/// escape is left alone, since a stored URL's escapes are its own; one that
/// doesn't is encoded too.
pub(super) fn uri_escape(url: &str) -> Cow<'_, str> {
    let b = url.as_bytes();
    let unsafe_at = |i: usize| match b[i] {
        b'%' => !(i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit()),
        c => {
            c <= b' '
                || c >= 0x7f
                || matches!(
                    c,
                    b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}'
                )
        }
    };
    if !(0..b.len()).any(unsafe_at) {
        return Cow::Borrowed(url);
    }
    let mut out = String::with_capacity(url.len() + 8);
    for (i, &c) in b.iter().enumerate() {
        if unsafe_at(i) {
            out.push_str(&format!("%{c:02X}"));
        } else {
            out.push(c as char);
        }
    }
    Cow::Owned(out)
}

/// The HTTP date format, IMF-fixdate (RFC 9110 §5.6.7):
/// `Wed, 01 Jan 2020 00:00:00 GMT`.
const IMF_FIXDATE: &[time::format_description::FormatItem<'static>] = time::macros::format_description!(
    "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT"
);

/// A stored 14-digit capture time as an HTTP date, or `None` if it isn't one.
pub(super) fn http_date(ts14: &str) -> Option<String> {
    catalog::digits_datetime(ts14)?.format(IMF_FIXDATE).ok()
}

/// An `Accept-Datetime` value: an HTTP date in its IMF-fixdate form only.
/// RFC 9110 has recipients accept two obsolete forms too, but Memento clients
/// send this one, and refusing the rest is plainer than guessing at them.
pub(super) fn parse_http_date(s: &str) -> Option<OffsetDateTime> {
    time::PrimitiveDateTime::parse(s, IMF_FIXDATE)
        .ok()
        .map(time::PrimitiveDateTime::assume_utc)
}

/// A URL's mementos, oldest first unless ordered by nearness to a time.
pub(super) struct Mementos {
    /// The URL as stored, which is the one asked for.
    pub original: String,
    /// `(14-digit time, absolute URI-M)` for each capture replay can open.
    pub list: Vec<(String, String)>,
}

/// The mementos of `url`, or the answer to send when there are none (`404`)
/// or they can't be read (`500`).
pub(super) async fn mementos(
    state: &AppState,
    url: String,
    near: Option<OffsetDateTime>,
) -> Result<Mementos, Response> {
    let lookup = url.clone();
    let hits = state
        .read_index(move |s| s.captures(&lookup))
        .await
        .map_err(api_failure)?;
    let manifest = Manifest::open(&state.index_dir).map_err(api_failure)?;
    let resolved = catalog::resolve(state, &manifest, &url, hits, near, usize::MAX);
    // A memento has a URI-M and a datetime: a capture replay can't open, or
    // one stored with no time, isn't one.
    let list: Vec<_> = resolved
        .captures
        .into_iter()
        .filter_map(|c| {
            let ts = ts_to_14digit(&c.timestamp);
            catalog::digits_datetime(&ts)?;
            Some((ts, c.replay_url?))
        })
        .collect();
    if list.is_empty() {
        return Err(api_error(StatusCode::NOT_FOUND, "no captures of this url"));
    }
    Ok(Mementos {
        original: url,
        list,
    })
}

/// The absolute address of a Memento route for `url`. The URL sits in this
/// address's path, so its `#` is encoded too: left raw, it would end the
/// address there, and a client would ask about a different URL.
fn route(state: &AppState, prefix: &str, url: &str) -> String {
    let url = uri_escape(url).replace('#', "%23");
    format!("{}{prefix}{url}", state.origin)
}

/// `GET /api/timemap/link/{url}`: every memento of `url` as
/// `application/link-format`.
pub(super) async fn timemap_link(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let resp = match memento_url(uri.path(), uri.query(), TIMEMAP_LINK) {
        None => api_error(StatusCode::NOT_FOUND, "url is required"),
        Some(url) => match mementos(&state, url, None).await {
            Err(resp) => resp,
            Ok(m) => (
                [(header::CONTENT_TYPE, "application/link-format")],
                link_format(&state, &m),
            )
                .into_response(),
        },
    };
    with_public_cors(&state, resp)
}

/// The link-format TimeMap: the original, the TimeMap itself with the span
/// it covers, its JSON alternate, the TimeGate, then each memento, oldest
/// first, the first and last marked as such.
fn link_format(state: &AppState, m: &Mementos) -> String {
    let date = |ts: &str| http_date(ts).unwrap_or_default();
    let (first, last) = (&m.list[0].0, &m.list[m.list.len() - 1].0);
    let mut links = vec![
        format!("<{}>; rel=\"original\"", uri_escape(&m.original)),
        format!(
            "<{}>; rel=\"self\"; type=\"application/link-format\"; from=\"{}\"; until=\"{}\"",
            route(state, TIMEMAP_LINK, &m.original),
            date(first),
            date(last),
        ),
        format!(
            "<{}>; rel=\"alternate\"; type=\"application/json\"",
            route(state, TIMEMAP_JSON, &m.original)
        ),
        format!(
            "<{}>; rel=\"timegate\"",
            route(state, TIMEGATE, &m.original)
        ),
    ];
    let n = m.list.len();
    for (i, (ts, uri_m)) in m.list.iter().enumerate() {
        let rel = match (i == 0, i == n - 1) {
            (true, true) => "first last memento",
            (true, false) => "first memento",
            (false, true) => "last memento",
            (false, false) => "memento",
        };
        links.push(format!(
            "<{uri_m}>; rel=\"{rel}\"; datetime=\"{}\"",
            date(ts)
        ));
    }
    links.join(",\n") + "\n"
}

/// The JSON TimeMap, in the shape Memento aggregators (Time Travel,
/// MemGator) use.
#[derive(Serialize)]
struct JsonTimeMap {
    original_uri: String,
    timegate_uri: String,
    timemap_uri: TimeMapUris,
    mementos: JsonMementos,
}

#[derive(Serialize)]
struct TimeMapUris {
    link_format: String,
    json_format: String,
}

#[derive(Serialize)]
struct JsonMementos {
    first: JsonMemento,
    last: JsonMemento,
    list: Vec<JsonMemento>,
}

#[derive(Serialize, Clone)]
struct JsonMemento {
    datetime: String,
    uri: String,
}

/// `GET /api/timemap/json/{url}`: every memento of `url` as JSON.
pub(super) async fn timemap_json(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let resp = match memento_url(uri.path(), uri.query(), TIMEMAP_JSON) {
        None => api_error(StatusCode::NOT_FOUND, "url is required"),
        Some(url) => match mementos(&state, url, None).await {
            Err(resp) => resp,
            Ok(m) => {
                let list: Vec<_> = m
                    .list
                    .iter()
                    .map(|(ts, uri_m)| JsonMemento {
                        datetime: super::util::ts_to_iso(ts),
                        uri: uri_m.clone(),
                    })
                    .collect();
                Json(JsonTimeMap {
                    original_uri: uri_escape(&m.original).into_owned(),
                    timegate_uri: route(&state, TIMEGATE, &m.original),
                    timemap_uri: TimeMapUris {
                        link_format: route(&state, TIMEMAP_LINK, &m.original),
                        json_format: route(&state, TIMEMAP_JSON, &m.original),
                    },
                    mementos: JsonMementos {
                        first: list[0].clone(),
                        last: list[list.len() - 1].clone(),
                        list,
                    },
                })
                .into_response()
            }
        },
    };
    with_public_cors(&state, resp)
}

/// What a TimeGate request asks for: a URL, and the time in its path, if
/// there is one.
#[derive(Debug, PartialEq)]
pub(super) struct TimegateTarget {
    /// Up to 14 leading digits, as sent; not yet checked as a date.
    pub time: Option<String>,
    pub url: String,
}

/// The TimeGate's `{url}`, and the `{datetime}` before it when the path has
/// one; `None` when there's no URL.
///
/// A time is a first segment of 1 to 17 digits followed by a `/`. A URL
/// can't start that way (it has a scheme, or at least a host with a dot),
/// so digits inside or at the end of a URL stay its own. Past 14 digits is
/// finer than a second, as Wayback addresses allow, and is dropped.
pub(super) fn timegate_target(path: &str, query: Option<&str>) -> Option<TimegateTarget> {
    let rest = path.strip_prefix(TIMEGATE)?;
    let (time, tail) = match rest.split_once('/') {
        Some((digits, tail))
            if (1..=17).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (Some(digits[..digits.len().min(14)].to_string()), tail)
        }
        _ => (None, rest),
    };
    Some(TimegateTarget {
        time,
        url: url_with_query(tail, query)?,
    })
}

/// `GET /api/timegate/{url}` and `/api/timegate/{datetime}/{url}`: a `302`
/// to the memento of `url` nearest the time in the path, else nearest
/// `Accept-Datetime`, else the newest (RFC 7089 §4.1).
pub(super) async fn timegate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let resp = timegate_answer(&state, &headers, &uri).await;
    with_public_cors(&state, resp)
}

/// A time in the path is the whole request, so `Accept-Datetime` isn't read
/// then, and the answer doesn't vary with it.
async fn timegate_answer(state: &AppState, headers: &HeaderMap, uri: &Uri) -> Response {
    let Some(TimegateTarget { time, url }) = timegate_target(uri.path(), uri.query()) else {
        return api_error(StatusCode::NOT_FOUND, "url is required");
    };
    let in_path = time.is_some();
    let near = match (time, headers.get("accept-datetime")) {
        (Some(time), _) => match catalog::parse_datetime(&time) {
            Some(at) => Some(at),
            None => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "the datetime in the path is not a date",
                )
            }
        },
        (None, None) => None,
        (None, Some(v)) => match v.to_str().ok().and_then(|s| parse_http_date(s.trim())) {
            Some(at) => Some(at),
            None => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "accept-datetime is not an HTTP date",
                )
            }
        },
    };
    let m = match mementos(state, url, near).await {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    // Nearest first when a time was asked for, else oldest first.
    let chosen = if near.is_some() {
        &m.list[0]
    } else {
        &m.list[m.list.len() - 1]
    };
    let link = format!(
        "<{}>; rel=\"original\", <{}>; rel=\"timemap\"; type=\"application/link-format\"",
        uri_escape(&m.original),
        route(state, TIMEMAP_LINK, &m.original),
    );
    let mut resp = (
        StatusCode::FOUND,
        [(header::LOCATION, chosen.1.clone()), (header::LINK, link)],
    )
        .into_response();
    if !in_path {
        resp.headers_mut().insert(
            header::VARY,
            header::HeaderValue::from_static("accept-datetime"),
        );
    }
    resp
}

/// The `Memento-Datetime` and `Link` headers for the replay page of `url` at
/// `ts` in crawl `crawl_id`, when that crawl holds a capture of it at that
/// exact second; else none, since the headers claim a capture.
///
/// `url` is the replay path's, in `url_in_path`'s form, which can differ from
/// the stored URL (a host's case, say), so the crawl's pages at that second
/// are compared in that form. An index that can't be read costs the headers,
/// not the page.
pub(super) async fn memento_headers(
    state: &AppState,
    crawl_id: &str,
    ts: &str,
    url: &str,
) -> Vec<(header::HeaderName, header::HeaderValue)> {
    let Some(datetime) = http_date(ts) else {
        return Vec::new();
    };
    let (crawl, at) = (crawl_id.to_string(), ts.to_string());
    let stored = match state.read_index(move |s| s.page_urls_at(&crawl, &at)).await {
        Ok(urls) => urls,
        Err(e) => {
            tracing::warn!("memento lookup for crawl {crawl_id}: {e:#}");
            return Vec::new();
        }
    };
    let Some(original) = stored
        .into_iter()
        .find(|s| url_in_path(s).as_deref() == Some(url))
    else {
        return Vec::new();
    };
    let link = format!(
        "<{}>; rel=\"original\", <{}>; rel=\"timegate\", <{}>; rel=\"timemap\"; type=\"application/link-format\"",
        uri_escape(&original),
        route(state, TIMEGATE, &original),
        route(state, TIMEMAP_LINK, &original),
    );
    [("memento-datetime", datetime), ("link", link)]
        .into_iter()
        .filter_map(|(k, v)| Some((header::HeaderName::from_static(k), v.try_into().ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timegate_path_reads_a_leading_time() {
        let t = |p| timegate_target(p, None).map(|t| (t.time, t.url));
        let url = |u: &str| u.to_string();
        assert_eq!(
            t("/api/timegate/2020/https://ex.test/"),
            Some((Some(url("2020")), url("https://ex.test/")))
        );
        // Past 14 digits is finer than a second, so it's dropped.
        assert_eq!(
            t("/api/timegate/20200101000000123/https://ex.test/"),
            Some((Some(url("20200101000000")), url("https://ex.test/")))
        );
        // Digits later in the path, or not followed by a `/`, are the URL's.
        assert_eq!(
            t("/api/timegate/https://ex.test/2020/"),
            Some((None, url("https://ex.test/2020/")))
        );
        assert_eq!(
            t("/api/timegate/2020.example.org/"),
            Some((None, url("2020.example.org/")))
        );
        assert_eq!(
            t("/api/timegate/123456789012345678/x"),
            Some((None, url("123456789012345678/x")))
        );
        assert_eq!(t("/api/timegate/2020/"), None);
        assert_eq!(t("/api/timegate/2020"), Some((None, url("2020"))));
    }
}
