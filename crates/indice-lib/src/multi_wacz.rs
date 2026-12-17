//! Multi-WACZ packages: a `collection.json` (the shape of a multi-WACZ
//! `datapackage.json`) that lists WACZ files by `resources[].path`, as
//! published by, for example, Harvard LIL's EPA archive mirror.
//!
//! `indice index` expands a package into the WACZ locations it lists and
//! indexes each one as if it had been named on the command line, one crawl per
//! WACZ. Only the CLI reads packages; the server and management API don't.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::collections::Source;
use crate::http_range::{without_secrets, FetchPolicy};

/// The most a package file may hold. A listing is kilobytes; the cap only stops
/// a URL that streams forever from filling memory.
pub const MAX_PACKAGE_BYTES: u64 = 16 * 1024 * 1024;

/// What a package's relative paths resolve against.
#[derive(Debug, Clone)]
pub enum Base {
    /// A package fetched from this URL.
    Url(url::Url),
    /// A package read from a file in this directory.
    Dir(PathBuf),
}

impl Base {
    /// Where the WACZ at `entry`, one this package lists, may be fetched from.
    ///
    /// The operator chose the package's address. A WACZ on the same origin
    /// (scheme, host and port) is fetched as the package was: the publisher
    /// listing other paths there reaches nothing the operator's own choice of
    /// host didn't already. That covers the usual package, whose paths are
    /// relative, including one served on the LAN or through an egress proxy.
    /// A WACZ on any other host is the publisher's choice, so it must be
    /// public, for the reason a remote package can't list a `file:` path.
    /// The operator holds a local package, so what it lists is fetched as if
    /// they had typed it; that is how to index a package that lists WACZs on
    /// a private host other than its own.
    pub fn fetch_policy(&self, entry: &str) -> FetchPolicy {
        match self {
            Base::Url(base) => {
                let same_origin = url::Url::parse(entry).is_ok_and(|e| e.origin() == base.origin());
                if same_origin {
                    FetchPolicy::Unrestricted
                } else {
                    FetchPolicy::PublicOnly
                }
            }
            Base::Dir(_) => FetchPolicy::Unrestricted,
        }
    }
}

/// A package's WACZ locations, each with where it may be fetched from.
#[derive(Debug)]
pub struct Expanded {
    pub waczs: Vec<(String, FetchPolicy)>,
}

/// Whether `location` names a package: its path ends in `.json`, ignoring
/// case and any query or fragment. One rule for files and URLs alike: "give
/// `index` a `.json` and it indexes every WACZ the file lists."
pub fn is_package(location: &str) -> bool {
    match Source::parse(location) {
        Source::Url(u) => {
            url::Url::parse(&u).is_ok_and(|u| u.path().to_ascii_lowercase().ends_with(".json"))
        }
        Source::File(p) => p
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json")),
        Source::Browsertrix { .. } | Source::BrowsertrixPublic { .. } => false,
    }
}

/// The part of a package indice reads. Unknown fields (`profile`, `title`,
/// `name`, `hash`, `bytes`) are ignored by serde, so they needn't be present.
#[derive(Deserialize)]
struct Package {
    resources: Vec<Resource>,
}

#[derive(Deserialize)]
struct Resource {
    path: String,
}

/// The WACZ locations a package lists, resolved against `base`.
///
/// A remote package may only expand to http(s) URLs: `Url::join` keeps an
/// absolute `file:` path as given, and a WACZ chosen by whoever publishes a
/// package must not make `index` read files on the operator's disk. A path
/// starting with `/` joins to the package's own host, so it stays remote.
/// Which hosts those URLs may reach is [`Base::fetch_policy`].
pub fn resolve(json: &[u8], base: &Base) -> Result<Vec<String>> {
    let package: Package = serde_json::from_slice(json).context("not a multi-WACZ package")?;
    if package.resources.is_empty() {
        bail!("the package lists no WACZs");
    }
    package
        .resources
        .into_iter()
        .map(|Resource { path }| {
            if path.is_empty() {
                bail!("a resource has an empty `path`");
            }
            // An absolute http(s) URL is kept as given, from either kind of
            // package: `Url::join` would normalise it (lowercase the host,
            // drop a default port), which could break a signature over it.
            if path.starts_with("http://") || path.starts_with("https://") {
                return Ok(path);
            }
            // An entry can be a presigned URL, so errors show it without
            // its query or password, as the rest of the log does.
            let shown = || without_secrets(&path);
            match base {
                Base::Url(base) => {
                    let url = base
                        .join(&path)
                        .with_context(|| format!("resolving resource path {}", shown()))?;
                    if !matches!(url.scheme(), "http" | "https") {
                        bail!("resource path {} is not an http(s) URL", shown());
                    }
                    Ok(url.to_string())
                }
                Base::Dir(dir) => Ok(dir.join(&path).to_string_lossy().into_owned()),
            }
        })
        .collect()
}

