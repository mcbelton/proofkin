//! Caching and revalidation of the web UI's responses (#3183). A built-in script or style asked
//! for with this release's version in its URL (`?v=<version>`) never changes, so a browser keeps
//! it a year without asking again; asked for without it, or with another version, it is
//! revalidated every time. The page, whose URL doesn't change, and every GET answered with JSON
//! carry a weak `ETag` of their uncompressed body, valid in every encoding: a browser that has
//! them asks with `If-None-Match` and gets `304 Not Modified`, without a body, while nothing
//! changed. This runs inside [`super::compress`], so a 304 is decided before compressing.

use axum::body::{Body, Bytes, HttpBody as _};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use sha2::{Digest, Sha256};

use super::compress::{BuiltIn, add_vary};

/// The version a built-in file's URL carries to be kept for good.
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// A built-in file asked for with [`VERSION`]: the next release's page asks for a new URL.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// Anything else that may be kept: asked about again before every use.
const REVALIDATE: &str = "no-cache";
/// API JSON, which belongs to whoever signed in: kept only by the browser, and revalidated.
const REVALIDATE_PRIVATE: &str = "private, no-cache";
/// A body above this size is hashed on a blocking thread.
const HASH_INLINE_BYTES: usize = 256 * 1024;

/// Marks a response that isn't JSON, such as the page, to carry an `ETag` too.
#[derive(Clone, Copy)]
pub(super) struct Revalidate;

/// The middleware: sets a built-in file's `Cache-Control` by its URL's version, and tags and
/// revalidates the page and API JSON.
pub(super) async fn caching(req: Request, next: Next) -> Response {
    let get = req.method() == Method::GET;
    let versioned = is_current_version(req.uri().query());
    let if_none_match: Vec<String> = req
        .headers()
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(str::to_owned)
        .collect();
    let mut res = next.run(req).await;
    if res.extensions().get::<BuiltIn>().is_some() {
        if !res.headers().contains_key(header::CACHE_CONTROL) {
            let value = if versioned { IMMUTABLE } else { REVALIDATE };
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
        }
        return res;
    }
    if !get || !taggable(&res) {
        return res;
    }
    tag(&if_none_match, res).await
}

/// Whether `query` names this release's version, as `v=<version>`.
fn is_current_version(query: Option<&str>) -> bool {
    query.is_some_and(|q| q.split('&').any(|p| p.strip_prefix("v=") == Some(VERSION)))
}

/// Whether `res` gets an `ETag`: a full `200` answer of a known length, JSON or marked
/// [`Revalidate`], that has none, sets no cookie and may be stored. One that has its own, such
/// as a collection's version (see [`super::versioned`]), keeps it.
pub(super) fn taggable(res: &Response) -> bool {
    let headers = res.headers();
    if res.status() != StatusCode::OK
        || headers.contains_key(header::ETAG)
        || headers.contains_key(header::SET_COOKIE)
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers.contains_key(header::CONTENT_RANGE)
    {
        return false;
    }
    let no_store = headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.to_ascii_lowercase().contains("no-store"));
    if no_store || res.body().size_hint().exact().is_none() {
        return false;
    }
    res.extensions().get::<Revalidate>().is_some()
        || headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_json)
}

fn is_json(content_type: &str) -> bool {
    let kind = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    kind == "application/json" || kind.ends_with("+json")
}

/// `res` with a weak `ETag` of its body, or `304 Not Modified` when `if_none_match` has it.
async fn tag(if_none_match: &[String], res: Response) -> Response {
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return Response::new(Body::empty());
    };
    let hash = if bytes.len() > HASH_INLINE_BYTES {
        let body = bytes.clone();
        tokio::task::spawn_blocking(move || hash_of(&body))
            .await
            .unwrap_or_default()
    } else {
        hash_of(&bytes)
    };
    if hash.is_empty() {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let Ok(etag) = HeaderValue::from_str(&format!("W/\"{hash}\"")) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    parts.headers.insert(header::ETAG, etag);
    add_vary(&mut parts.headers);
    if !parts.headers.contains_key(header::CACHE_CONTROL) {
        parts.headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(REVALIDATE_PRIVATE),
        );
    }
    if if_none_match.iter().any(|list| matches(list, &hash)) {
        return not_modified(&parts.headers);
    }
    Response::from_parts(parts, Body::from(bytes))
}

/// The opaque tag of `body`: the first 128 bits of its SHA-256, in hex.
fn hash_of(body: &Bytes) -> String {
    Sha256::digest(body)[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether an `If-None-Match` value names the opaque tag `ours`, by the weak comparison: `*`,
/// or any tag in its list, weak (`W/"…"`) or strong.
pub(super) fn matches(list: &str, ours: &str) -> bool {
    let mut rest = list;
    loop {
        rest = rest.trim_start_matches(|c: char| c == ',' || c.is_ascii_whitespace());
        if rest.is_empty() {
            return false;
        }
        if rest.starts_with('*') {
            return true;
        }
        let tag = rest.strip_prefix("W/").unwrap_or(rest);
        let Some(tag) = tag.strip_prefix('"') else {
            return false;
        };
        let Some(end) = tag.find('"') else {
            return false;
        };
        if &tag[..end] == ours {
            return true;
        }
        rest = &tag[end + 1..];
    }
}

/// `304 Not Modified` with no body, and the validator and caching headers of the `200` it
/// stands for.
pub(super) fn not_modified(headers: &HeaderMap) -> Response {
    let mut res = Response::new(Body::empty());
    *res.status_mut() = StatusCode::NOT_MODIFIED;
    for name in [
        header::ETAG,
        header::VARY,
        header::CACHE_CONTROL,
        header::CONTENT_LOCATION,
        header::EXPIRES,
    ] {
        for value in headers.get_all(&name) {
            res.headers_mut().append(name.clone(), value.clone());
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_none_match_compares_weakly_across_lists_and_star_and_refuses_anything_else() {
        let ours = "0123abcd";
        for list in [
            "W/\"0123abcd\"",
            "\"0123abcd\"",
            "\"other\", W/\"0123abcd\"",
            "W/\"a,b\",\"0123abcd\"",
            "*",
        ] {
            assert!(matches(list, ours), "{list}");
        }
        for list in [
            "",
            "W/\"0123abc\"",
            "w/\"0123abcd\"",
            "0123abcd",
            "\"0123abcd",
            "\"other\", junk, \"0123abcd\"",
        ] {
            assert!(!matches(list, ours), "{list}");
        }
        assert!(is_current_version(Some(&format!("x=1&v={VERSION}"))));
        assert!(!is_current_version(Some("v=0.0.0")));
        assert!(!is_current_version(Some(&format!("v={VERSION}.1"))));
        assert!(!is_current_version(None));
    }
}
