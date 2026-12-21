//! An archived HTTP response body as its sender meant it to be read, for
//! text extraction: its `Transfer-Encoding: chunked` framing and its
//! `Content-Encoding` (gzip, deflate, brotli) undone.
//!
//! A WARC records a response as it came over the wire, so a crawler that
//! asked for compression stores compressed bytes, and one that undid part of
//! it may keep the header that says otherwise. This decodes as wabac.js does
//! in replay: it unframes a body marked chunked only when it starts with a
//! chunk-size line, and leaves the decision about a body that won't decode to
//! the caller.

use std::borrow::Cow;
use std::cell::Cell;
use std::io::Read;
use std::rc::Rc;

/// A body whose `Content-Encoding` names something that couldn't be undone:
/// an encoding indice doesn't know, or bytes that aren't in the one named.
#[derive(Debug, PartialEq, Eq)]
pub struct Undecodable<'a> {
    /// The encoding, as the header names it, lowercased.
    pub encoding: String,
    /// The body as it was before its `Content-Encoding`: unframed, if it was
    /// framed `chunked`, since the framing is never part of the page.
    pub body: Cow<'a, [u8]>,
}

impl std::fmt::Display for Undecodable<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "body is not readable as Content-Encoding {}",
            self.encoding
        )
    }
}

/// `body` decoded as `headers` say. No more than `limit` bytes are inflated,
/// since a small compressed body can stand for a huge one; a body with no
/// encoding comes back as it is, borrowed, however long.
pub fn decode<'a>(
    headers: &[(String, String)],
    body: &'a [u8],
    limit: usize,
) -> Result<Cow<'a, [u8]>, Undecodable<'a>> {
    if body.is_empty() {
        return Ok(Cow::Borrowed(body));
    }
    let unframed = match values(headers, "transfer-encoding").any(|t| t == "chunked") {
        true => unchunk(body).map_or(Cow::Borrowed(body), Cow::Owned),
        false => Cow::Borrowed(body),
    };
    // Listed in the order they were applied, so they come off last first.
    let encodings: Vec<String> = values(headers, "content-encoding").collect();
    let mut decoded: Option<Vec<u8>> = None;
    for encoding in encodings.into_iter().rev() {
        let b = decoded.as_deref().unwrap_or(&unframed);
        let inflated = match encoding.as_str() {
            "identity" => continue,
            "gzip" | "x-gzip" => inflate(b, flate2::read::MultiGzDecoder::new, limit),
            // RFC 9110's `deflate` is zlib-wrapped, but some servers send the
            // bare stream, which browsers accept too.
            "deflate" if is_zlib(b) => inflate(b, flate2::read::ZlibDecoder::new, limit),
            "deflate" => inflate(b, flate2::read::DeflateDecoder::new, limit),
            "br" => inflate(b, brotli_decoder, limit),
            _ => None,
        };
        match inflated {
            Some(bytes) => decoded = Some(bytes),
            None => {
                return Err(Undecodable {
                    encoding,
                    body: unframed,
                })
            }
        }
    }
    Ok(decoded.map_or(unframed, Cow::Owned))
}

/// Each comma-separated value of every `name` header, trimmed and lowercased.
fn values<'h>(headers: &'h [(String, String)], name: &'h str) -> impl Iterator<Item = String> + 'h {
    headers
        .iter()
        .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
        .flat_map(|(_, v)| v.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

/// What `decoder` inflates `body` to, at most `limit` bytes, or `None` if
/// `body` isn't in the encoding it was taken for. A body the crawler stopped
/// recording partway runs out while the decoder still wants more, and gives
/// the text that came before the cut. That, and not the error's kind, is how
/// a cut is told from bytes in some other encoding: brotli reports both as
/// `InvalidData`.
fn inflate<'b, D: Read>(
    body: &'b [u8],
    decoder: impl FnOnce(Watched<'b>) -> D,
    limit: usize,
) -> Option<Vec<u8>> {
    let ran_out = Rc::new(Cell::new(false));
    let mut out = Vec::new();
    let read = decoder(Watched {
        rest: body,
        ran_out: Rc::clone(&ran_out),
    })
    .take(limit as u64)
    .read_to_end(&mut out);
    match read {
        Ok(_) => Some(out),
        Err(_) if ran_out.get() && !out.is_empty() => Some(out),
        Err(_) => None,
    }
}

/// A body read by a decoder, noting whether the decoder asked for more after
/// the end.
struct Watched<'b> {
    rest: &'b [u8],
    ran_out: Rc<Cell<bool>>,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.rest.read(buf)?;
        if n == 0 && !buf.is_empty() {
            self.ran_out.set(true);
        }
        Ok(n)
    }
}