/// Read the package at `location` (a file or an http(s) URL) and resolve it.
pub fn expand(location: &str) -> Result<Expanded> {
    let read = || -> Result<Expanded> {
        let (bytes, base) = if let Source::Url(u) = Source::parse(location) {
            let base = url::Url::parse(&u)?;
            // The package itself is fetched unrestricted, as for every
            // `indice index` URL: the operator typed this address. The WACZ
            // addresses inside it are the publisher's, and are held to
            // `Base::fetch_policy` when they are indexed.
            let reader = crate::http_range::get_reader(&u, FetchPolicy::Unrestricted)?;
            (read_capped(reader, MAX_PACKAGE_BYTES)?, Base::Url(base))
        } else {
            let path = Path::new(location);
            let file = std::fs::File::open(path)?;
            let dir = match path.parent() {
                Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
                _ => PathBuf::from("."),
            };
            (read_capped(file, MAX_PACKAGE_BYTES)?, Base::Dir(dir))
        };
        let waczs = resolve(&bytes, &base)?
            .into_iter()
            .map(|w| {
                let fetch = base.fetch_policy(&w);
                (w, fetch)
            })
            .collect();
        Ok(Expanded { waczs })
    };
    read().with_context(|| format!("reading collection.json {}", without_secrets(location)))
}

