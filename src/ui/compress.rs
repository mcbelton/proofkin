//! Compression of the web UI's responses (#3183): every text response, API and static, goes
//! out as brotli or gzip when the request accepts it (brotli first) and its body is at least
//! [`MIN_COMPRESS_BYTES`]. A file built into the binary is compressed once, at a high level,
//! and its compressed bodies kept for the life of the process, which serves one version; other
//! bodies, such as API JSON, at a moderate level so an answer isn't held up. Event streams and
//! any body of unknown length pass as they are, never buffered, and so do images and other
//! formats that are already compressed.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use axum::body::{Body, Bytes, HttpBody as _};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;

/// The smallest body that is compressed: below it, compressing saves too little to be worth
/// the time, and can even make it larger.
pub const MIN_COMPRESS_BYTES: usize = 1024;

/// Brotli's quality and gzip's level for a built-in file, compressed once per process.
const STATIC_BROTLI: u32 = 9;
const STATIC_GZIP: u32 = 9;
/// Brotli's quality and gzip's level for any other body, compressed on every request.
const DYNAMIC_BROTLI: u32 = 4;
const DYNAMIC_GZIP: u32 = 5;
/// Brotli's window (log2 of its bytes): 4 MiB, more than the largest built-in file.
const BROTLI_WINDOW: u32 = 22;

/// A content coding the web UI sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Encoding {
    Brotli,
    Gzip,
}

impl Encoding {
    fn token(self) -> &'static str {
        match self {
            Encoding::Brotli => "br",
            Encoding::Gzip => "gzip",
        }
    }
}

/// Marks a response whose body is `0`, a file built into the binary, so that its compressed
/// bodies are made once and kept.
#[derive(Clone, Copy)]
pub(super) struct BuiltIn(pub &'static str);

/// The compressed bodies of the built-in files, by the file's address and length and the
/// coding: `None` when compressing didn't make it smaller.
type Kept = Arc<OnceLock<Option<Bytes>>>;
type KeptKey = (usize, usize, Encoding);
static KEPT: LazyLock<Mutex<HashMap<KeptKey, Kept>>> = LazyLock::new(Default::default);

/// The middleware: compresses the response to `req` as its `Accept-Encoding` allows.
pub(super) async fn compress(req: Request, next: Next) -> Response {
    let accepted = accepted(req.headers());
    let res = next.run(req).await;
    respond(accepted, res).await
}

/// `res`, compressed in `accepted` when it is text of a known length of at least
/// [`MIN_COMPRESS_BYTES`]; such a response says `Vary: Accept-Encoding` either way.
async fn respond(accepted: Option<Encoding>, res: Response) -> Response {
    let Some(size) = compressible_size(&res) else {
        return res;
    };
    let (mut parts, body) = res.into_parts();
    add_vary(&mut parts.headers);
    let Some(encoding) = accepted else {
        return Response::from_parts(parts, body);
    };
    let built_in = parts
        .extensions
        .get::<BuiltIn>()
        .map(|file| file.0)
        .filter(|file| file.len() == size);
    let (packed, body) = match built_in {
        Some(file) => (kept(file, encoding).await, body),
        None => {
            let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
                return Response::new(Body::empty());
            };
            let plain = bytes.clone();
            let packed = tokio::task::spawn_blocking(move || {
                shrink(encoding, DYNAMIC_BROTLI, DYNAMIC_GZIP, &plain)
            })
            .await
            .ok()
            .flatten();
            (packed, Body::from(bytes))
        }
    };
    let Some(packed) = packed else {
        return Response::from_parts(parts, body);
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(
        header::CONTENT_ENCODING,
        HeaderValue::from_static(encoding.token()),
    );
    Response::from_parts(parts, Body::from(packed))
}

/// The length of `res`'s body if it may be compressed: a text type, at least
/// [`MIN_COMPRESS_BYTES`] and known in full, not already encoded, partial or marked
/// `no-transform`. An event stream never is.
fn compressible_size(res: &Response) -> Option<usize> {
    let status = res.status();
    if status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED
        || status == StatusCode::PARTIAL_CONTENT
    {
        return None;
    }
    let headers = res.headers();
    if headers.contains_key(header::CONTENT_ENCODING) || headers.contains_key(header::CONTENT_RANGE)
    {
        return None;
    }
    let no_transform = headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.to_ascii_lowercase().contains("no-transform"));
    if no_transform {
        return None;
    }
    let kind = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    if !is_text(kind) {
        return None;
    }
    let size = usize::try_from(res.body().size_hint().exact()?).ok()?;
    (size >= MIN_COMPRESS_BYTES).then_some(size)
}

