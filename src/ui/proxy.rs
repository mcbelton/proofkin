//! Requests that came through a proxy, such as a Microsoft Dev Tunnel (issue #993).
//!
//! A request with a forwarding header (`Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host`,
//! `X-Real-IP`) is never this computer's own, whatever its `Host` says. A Dev Tunnel rewrites
//! `Host` and `Origin` to localhost by default, which would make a tab on another device look
//! like one here: a forwarded request whose `Host` isn't the one host it was forwarded for is
//! refused, with how to make the tunnel keep the headers. One whose `Host` is that host goes
//! on as any request at that host: only an allowed host, with its sign-in. Other agents'
//! endpoints (MCP, A2A, the agent card) refuse every forwarded request.

use std::sync::LazyLock;

use axum::Json;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::Shared;
use super::hosts::dev_tunnel_fix;

/// The headers a proxy adds to say it forwarded a request.
const FORWARDING: [&str; 4] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-real-ip",
];
/// Other agents' endpoints, which answer only at this computer's own addresses.
const INTEGRATIONS: [&str; 3] = ["/mcp", "/a2a", "/.well-known/agent-card.json"];
/// The feed names at most this many refused forwarded hosts.
const NOTED: usize = 32;

/// How a request reached the web UI.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Route {
    /// No forwarding header: as its `Host` says.
    Direct,
    /// Through a proxy that kept its `Host`: never this computer.
    Proxied,
    /// Through a proxy that rewrote its `Host`, or didn't say for which host: refused.
    Rewritten(Forwarded),
}

/// The host a refused request was forwarded for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Forwarded {
    For(String),
    NoHost,
    Disagree(Vec<String>),
}

/// Whether the request has any forwarding header.
pub(super) fn is_forwarded(headers: &HeaderMap) -> bool {
    FORWARDING.iter().any(|name| headers.contains_key(*name))
}

/// How a request with `headers`, whose `Host` is `host`, reached the web UI.
pub(super) fn route(headers: &HeaderMap, host: &str) -> Route {
    if !is_forwarded(headers) {
        return Route::Direct;
    }
    let mut hosts: Vec<String> = Vec::new();
    let mut add = |found: &str| {
        let found = found.trim().trim_matches('"').trim();
        if !found.is_empty() && !hosts.iter().any(|kept| kept.eq_ignore_ascii_case(found)) {
            hosts.push(found.to_owned());
        }
    };
    for value in headers.get_all("x-forwarded-host") {
        String::from_utf8_lossy(value.as_bytes())
            .split(',')
            .for_each(&mut add);
    }
    // RFC 7239: `Forwarded: for=…;host=…, for=…`.
    for value in headers.get_all("forwarded") {
        let value = String::from_utf8_lossy(value.as_bytes());
        for pair in value.split([',', ';']) {
            if let Some((name, found)) = pair.split_once('=')
                && name.trim().eq_ignore_ascii_case("host")
            {
                add(found);
            }
        }
    }
    match hosts.as_slice() {
        [] => Route::Rewritten(Forwarded::NoHost),
        [one] if one.eq_ignore_ascii_case(host) => Route::Proxied,
        [one] => Route::Rewritten(Forwarded::For(one.clone())),
        _ => Route::Rewritten(Forwarded::Disagree(hosts)),
    }
}

