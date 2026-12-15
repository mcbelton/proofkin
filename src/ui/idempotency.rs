//! Requests that must not act twice (#2670). The page sends Approve, Merge and Send with an
//! `Idempotency-Key` header, the same for every retry of one press until one succeeds
//! (`busyButton` and `requestKey` in `ui/app/`). The first request with a key acts, and its
//! reply is kept: a retry with that key, to the same method and path, gets the same reply
//! without acting again, and one while the first still runs is refused (409). A request that
//! fails keeps nothing, so that its retry acts; one the page stops waiting for still acts, and
//! its reply is kept for the retry. The latest [`KEPT`] replies are kept, up to
//! [`KEPT_BYTES`], until a restart. A request without the header is let through as it is.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// The header of a request that must not act twice.
const HEADER: &str = "idempotency-key";
/// How many replies are kept at most.
const KEPT: usize = 256;
/// How many bytes of replies are kept at most.
const KEPT_BYTES: usize = 16 << 20;

/// A kept reply, answered again to a retry.
#[derive(Clone, Debug, PartialEq)]
struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Reply {
    fn response(self) -> Response {
        let mut response = Response::new(Body::from(self.body));
        *response.status_mut() = self.status;
        *response.headers_mut() = self.headers;
        response
    }
}

/// What a request's key finds (see [`Replies::claim`]).
#[derive(Debug, PartialEq)]
enum Claim {
    /// None had it: it is claimed, to act now.
    New,
    /// A request with it is acting now.
    Running,
    /// A request with it acted, and answered this.
    Done(Reply),
}

/// The keys of the requests lately made, each with its reply once it has one, oldest first.
type Kept = VecDeque<(String, Option<Reply>)>;

/// The requests lately made (see [`Kept`]).
#[derive(Clone, Default)]
pub(super) struct Replies(Arc<Mutex<Kept>>);

impl Replies {
    /// Claims key `id` (see [`Claim`]).
    fn claim(&self, id: &str) -> Claim {
        let mut kept = self.0.lock().unwrap();
        match kept.iter().find(|(key, _)| key == id) {
            Some((_, Some(reply))) => Claim::Done(reply.clone()),
            Some((_, None)) => Claim::Running,
            None => {
                kept.push_back((id.to_owned(), None));
                Claim::New
            }
        }
    }

    /// Request `id`, claimed, ended: with `reply` it acted, and a retry gets that reply; without
    /// one it failed, and a retry acts. Once more than [`KEPT`] replies or [`KEPT_BYTES`] are
    /// kept, the oldest go; a request still acting keeps its claim.
    fn ended(&self, id: &str, reply: Option<Reply>) {
        let mut kept = self.0.lock().unwrap();
        let Some(reply) = reply else {
            kept.retain(|(key, _)| key != id);
            return;
        };
        if let Some(entry) = kept.iter_mut().find(|(key, _)| key == id) {
            entry.1 = Some(reply);
        }
        let size = |kept: &Kept| -> usize {
            kept.iter()
                .filter_map(|(_, reply)| reply.as_ref())
                .map(|reply| reply.body.len())
                .sum()
        };
        while kept.len() > KEPT || size(&kept) > KEPT_BYTES {
            let Some(oldest) = kept.iter().position(|(_, reply)| reply.is_some()) else {
                break;
            };
            kept.remove(oldest);
        }
    }
}

/// A claimed key, let go when its request ends without a reply to keep, or is dropped as the
/// page stops waiting.
struct Claimed {
    replies: Replies,
    id: String,
    kept: bool,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        if !self.kept {
            self.replies.ended(&self.id, None);
        }
    }
}

