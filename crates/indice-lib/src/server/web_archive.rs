//! The [web-archive.txt](https://github.com/overbrowsing/web-archive.txt)
//! descriptor at `/.well-known/web-archive.txt`: who runs the instance,
//! what it holds and how to query it, for programs that look for one.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::collections::{Manifest, Wacz};
use crate::config::WebArchiveConfig;

use super::api::{api_failure, with_public_cors};
use super::AppState;

/// Where the specification puts the descriptor.
pub(super) const PATH: &str = "/.well-known/web-archive.txt";

/// Where the API is documented, for `[api] documentation`.
const API_DOCS: &str = "https://indice.page/docs/reference/api/";

/// `GET /.well-known/web-archive.txt`: the descriptor, built from the checked
/// `web_archive:` settings, the manifest and the origin on each request, so
/// it is never stale. A `404` when it isn't configured.
pub(super) async fn web_archive_txt(State(state): State<Arc<AppState>>) -> Response {
    let Some(wa) = &state.web_archive else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let resp = match Manifest::open(&state.index_dir) {
        Err(e) => api_failure(e),
        Ok(manifest) => {
            let updated = last_updated(&state.home, &state.index_dir);
            (
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                descriptor(&state, wa, &manifest, updated),
            )
                .into_response()
        }
    };
    with_public_cors(&state, resp)
}

/// The `Link` header pointing at the descriptor, for the places a program
/// starts reading an instance (the homepage and `GET /api/`). `None` when the
/// descriptor isn't served.
pub(super) fn service_desc(state: &AppState) -> Option<(HeaderName, HeaderValue)> {
    state.web_archive.as_ref()?;
    Some((
        header::LINK,
        HeaderValue::from_static("</.well-known/web-archive.txt>; rel=\"service-desc\""),
    ))
}

/// The UTC date anything the descriptor is built from last changed: the
/// config, and the manifest, which takes in the finding aids, since they hold
/// the collections' names. Today when none can be read.
fn last_updated(home: &Path, index_dir: &Path) -> time::Date {
    let mut files = vec![
        crate::config::Config::path(home),
        index_dir.join("waczs.json"),
        index_dir.join("collections.json"),
    ];
    if let Ok(dirs) = std::fs::read_dir(home.join("collections")) {
        files.extend(dirs.flatten().map(|d| d.path().join("README.md")));
    }
    files
        .iter()
        .filter_map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok())
        .max()
        .map_or_else(time::OffsetDateTime::now_utc, time::OffsetDateTime::from)
        .date()
}

/// The descriptor's TOML. Written by hand, a line at a time, rather than
/// through a TOML library: it is one fixed shape, and every value goes
/// through [`toml_string`]. A key whose value is unset is left out, as the
/// specification asks.
fn descriptor(
    state: &AppState,
    wa: &WebArchiveConfig,
    manifest: &Manifest,
    last_updated: time::Date,
) -> String {
    let origin = &state.origin;
    let q = |s: &str| toml_string(s.trim());
    let list = |items: &[String]| {
        let items: Vec<String> = items
            .iter()
            .filter(|i| !i.trim().is_empty())
            .map(|i| q(i))
            .collect();
        format!("[{}]", items.join(", "))
    };
    let given = |v: &Option<String>| v.as_deref().filter(|v| !v.trim().is_empty()).map(q);
    let name = &state.site.name;
    let org = &wa.organisation;
    let mut t = String::new();
    // `writeln!` to a String can't fail.
    let _ = writeln!(t, "version = \"0.1\"");
    let _ = writeln!(t, "last_updated = \"{last_updated}\"");
    let _ = writeln!(t, "\n[archive]");
    let _ = writeln!(t, "id = {}", given(&wa.id).unwrap_or_default());
    let _ = writeln!(t, "name = {}", q(name));
    let _ = writeln!(t, "website = {}", q(origin));
    if let Some(email) = given(&wa.email) {
        let _ = writeln!(t, "email = {email}");
    }
    if let Some(year) = &wa.established {
        let _ = writeln!(t, "established = {}", q(&year.as_text()));
    }
    let _ = writeln!(t, "\n[archive.organisation]");
    let _ = writeln!(t, "name = {}", given(&org.name).unwrap_or_else(|| q(name)));
    let _ = writeln!(t, "type = {}", given(&org.kind).unwrap_or_default());
    if org.location.iter().any(|l| !l.trim().is_empty()) {
        let _ = writeln!(t, "location = {}", list(&org.location));
    }
    if let Some(site) = given(&org.website) {
        let _ = writeln!(t, "website = {site}");
    }
    let _ = writeln!(t, "\n[archive.scope]");
    let _ = writeln!(t, "crawl = {}", list(&wa.crawl));
    let _ = writeln!(
        t,
        "authority = {{ type = {} }}",
        given(&wa.authority).unwrap_or_default()
    );
    if let Some(span) = coverage(&manifest.waczs) {
        let _ = writeln!(t, "coverage = {}", q(&span));
    }
    if !manifest.collections.is_empty() {
        let _ = writeln!(t, "collections = [");
        for c in &manifest.collections {
            let _ = write!(t, "  {{ id = {}, name = {}", q(c.id.as_str()), q(&c.name));
            if let Some(span) = coverage(manifest.members_of(c.id.as_str())) {
                let _ = write!(t, ", coverage = {}", q(&span));
            }
            let _ = writeln!(t, " }},");
        }
        let _ = writeln!(t, "]");
    }
    let _ = writeln!(t, "\n[api]");
    let _ = writeln!(t, "documentation = {}", q(API_DOCS));
    // A workstation's limits are off (`access_is_local`), so it leaves the
    // key out.
    if state.limits.is_some() {
        let _ = writeln!(t, "rate_limit = true");
    }
    let timegate = format!("{origin}/api/timegate/{{datetime}}/{{url}}");
    let _ = writeln!(t, "\n[api.memento]");
    let _ = writeln!(
        t,
        "timemap = {{ endpoint = {}, access = \"online\" }}",
        q(&format!("{origin}/api/timemap/link/{{url}}"))
    );
    let _ = writeln!(
        t,
        "timegate = {{ endpoint = {}, access = \"online\" }}",
        q(&timegate)
    );
    // The TimeGate redirects to the nearest capture's replay page, which is
    // what a replay template names.
    let _ = writeln!(t, "\n[replay]");
    let _ = writeln!(t, "rewritten = {}", q(&timegate));
    t
}