impl Forwarded {
    /// Why the request was refused, in one sentence.
    fn why(&self) -> &'static str {
        match self {
            Forwarded::For(_) => "This tunnel forwards the page as localhost.",
            Forwarded::NoHost => {
                "This tunnel forwards the page without saying which host it was opened at."
            }
            Forwarded::Disagree(_) => {
                "This tunnel forwards the page for several hosts that disagree."
            }
        }
    }

    /// The refusal with its fix, for the API.
    fn error(&self, port: u16) -> String {
        format!(
            "{} Run: {}, then reload.",
            self.why(),
            dev_tunnel_fix(&port.to_string())
        )
    }

    /// The feed's notice: the forwarded host, never the visitor's address.
    fn notice(&self, port: u16) -> String {
        let fix = dev_tunnel_fix(&port.to_string());
        let shown = |host: &str| -> String {
            host.chars()
                .filter(char::is_ascii_graphic)
                .take(100)
                .collect()
        };
        let what = match self {
            Forwarded::For(host) => format!(
                "a tab forwarded for {}: the tunnel rewrites its Host and Origin headers to \
                 localhost",
                shown(host)
            ),
            Forwarded::NoHost => "a request forwarded without saying which host it was opened \
                                  at (no X-Forwarded-Host or Forwarded host=)"
                .to_owned(),
            Forwarded::Disagree(hosts) => format!(
                "a request forwarded for hosts that disagree ({})",
                hosts
                    .iter()
                    .map(|host| shown(host))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        format!(
            "The web UI refused {what}, so it can't tell the tab from one on this computer. \
             Make the tunnel's port keep the headers, then reload the page: {fix}"
        )
    }

    /// Which notice this is, to say each once.
    fn key(&self) -> String {
        match self {
            Forwarded::For(host) => host.to_ascii_lowercase(),
            Forwarded::NoHost => String::new(),
            Forwarded::Disagree(hosts) => hosts.join(", ").to_ascii_lowercase(),
        }
    }
}

/// The answer to a forwarded request whose `Host` was rewritten (see [`Route::Rewritten`]) at
/// `path`: JSON for the API, a page for the web UI, and `forbidden host` for other agents'
/// endpoints. The feed says it once per forwarded host.
pub(super) fn refuse(s: &Shared, path: &str, forwarded: &Forwarded) -> Response {
    let port = s.port.load(std::sync::atomic::Ordering::Relaxed);
    let first = {
        let mut noted = s.proxy_refusals.lock().unwrap();
        noted.len() < NOTED && noted.insert(forwarded.key())
    };
    if first {
        s.system("warn", forwarded.notice(port));
    }
    if INTEGRATIONS.contains(&path) {
        return (StatusCode::FORBIDDEN, "forbidden host").into_response();
    }
    if path.starts_with("/api/") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": forwarded.error(port) })),
        )
            .into_response();
    }
    (
        StatusCode::FORBIDDEN,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (header::CONTENT_SECURITY_POLICY, PAGE_CSP.clone()),
        ],
        page(forwarded, port),
    )
        .into_response()
}

/// The refusal page's style: the web UI's tokens, in both themes.
const STYLE: &str = "\
:root{color-scheme:light dark;--bg:#f5f6f8;--surface:#ffffff;--surface-2:#f0f2f5;\
--border:#dde1e7;--text:#15181e;--muted:#586070;--warn:#9a5b00;\
--font:system-ui,-apple-system,\"Segoe UI\",Roboto,\"Helvetica Neue\",Arial,sans-serif;\
--mono:ui-monospace,\"Cascadia Code\",\"SF Mono\",Consolas,\"Liberation Mono\",monospace}\
@media (prefers-color-scheme:dark){:root{--bg:#0d1016;--surface:#151922;--surface-2:#1b202b;\
--border:#2a3140;--text:#e6e9ef;--muted:#9ba4b4;--warn:#fbbf24}}\
*{box-sizing:border-box}\
body{margin:0;padding:48px 16px;background:var(--bg);color:var(--text);\
font:14px/1.5 var(--font)}\
main{max-width:640px;margin:0 auto;padding:20px;background:var(--surface);\
border:1px solid var(--border);border-left:4px solid var(--warn);border-radius:10px}\
h1{margin:0 0 12px;font-size:16px}\
p{margin:0 0 12px}\
pre{margin:0 0 12px;padding:10px 12px;background:var(--surface-2);border-radius:6px;\
white-space:pre-wrap;overflow-wrap:anywhere;font:13px/1.5 var(--mono)}\
.muted{margin:0;color:var(--muted);font-size:12.5px}";