/// Whether a `Content-Type` is text worth compressing: JSON, HTML, JavaScript, CSS, SVG,
/// source maps, plain text and other XML. Not an event stream, which goes out as it comes.
fn is_text(content_type: &str) -> bool {
    let kind = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if kind == "text/event-stream" {
        return false;
    }
    kind.starts_with("text/")
        || kind.ends_with("+json")
        || kind.ends_with("+xml")
        || matches!(
            kind.as_str(),
            "application/json"
                | "application/javascript"
                | "application/x-javascript"
                | "application/ecmascript"
                | "application/xml"
        )
}

/// The coding to send for a request's `Accept-Encoding`: brotli when it is accepted, else
/// gzip, else none. A coding with `q=0` is refused, and `*` accepts any coding not named.
fn accepted(headers: &HeaderMap) -> Option<Encoding> {
    let (mut br, mut gzip, mut any) = (None, None, None);
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for item in value.split(',') {
            let mut params = item.split(';');
            let name = params.next().unwrap_or("").trim().to_ascii_lowercase();
            let weight = params
                .filter_map(|p| p.trim().split_once('='))
                .find(|(key, _)| key.trim().eq_ignore_ascii_case("q"))
                .map_or(1.0, |(_, q)| q.trim().parse::<f32>().unwrap_or(0.0));
            let ok = weight > 0.0;
            match name.as_str() {
                "br" => br = Some(ok),
                "gzip" | "x-gzip" => gzip = Some(ok),
                "*" => any = Some(ok),
                _ => {}
            }
        }
    }
    let wants = |named: Option<bool>| named.or(any).unwrap_or(false);
    if wants(br) {
        Some(Encoding::Brotli)
    } else if wants(gzip) {
        Some(Encoding::Gzip)
    } else {
        None
    }
}