/// `s` as a TOML basic string, quoted. TOML requires `"`, `\` and the control
/// characters escaped; everything else, non-ASCII included, goes as is.
fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c < ' ' || c == '\u{7f}' => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A capture time from the manifest as a date, `YYYY-MM-DD`: the 14-digit
/// form, or an ISO date or time. `None` for anything else.
fn date_of(ts: &str) -> Option<String> {
    let b = ts.as_bytes();
    if b.len() >= 8 && b[..8].iter().all(u8::is_ascii_digit) {
        return Some(format!("{}-{}-{}", &ts[0..4], &ts[4..6], &ts[6..8]));
    }
    let iso = b.len() >= 10
        && b[4] == b'-'
        && b[7] == b'-'
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&i| b[i].is_ascii_digit());
    iso.then(|| ts[..10].to_string())
}

/// The span the crawls were captured over, `YYYY-MM-DD/YYYY-MM-DD`. `None`
/// when there are none, or when any lacks a date: a range over only the dated
/// ones could be narrower than what is held, which would be a false claim,
/// while leaving the field out is allowed.
fn coverage<'a>(crawls: impl IntoIterator<Item = &'a Wacz>) -> Option<String> {
    let mut span: Option<(String, String)> = None;
    for w in crawls {
        let start = date_of(w.capture_start.as_deref()?)?;
        let end = date_of(w.capture_end.as_deref()?)?;
        span = Some(match span {
            None => (start, end),
            Some((s, e)) => (s.min(start), e.max(end)),
        });
    }
    span.map(|(s, e)| format!("{s}/{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collections::Wacz;

    fn crawl(start: Option<&str>, end: Option<&str>) -> Wacz {
        serde_json::from_value(serde_json::json!({
            "id": "abc", "collection": "c", "source": "archive/c/a.wacz",
            "name": "a", "date_indexed": "2026-01-01T00:00:00Z",
            "file_size": 1, "sha256": "0",
            "capture_start": start, "capture_end": end,
        }))
        .unwrap()
    }

    #[test]
    fn toml_strings_escape_what_toml_requires() {
        assert_eq!(
            toml_string("Ed's \"Archive\"\\\n\t\u{1}\u{7f}é"),
            "\"Ed's \\\"Archive\\\"\\\\\\n\\t\\u0001\\u007Fé\""
        );
    }

    #[test]
    fn coverage_spans_the_crawls_and_needs_every_date() {
        let a = crawl(Some("20200101000000"), Some("20210601120000"));
        let b = crawl(Some("20190301000000"), Some("20200101000000"));
        let undated = crawl(Some("20200101000000"), None);
        assert_eq!(coverage([&a, &b]).as_deref(), Some("2019-03-01/2021-06-01"));
        assert_eq!(coverage([&a, &undated]), None);
        assert_eq!(coverage(std::iter::empty::<&Wacz>()), None);
        // A date the manifest holds in ISO form reads the same.
        let iso = crawl(Some("2018-05-04"), Some("2018-05-05T10:00:00Z"));
        assert_eq!(
            coverage([&iso, &a]).as_deref(),
            Some("2018-05-04/2021-06-01")
        );
    }
}