/// The page's Content-Security-Policy: nothing but its own style.
static PAGE_CSP: LazyLock<String> = LazyLock::new(|| {
    let hash = data_encoding::BASE64.encode(&Sha256::digest(STYLE.as_bytes()));
    format!(
        "default-src 'none'; style-src 'sha256-{hash}'; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'"
    )
});

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The web UI's refusal page: why, and the command that fixes it.
fn page(forwarded: &Forwarded, port: u16) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"color-scheme\" content=\"light dark\">\n\
         <title>Proofkin: this tunnel hides where the page is opened</title>\n\
         <style>{STYLE}</style>\n</head>\n<body>\n<main>\n<h1>{why}</h1>\n\
         <p>The agent tells a tab on its own computer from one on another device by the \
         address the tab opened. Through this tunnel every tab looks like one on the agent's \
         computer, so the web UI refuses it rather than skip the sign-in a tab on another \
         device needs.</p>\n\
         <p>On the agent's computer, make the tunnel's port keep the Host and Origin headers:</p>\n\
         <pre><code>{fix}</code></pre>\n\
         <p class=\"muted\">&lt;tunnel&gt; is the tunnel's name or ID (devtunnel list shows \
         it). Then reload this page.</p>\n</main>\n</body>\n</html>\n",
        why = escape(forwarded.why()),
        fix = escape(&dev_tunnel_fix(&port.to_string())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const TUNNEL: &str = "abc123-7499.usw2.devtunnels.ms";

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn a_forwarded_request_is_never_direct_and_is_refused_unless_its_host_is_the_forwarded_one() {
        // What a default Dev Tunnel forwards: Host and Origin rewritten to localhost.
        let tunnel = [
            ("origin", "http://localhost:7499"),
            ("x-forwarded-host", TUNNEL),
            ("x-forwarded-for", "203.0.113.7"),
            ("x-real-ip", "203.0.113.7"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-port", "443"),
            ("x-original-uri", "/headers?x=1"),
            ("x-request-id", "4f1c"),
        ];
        assert_eq!(
            route(&headers(&tunnel), "localhost:7499"),
            Route::Rewritten(Forwarded::For(TUNNEL.into()))
        );
        assert_eq!(
            route(&headers(&tunnel), "127.0.0.1:7499"),
            Route::Rewritten(Forwarded::For(TUNNEL.into()))
        );
        // Its Host kept: as any request at that host, never this computer.
        assert_eq!(
            route(&headers(&tunnel), &TUNNEL.to_ascii_uppercase()),
            Route::Proxied
        );
        let quoted = format!("for=203.0.113.7;proto=https;host=\"{TUNNEL}\"");
        assert_eq!(
            route(&headers(&[("forwarded", quoted.as_str())]), TUNNEL),
            Route::Proxied
        );
        assert_eq!(
            route(
                &headers(&[("x-forwarded-host", "localhost:7499")]),
                "localhost:7499"
            ),
            Route::Proxied
        );

        // A forwarding header without a forwarded host, or with hosts that disagree.
        for alone in [
            ("x-forwarded-for", "203.0.113.7"),
            ("x-real-ip", "203.0.113.7"),
            ("forwarded", "for=203.0.113.7;proto=https"),
            ("x-forwarded-host", " "),
        ] {
            assert_eq!(
                route(&headers(&[alone]), "localhost:7499"),
                Route::Rewritten(Forwarded::NoHost),
                "{alone:?}"
            );
        }
        let other = "evil.example";
        let both = format!("{TUNNEL}, {other}");
        let forwarded = format!("host={other}");
        for disagree in [
            headers(&[("x-forwarded-host", both.as_str())]),
            headers(&[("x-forwarded-host", TUNNEL), ("x-forwarded-host", other)]),
            headers(&[
                ("x-forwarded-host", TUNNEL),
                ("forwarded", forwarded.as_str()),
            ]),
        ] {
            assert_eq!(
                route(&disagree, TUNNEL),
                Route::Rewritten(Forwarded::Disagree(vec![TUNNEL.into(), other.into()]))
            );
        }

        // Without any: as the request says, as before.
        let plain = headers(&[("origin", "http://localhost:7499")]);
        assert_eq!(route(&plain, "localhost:7499"), Route::Direct);
        assert!(!is_forwarded(&plain));
    }

    #[test]
    fn the_refusal_says_how_to_make_the_tunnel_keep_its_headers_on_a_page_its_policy_styles() {
        let rewritten = Forwarded::For(TUNNEL.into());
        assert_eq!(
            rewritten.error(7499),
            "This tunnel forwards the page as localhost. Run: devtunnel port update <tunnel> \
             -p 7499 --host-header unchanged --origin-header unchanged, then reload."
        );
        let notice = rewritten.notice(7499);
        assert!(notice.contains(TUNNEL), "{notice}");
        assert!(notice.contains("--host-header unchanged --origin-header unchanged"));
        let page = page(&rewritten, 7499);
        assert!(page.contains("<h1>This tunnel forwards the page as localhost.</h1>"));
        assert!(page.contains(
            "devtunnel port update &lt;tunnel&gt; -p 7499 --host-header unchanged \
             --origin-header unchanged"
        ));
        // The page's one style is the one its policy lets in, and nothing else is.
        let style = page.split_once("<style>").unwrap().1;
        let style = style.split_once("</style>").unwrap().0;
        let hash = data_encoding::BASE64.encode(&Sha256::digest(style.as_bytes()));
        assert!(PAGE_CSP.contains(&format!("style-src 'sha256-{hash}'")));
        assert!(PAGE_CSP.starts_with("default-src 'none'"));
        assert!(!page.contains("style=") && !page.contains("<script"));
    }
}