/// Read `r` to the end, refusing more than `cap` bytes.
fn read_capped(r: impl Read, cap: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    r.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        bail!(
            "over {} MiB; is this a collection.json?",
            cap / (1024 * 1024)
        );
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_json_path_is_a_package_whatever_its_query() {
        assert!(is_package("https://x.test/collection.json"));
        assert!(is_package("https://x.test/collection.json?sig=1"));
        assert!(is_package("https://x.test/c.JSON#top"));
        assert!(is_package("pkg/collection.json"));
        assert!(!is_package("https://x.test/a.wacz"));
        assert!(!is_package("https://x.test/a.wacz?name=x.json"));
        assert!(!is_package("a.wacz"));
        assert!(!is_package("browsertrix|h|o|i|r.json"));
    }

    fn url(s: &str) -> Base {
        Base::Url(url::Url::parse(s).unwrap())
    }

    #[test]
    fn remote_paths_resolve_against_the_package_url() {
        let json = r#"{"profile":"multi-wacz-package","resources":[
            {"name":"a","path":"collection/data/a.wacz","hash":"sha256:00","bytes":1},
            {"path":"../b.wacz"},
            {"path":"/root/c.wacz"},
            {"path":"https://files.test/d.wacz?sig=1&x=2"},
            {"path":"data/e fé.wacz"}]}"#;
        let got = resolve(json.as_bytes(), &url("https://h.test/epa/collection.json")).unwrap();
        assert_eq!(
            got,
            [
                "https://h.test/epa/collection/data/a.wacz",
                "https://h.test/b.wacz",
                "https://h.test/root/c.wacz",
                "https://files.test/d.wacz?sig=1&x=2",
                "https://h.test/epa/data/e%20f%C3%A9.wacz",
            ]
        );
    }

    #[test]
    fn a_remote_package_cannot_point_at_local_files() {
        for p in ["file:///etc/passwd", "ftp://h.test/a.wacz"] {
            let json = format!(r#"{{"resources":[{{"path":"{p}"}}]}}"#);
            let err = resolve(json.as_bytes(), &url("https://h.test/c.json")).unwrap_err();
            assert!(format!("{err:#}").contains(p), "{err:#}");
        }
    }

    #[test]
    fn a_remote_package_may_list_its_own_host_or_public_ones() {
        // The operator chose the package's host, so WACZs there are fetched
        // as the package is. Another host is the publisher's choice.
        let base = url("https://h.test/epa/c.json");
        for same in ["https://h.test/a.wacz", "https://H.test:443/x/b.wacz?sig=1"] {
            assert_eq!(base.fetch_policy(same), FetchPolicy::Unrestricted, "{same}");
        }
        for other in [
            "https://other.test/a.wacz",
            "http://h.test/a.wacz",
            "https://h.test:8443/a.wacz",
            "http://169.254.169.254/a.wacz",
        ] {
            assert_eq!(base.fetch_policy(other), FetchPolicy::PublicOnly, "{other}");
        }
        // The operator holds a local package, so what it lists is theirs.
        let dir = Base::Dir("/pkg".into());
        assert_eq!(
            dir.fetch_policy("http://169.254.169.254/a.wacz"),
            FetchPolicy::Unrestricted
        );
    }

    #[test]
    fn absolute_entries_are_kept_as_given() {
        // Not normalised by `Url::join`, which would lowercase the host and
        // drop the port, and so could break a signature over the URL.
        let entry = "https://Files.test:443/a/./b.wacz?sig=%2f";
        let json = format!(r#"{{"resources":[{{"path":"{entry}"}}]}}"#);
        let got = resolve(json.as_bytes(), &url("https://h.test/c.json")).unwrap();
        assert_eq!(got, [entry]);
    }

    #[test]
    fn errors_leave_out_passwords_and_signatures() {
        let json = br#"{"resources":[{"path":"ftp://u:pw@h.test/a.wacz?sig=abc"}]}"#;
        let err = resolve(json, &url("https://h.test/c.json")).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("ftp://h.test/a.wacz"), "{msg}");
        assert!(!msg.contains("pw") && !msg.contains("abc"), "{msg}");
    }

    #[test]
    fn local_paths_resolve_against_the_package_directory() {
        let json = br#"{"resources":[{"path":"data/a.wacz"},{"path":"/abs/b.wacz"},
            {"path":"https://files.test/c.wacz"}]}"#;
        let got = resolve(json, &Base::Dir("/pkg".into())).unwrap();
        assert_eq!(
            got,
            [
                "/pkg/data/a.wacz",
                "/abs/b.wacz",
                "https://files.test/c.wacz"
            ]
        );
    }

    #[test]
    fn a_file_that_is_not_a_package_is_refused() {
        let base = url("https://h.test/c.json");
        for bad in [
            &b"<html>Not found</html>"[..],
            br#"{"title":"x"}"#,
            br#"{"resources":[]}"#,
            br#"{"resources":[{"name":"a"}]}"#,
            br#"{"resources":[{"path":""}]}"#,
        ] {
            assert!(
                resolve(bad, &base).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn reading_stops_past_the_cap() {
        assert_eq!(read_capped(&b"12345"[..], 5).unwrap(), b"12345");
        assert!(read_capped(&b"123456"[..], 5).is_err());
    }

    #[test]
    fn expand_reads_a_local_package_and_names_it_on_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let pkg = dir.path().join("collection.json");
        std::fs::write(&pkg, br#"{"resources":[{"path":"a.wacz"}]}"#).unwrap();
        let got = expand(pkg.to_str().unwrap()).unwrap();
        // The operator holds a local package, so what it lists is theirs.
        assert_eq!(
            got.waczs,
            [(
                dir.path().join("a.wacz").to_string_lossy().into_owned(),
                FetchPolicy::Unrestricted
            )]
        );
        std::fs::write(&pkg, b"{}").unwrap();
        let err = expand(pkg.to_str().unwrap()).unwrap_err();
        assert!(format!("{err:#}").contains("collection.json"), "{err:#}");
    }
}