/// Adds `Accept-Encoding` to `headers`' `Vary`, unless it is there already.
pub(super) fn add_vary(headers: &mut HeaderMap) {
    let listed = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|v| {
            let v = v.trim();
            v == "*" || v.eq_ignore_ascii_case("accept-encoding")
        });
    if !listed {
        headers.append(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
}

/// The built-in `file` compressed in `encoding`, made on the first request for it and kept.
async fn kept(file: &'static str, encoding: Encoding) -> Option<Bytes> {
    let cell = KEPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((file.as_ptr() as usize, file.len(), encoding))
        .or_default()
        .clone();
    if let Some(packed) = cell.get() {
        return packed.clone();
    }
    tokio::task::spawn_blocking(move || {
        cell.get_or_init(|| shrink(encoding, STATIC_BROTLI, STATIC_GZIP, file.as_bytes()))
            .clone()
    })
    .await
    .ok()
    .flatten()
}

/// `body` compressed in `encoding`, at brotli `quality` or gzip `level`, if that makes it
/// smaller.
fn shrink(encoding: Encoding, quality: u32, level: u32, body: &[u8]) -> Option<Bytes> {
    let packed = match encoding {
        Encoding::Brotli => {
            let mut writer = brotli::CompressorWriter::new(
                Vec::with_capacity(body.len() / 4),
                64 * 1024,
                quality,
                BROTLI_WINDOW,
            );
            writer.write_all(body).ok()?;
            writer.into_inner()
        }
        Encoding::Gzip => {
            let mut writer = flate2::write::GzEncoder::new(
                Vec::with_capacity(body.len() / 4),
                flate2::Compression::new(level),
            );
            writer.write_all(body).ok()?;
            writer.finish().ok()?
        }
    };
    (packed.len() < body.len()).then(|| Bytes::from(packed))
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use axum::response::IntoResponse;

    use super::*;

    fn accepting(value: &str) -> Option<Encoding> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_str(value).unwrap(),
        );
        accepted(&headers)
    }

    fn json_of(size: usize) -> String {
        let mut text = String::from("[");
        while text.len() + 20 < size {
            text += "{\"name\":\"step\"},";
        }
        text += "{}]";
        text
    }

    async fn body_of(res: Response) -> Vec<u8> {
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[test]
    fn brotli_goes_first_when_both_are_accepted_and_a_zero_weight_refuses_a_coding() {
        assert_eq!(accepting("gzip, deflate, br"), Some(Encoding::Brotli));
        assert_eq!(accepting("br;q=0.1, gzip;q=1"), Some(Encoding::Brotli));
        assert_eq!(accepting("gzip, br;q=0"), Some(Encoding::Gzip));
        assert_eq!(accepting("deflate, identity"), None);
        assert_eq!(accepting("*"), Some(Encoding::Brotli));
        assert_eq!(accepting("*;q=0, gzip"), Some(Encoding::Gzip));
        assert_eq!(accepted(&HeaderMap::new()), None);
    }

    #[tokio::test]
    async fn api_json_is_compressed_when_accepted_and_sent_as_is_when_not() {
        let text = json_of(8 * 1024);
        let json = || ([(header::CONTENT_TYPE, "application/json")], text.clone()).into_response();

        let res = respond(Some(Encoding::Gzip), json()).await;
        assert_eq!(res.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(res.headers()[header::VARY], "accept-encoding");
        let packed = body_of(res).await;
        assert!(packed.len() < text.len() / 5, "{} bytes", packed.len());
        let mut plain = String::new();
        flate2::read::GzDecoder::new(&packed[..])
            .read_to_string(&mut plain)
            .unwrap();
        assert_eq!(plain, text);

        let res = respond(Some(Encoding::Brotli), json()).await;
        assert_eq!(res.headers()[header::CONTENT_ENCODING], "br");
        let packed = body_of(res).await;
        let mut plain = String::new();
        brotli::Decompressor::new(&packed[..], 4096)
            .read_to_string(&mut plain)
            .unwrap();
        assert_eq!(plain, text);

        let res = respond(None, json()).await;
        assert!(!res.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(res.headers()[header::VARY], "accept-encoding");
        assert_eq!(body_of(res).await, text.as_bytes());
    }

    #[tokio::test]
    async fn a_body_below_the_minimum_an_event_stream_or_an_image_is_sent_as_is() {
        let small = json_of(MIN_COMPRESS_BYTES - 1);
        assert!(small.len() < MIN_COMPRESS_BYTES);
        let large = json_of(8 * 1024);
        for (kind, body) in [
            ("application/json", small),
            ("text/event-stream", large.clone()),
            ("image/png", large.clone()),
        ] {
            let res = ([(header::CONTENT_TYPE, kind)], body.clone()).into_response();
            let res = respond(Some(Encoding::Brotli), res).await;
            assert!(
                !res.headers().contains_key(header::CONTENT_ENCODING),
                "{kind}"
            );
            assert_eq!(body_of(res).await, body.as_bytes(), "{kind}");
        }

        let streamed = futures_util::stream::iter([Ok::<_, std::io::Error>(large)]);
        let mut res = Response::new(Body::from_stream(streamed));
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let res = respond(Some(Encoding::Brotli), res).await;
        assert!(!res.headers().contains_key(header::CONTENT_ENCODING));
        assert!(
            axum::body::HttpBody::size_hint(res.body())
                .exact()
                .is_none()
        );
    }
}