/// A brotli decoder for RFC 7932's format only. brotli-decompressor also
/// accepts the large-window format unless told not to, and a large-window
/// header can ask for a window of up to 1 GiB, which the decoder allocates
/// before reading any more of the body. The `limit` on what is inflated comes
/// too late to stop it. Browsers don't accept large-window brotli as `br`, so
/// no page replays from it either; refused, it is a body that won't decode.
fn brotli_decoder(r: Watched<'_>) -> brotli_decompressor::Decompressor<Watched<'_>> {
    let mut d = brotli_decompressor::Decompressor::new(r, 4096);
    let set = d.set_parameter(
        brotli_decompressor::BrotliDecoderParameter::BROTLI_DECODER_PARAM_LARGE_WINDOW,
        0,
    );
    // Refused only once decoding has begun.
    debug_assert!(set);
    d
}

/// Whether `b` starts with a zlib header (RFC 1950): the deflate method, and
/// a check that makes the first two bytes a multiple of 31.
fn is_zlib(b: &[u8]) -> bool {
    b.len() >= 2 && b[0] & 0x0f == 8 && (u16::from(b[0]) << 8 | u16::from(b[1])) % 31 == 0
}

/// `body` without its chunked framing (RFC 9112 §7.1), or `None` when it
/// isn't framed that way, as a body whose crawler already unframed it but
/// kept the header isn't. A body that ends partway, recorded short, gives the
/// chunks before the cut. Trailer fields are dropped.
fn unchunk(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(body.len());
    let mut rest = body;
    loop {
        if rest.is_empty() {
            return Some(out);
        }
        let line_end = rest.windows(2).position(|w| w == b"\r\n")?;
        // The size, in hex, then any `;extension`, which says nothing here.
        let line = &rest[..line_end];
        let digits = line.split(|&b| b == b';').next()?.trim_ascii();
        if digits.is_empty() || digits.len() > 16 || !digits.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let size = usize::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if rest.len() <= size {
            out.extend_from_slice(rest);
            return Some(out);
        }
        out.extend_from_slice(&rest[..size]);
        rest = rest[size..].strip_prefix(b"\r\n")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const PAGE: &[u8] = b"<html><head><title>T</title></head><body>text</body></html>";

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn gzip(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    fn zlib(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    fn raw_deflate(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    fn brotli(b: &[u8]) -> Vec<u8> {
        brotli_window(b, 22)
    }

    /// `b` brotli-encoded with a window of 2^`lgwin` bytes.
    fn brotli_window(b: &[u8], lgwin: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut w = ::brotli::CompressorWriter::new(&mut out, 4096, 5, lgwin);
            w.write_all(b).unwrap();
        }
        out
    }

    fn chunked(b: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in b.chunks(7) {
            out.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
            out.extend_from_slice(part);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    fn decoded(pairs: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        decode(&headers(pairs), body, 1 << 20).unwrap().into_owned()
    }

    #[test]
    fn a_body_with_no_encoding_is_left_as_it_is() {
        let out = decode(&headers(&[("Content-Type", "text/html")]), PAGE, 1 << 20).unwrap();
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(&*out, PAGE);
        assert_eq!(decoded(&[("Content-Encoding", "identity")], PAGE), PAGE);
    }

    #[test]
    fn each_content_encoding_is_undone() {
        assert_eq!(decoded(&[("Content-Encoding", "gzip")], &gzip(PAGE)), PAGE);
        assert_eq!(
            decoded(&[("content-encoding", "x-gzip")], &gzip(PAGE)),
            PAGE
        );
        assert_eq!(decoded(&[("Content-Encoding", "BR")], &brotli(PAGE)), PAGE);
        assert_eq!(
            decoded(&[("Content-Encoding", "deflate")], &zlib(PAGE)),
            PAGE
        );
    }

    /// RFC 9110 says `deflate` is zlib-wrapped, but some servers send the
    /// bare stream, as browsers accept.
    #[test]
    fn deflate_without_its_zlib_wrapper_is_undone() {
        assert_eq!(
            decoded(&[("Content-Encoding", "deflate")], &raw_deflate(PAGE)),
            PAGE
        );
    }

    /// Encodings are listed in the order they were applied, so they come off
    /// last first.
    #[test]
    fn several_encodings_come_off_last_first() {
        let body = brotli(&gzip(PAGE));
        assert_eq!(decoded(&[("Content-Encoding", "gzip, br")], &body), PAGE);
        // The same, as two headers.
        assert_eq!(
            decoded(
                &[("Content-Encoding", "gzip"), ("Content-Encoding", "br")],
                &body
            ),
            PAGE
        );
    }

    #[test]
    fn a_chunked_body_is_unframed_then_decoded() {
        let h = [("Transfer-Encoding", "chunked"), ("Content-Encoding", "br")];
        assert_eq!(decoded(&h, &chunked(&brotli(PAGE))), PAGE);
        assert_eq!(
            decoded(&[("Transfer-Encoding", "chunked")], &chunked(PAGE)),
            PAGE
        );
    }

    /// A crawler that undid the chunking may keep the header: the body is
    /// unframed only when it starts with a chunk-size line.
    #[test]
    fn a_body_marked_chunked_that_is_not_is_left_framed_as_it_is() {
        let h = [("Transfer-Encoding", "chunked"), ("Content-Encoding", "br")];
        assert_eq!(decoded(&h, &brotli(PAGE)), PAGE);
        assert_eq!(decoded(&[("Transfer-Encoding", "chunked")], PAGE), PAGE);
    }

    /// A small compressed body can stand for a huge one: no more than `limit`
    /// bytes are inflated.
    #[test]
    fn no_more_than_the_limit_is_inflated() {
        let bomb = gzip(&vec![b'a'; 10 << 20]);
        assert!(bomb.len() < 64 << 10);
        let out = decode(&headers(&[("Content-Encoding", "gzip")]), &bomb, 1000).unwrap();
        assert_eq!(out.len(), 1000);
        let bomb = brotli(&vec![b'a'; 10 << 20]);
        let out = decode(&headers(&[("Content-Encoding", "br")]), &bomb, 1000).unwrap();
        assert_eq!(out.len(), 1000);
    }

    /// A body whose crawler stopped recording partway still gives the text
    /// that came before the cut.
    #[test]
    fn a_truncated_body_gives_what_came_before_the_cut() {
        let long: Vec<u8> = (0..20_000)
            .flat_map(|i| format!("word{i} ").into_bytes())
            .collect();
        for body in [gzip(&long), brotli(&long)] {
            let cut = &body[..body.len() / 2];
            let enc = if body[0] == 0x1f { "gzip" } else { "br" };
            let out = decode(&headers(&[("Content-Encoding", enc)]), cut, 1 << 20).unwrap();
            assert!(!out.is_empty() && long.starts_with(&out), "{enc}");
        }
    }

    /// An empty body, as a redirect or a HEAD's response has, has nothing to
    /// decode, whatever its headers say.
    #[test]
    fn an_empty_body_is_left_empty() {
        let out = decode(&headers(&[("Content-Encoding", "gzip")]), b"", 1 << 20).unwrap();
        assert!(out.is_empty());
    }

    /// A body that won't decode falls back to what it was before its
    /// `Content-Encoding`: unframed, if it was framed, since the framing is
    /// never part of the page.
    #[test]
    fn a_body_that_cannot_be_decoded_falls_back_unframed() {
        let h = headers(&[
            ("Transfer-Encoding", "chunked"),
            ("Content-Encoding", "gzip"),
        ]);
        let body = chunked(PAGE);
        let err = decode(&h, &body, 1 << 20).unwrap_err();
        assert_eq!(err.encoding, "gzip");
        assert_eq!(&*err.body, PAGE);
    }

    #[test]
    fn an_encoding_that_cannot_be_undone_says_which() {
        let err = |enc: &str, body: &[u8]| {
            decode(&headers(&[("Content-Encoding", enc)]), body, 1 << 20)
                .unwrap_err()
                .encoding
        };
        // Not what the header says it is.
        assert_eq!(err("gzip", PAGE), "gzip");
        assert_eq!(err("br", PAGE), "br");
        // Not one indice knows.
        assert_eq!(err("zstd", &gzip(PAGE)), "zstd");
    }

    /// A brotli stream in the large-window format is not decoded. Its header
    /// can ask for a window of up to 1 GiB, which the decoder allocates before
    /// reading anything else, so a body of a few bytes could take that much
    /// memory. RFC 7932's brotli, which is what browsers accept as `br`, has a
    /// window of at most 16 MiB.
    #[test]
    fn a_large_window_brotli_body_is_not_decoded() {
        let params = ::brotli::enc::BrotliEncoderParams {
            large_window: true,
            lgwin: 18,
            ..Default::default()
        };
        let mut body = Vec::new();
        ::brotli::enc::BrotliCompress(&mut &PAGE[..], &mut body, &params).unwrap();
        // The large-window format's marker, in place of the window size.
        assert_eq!(body[0] & 0x7f, 0x11);

        let refused = decode(&headers(&[("Content-Encoding", "br")]), &body, 1 << 20).unwrap_err();
        assert_eq!(refused.encoding, "br");
        // The standard format still decodes, at its largest window.
        assert_eq!(
            decoded(&[("Content-Encoding", "br")], &brotli_window(PAGE, 24)),
            PAGE
        );
    }
}