/// Whether `key` is one: 1 to 64 letters, digits, - or _.
fn valid(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Makes a request that carries an `Idempotency-Key` act once (see the module's docs).
pub(super) async fn once(State(replies): State<Replies>, req: Request, next: Next) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD) {
        return next.run(req).await;
    }
    let Some(key) = req.headers().get(HEADER) else {
        return next.run(req).await;
    };
    let Some(key) = key.to_str().ok().filter(|key| valid(key)) else {
        return super::bad_request("An Idempotency-Key is 1 to 64 letters, digits, - or _.")
            .into_response();
    };
    let id = format!("{} {} {key}", req.method(), req.uri().path());
    match replies.claim(&id) {
        Claim::Done(reply) => return reply.response(),
        Claim::Running => {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "This is being done already: wait a moment, then try again."
                })),
            )
                .into_response();
        }
        Claim::New => {}
    }
    let claimed = Claimed {
        replies,
        id,
        kept: false,
    };
    // In a task of its own: a page that stops waiting doesn't cut the request short, and its
    // retry gets the reply.
    let acting = tokio::spawn(async move {
        let mut claimed = claimed;
        let response = next.run(req).await;
        if !response.status().is_success() {
            return response;
        }
        let (parts, body) = response.into_parts();
        let body = match axum::body::to_bytes(body, usize::MAX).await {
            Ok(body) => body,
            Err(e) => return super::internal(format!("reading the reply: {e}")).into_response(),
        };
        let reply = Reply {
            status: parts.status,
            headers: parts.headers,
            body,
        };
        claimed.replies.ended(&claimed.id, Some(reply.clone()));
        claimed.kept = true;
        reply.response()
    });
    match acting.await {
        Ok(response) => response,
        Err(e) => super::internal(format!("the request stopped: {e}")).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(body: &'static str) -> Reply {
        Reply {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: Bytes::from_static(body.as_bytes()),
        }
    }

    /// #2670: a key is claimed once: while its request acts a retry is told so, once it acted a
    /// retry gets its reply, and one that failed, or stopped unanswered, acts again. The oldest
    /// replies go first, never a request still acting.
    #[test]
    fn a_key_acts_once_and_a_retry_gets_its_reply() {
        let replies = Replies::default();
        assert_eq!(replies.claim("POST /api/approvals/1 a"), Claim::New);
        assert_eq!(replies.claim("POST /api/approvals/1 a"), Claim::Running);
        replies.ended("POST /api/approvals/1 a", Some(reply(r#"{"answered":1}"#)));
        assert_eq!(
            replies.claim("POST /api/approvals/1 a"),
            Claim::Done(reply(r#"{"answered":1}"#))
        );
        assert_eq!(
            replies.claim("POST /api/approvals/2 a"),
            Claim::New,
            "the same key to another path is another request"
        );

        assert_eq!(replies.claim("POST /api/pr/merge-anyway b"), Claim::New);
        replies.ended("POST /api/pr/merge-anyway b", None);
        assert_eq!(
            replies.claim("POST /api/pr/merge-anyway b"),
            Claim::New,
            "a failed request acts again"
        );
        drop(Claimed {
            replies: replies.clone(),
            id: "POST /api/pr/merge-anyway b".into(),
            kept: false,
        });
        assert_eq!(
            replies.claim("POST /api/pr/merge-anyway b"),
            Claim::New,
            "nor does one dropped unanswered"
        );

        for n in 0..KEPT {
            let id = format!("POST /api/chat n{n}");
            replies.claim(&id);
            replies.ended(&id, Some(reply("{}")));
        }
        assert_eq!(
            replies.claim("POST /api/approvals/1 a"),
            Claim::New,
            "only the latest are kept"
        );
        assert_eq!(
            replies.claim("POST /api/pr/merge-anyway b"),
            Claim::Running,
            "one acting keeps its claim"
        );
    }

    #[test]
    fn a_key_is_letters_digits_dashes_or_underscores() {
        assert!(valid("0f3a9c-Key_1"));
        assert!(valid(&"a".repeat(64)));
        assert!(!valid(""));
        assert!(!valid(&"a".repeat(65)));
        assert!(!valid("not one!"));
    }
}
