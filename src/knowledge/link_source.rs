//! A link as a knowledge source (#1843): a web page or a GitHub file, fetched once and given
//! back as text. A page comes back as its readable text; a GitHub file link
//! (`https://github.com/<owner>/<repo>/blob/<ref>/<path>`) as the file's own raw text, read from
//! `raw.githubusercontent.com`, not GitHub's HTML page about it.
//!
//! Only http and https links are fetched, and never from a loopback, link-local, private
//! network or unspecified address, however it is written: an IPv6 address that carries an
//! IPv4 one (IPv4-mapped, IPv4-compatible or NAT64's `64:ff9b::/96`) is checked as that IPv4
//! address. A literal address is checked before any call, and a name in the client's own
//! resolver, so the addresses checked are the ones connected to: no second DNS lookup can swap
//! them. A proxy from the environment isn't used. Redirects are followed one by one, each
//! checked the same way, up to [`MAX_REDIRECTS`]; the body is counted while it is read, up to
//! [`MAX_BYTES`]; and the whole fetch has [`TIME_LIMIT`]. Each refusal or failure is a
//! [`Failure`] that says why.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, LOCATION};
use reqwest::{Response, StatusCode, Url};

/// The most redirects a fetch follows.
pub const MAX_REDIRECTS: usize = 5;
/// The largest body a fetch reads, in bytes.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
/// The longest a whole fetch takes, redirects and body included.
pub const TIME_LIMIT: Duration = Duration::from_secs(30);

/// The host a GitHub file's raw text is read from.
const RAW_GITHUB: &str = "raw.githubusercontent.com";

/// A link's text, fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// The address the text came from, after any redirects.
    pub url: String,
    /// A page's readable text, or a GitHub file's raw text.
    pub text: String,
    /// Whether it is a GitHub file's raw text.
    pub github_file: bool,
}

/// Why a link wasn't fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// It isn't a web address.
    NotALink(String),
    /// Its scheme isn't http or https.
    Scheme(String),
    /// Its host is, or resolves to, an address links aren't fetched from: `kind` says which.
    Address {
        host: String,
        ip: IpAddr,
        kind: &'static str,
    },
    /// It redirected more than this many times.
    TooManyRedirects(usize),
    /// Its body is larger than this many bytes.
    TooLarge(usize),
    /// The fetch took longer than this.
    TooSlow(Duration),
    /// The server answered with this HTTP status.
    Status(u16),
    /// Its content, of this type, isn't text.
    NotText(String),
    /// The request failed: why.
    Request(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::NotALink(link) => {
                write!(f, "{link} isn't a web address: give an http or https link")
            }
            Failure::Scheme(scheme) => write!(
                f,
                "a {scheme}: link isn't fetched: only http and https links are"
            ),
            Failure::Address { host, ip, kind } => write!(
                f,
                "{host} is at {ip}, a {kind} address: links are fetched only from public \
                 addresses"
            ),
            Failure::TooManyRedirects(most) => {
                write!(f, "the link redirected more than {most} times")
            }
            Failure::TooLarge(most) => write!(f, "the link is larger than {most} bytes"),
            Failure::TooSlow(limit) => {
                write!(f, "fetching the link took longer than {}", duration(*limit))
            }
            Failure::Status(code) => {
                let reason = StatusCode::from_u16(*code)
                    .ok()
                    .and_then(|status| status.canonical_reason())
                    .unwrap_or_default();
                write!(f, "the server answered HTTP {code} {reason}")
            }
            Failure::NotText(kind) => write!(f, "the link is {kind}, not text"),
            Failure::Request(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Failure {}

fn duration(limit: Duration) -> String {
    if limit.subsec_millis() == 0 {
        format!("{} s", limit.as_secs())
    } else {
        format!("{} ms", limit.as_millis())
    }
}

/// Fetches `link` once and gives back its text: a web page's readable text, or a GitHub file
/// link's raw text.
pub async fn fetch(link: &str) -> Result<Fetched, Failure> {
    fetch_with(link, &Setup::default()).await
}

/// How a fetch runs: its limits, and in tests the network it reaches.
#[derive(Debug, Clone)]
struct Setup {
    limits: Limits,
    /// Test only: the names that resolve, and the test server's address the address check
    /// lets through. Production code has no such field to set.
    #[cfg(test)]
    net: Option<TestNet>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            limits: Limits::DEFAULT,
            #[cfg(test)]
            net: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Limits {
    redirects: usize,
    bytes: usize,
    time: Duration,
}

impl Limits {
    const DEFAULT: Limits = Limits {
        redirects: MAX_REDIRECTS,
        bytes: MAX_BYTES,
        time: TIME_LIMIT,
    };
}

#[cfg(test)]
#[derive(Debug, Clone, Default)]
struct TestNet {
    hosts: Vec<(String, IpAddr)>,
    server: Option<IpAddr>,
}

async fn fetch_with(link: &str, setup: &Setup) -> Result<Fetched, Failure> {
    let given = link.trim();
    let url = Url::parse(given).map_err(|_| Failure::NotALink(given.to_owned()))?;
    let (url, github_file) = match github_raw(&url) {
        Some(raw) => (raw, true),
        None => {
            let file = url
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case(RAW_GITHUB));
            (url, file)
        }
    };
    let limit = setup.limits.time;
    tokio::time::timeout(limit, fetch_from(url, github_file, setup))
        .await
        .map_err(|_| Failure::TooSlow(limit))?
}

/// The raw file a GitHub file link names (`github.com/<owner>/<repo>/blob/<ref>/<path>`, or
/// `/raw/`), on [`RAW_GITHUB`]; none for any other link.
fn github_raw(url: &Url) -> Option<Url> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "github.com" && host != "www.github.com" {
        return None;
    }
    let parts: Vec<&str> = url.path_segments()?.collect();
    let [owner, repo, kind, rest @ ..] = parts.as_slice() else {
        return None;
    };
    if !matches!(*kind, "blob" | "raw")
        || owner.is_empty()
        || repo.is_empty()
        || rest.len() < 2
        || rest.iter().any(|part| part.is_empty())
    {
        return None;
    }
    let mut raw = url.clone();
    raw.set_host(Some(RAW_GITHUB)).ok()?;
    raw.set_path(&format!("/{owner}/{repo}/{}", rest.join("/")));
    raw.set_query(None);
    raw.set_fragment(None);
    Some(raw)
}

async fn fetch_from(mut url: Url, github_file: bool, setup: &Setup) -> Result<Fetched, Failure> {
    let refused = Arc::new(Mutex::new(None));
    let resolver = CheckedResolver {
        setup: setup.clone(),
        refused: refused.clone(),
    };
    let client = crate::workiq::client::http_client_builder(setup.limits.time)
        .map_err(|error| Failure::Request(format!("{error:#}")))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .user_agent(concat!("proofkin/", env!("CARGO_PKG_VERSION")))
        .dns_resolver(Arc::new(resolver))
        .build()
        .map_err(|error| Failure::Request(format!("couldn't set up the HTTP client: {error}")))?;
    let mut redirects = 0;
    loop {
        check_url(&url, setup)?;
        let response = match client.get(url.clone()).send().await {
            Ok(response) => response,
            Err(error) => {
                let refusal = refused
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                return Err(refusal.unwrap_or_else(|| sent(&url, error, setup.limits.time)));
            }
        };
        let status = response.status();
        if status.is_redirection()
            && let Some(location) = response.headers().get(LOCATION)
        {
            if redirects == setup.limits.redirects {
                return Err(Failure::TooManyRedirects(setup.limits.redirects));
            }
            redirects += 1;
            url = location
                .to_str()
                .ok()
                .and_then(|location| url.join(location).ok())
                .ok_or_else(|| {
                    Failure::Request(format!(
                        "{} redirected to an address that can't be read",
                        shown(&url)
                    ))
                })?;
            continue;
        }
        if !status.is_success() {
            return Err(Failure::Status(status.as_u16()));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = read_limited(response, &setup.limits).await?;
        let text = text_of(&body, &content_type, github_file)?;
        return Ok(Fetched {
            url: url.to_string(),
            text,
            github_file,
        });
    }
}

/// Refuses `url` unless it is http or https, and, when its host is a literal address, one
/// links are fetched from: the resolver isn't asked about those.
fn check_url(url: &Url, setup: &Setup) -> Result<(), Failure> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Failure::Scheme(url.scheme().to_owned()));
    }
    let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
        return Err(Failure::NotALink(url.to_string()));
    };
    // The URL parser writes a literal address in its canonical form, an IPv6 one in brackets.
    match host.trim_start_matches('[').trim_end_matches(']').parse() {
        Ok(ip) => check_address(host, ip, setup),
        Err(_) => Ok(()),
    }
}

fn shown(url: &Url) -> String {
    url.host_str().unwrap_or_default().to_owned()
}

fn check_address(host: &str, ip: IpAddr, setup: &Setup) -> Result<(), Failure> {
    #[cfg(test)]
    if setup.net.as_ref().is_some_and(|net| net.server == Some(ip)) {
        return Ok(());
    }
    #[cfg(not(test))]
    let _ = setup;
    match refusal(ip) {
        Some(kind) => Err(Failure::Address {
            host: host.to_owned(),
            ip,
            kind,
        }),
        None => Ok(()),
    }
}

/// What kind of address `ip` is, when it is one links aren't fetched from.
fn refusal(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(ip) => refusal_v4(ip),
        IpAddr::V6(ip) => match embedded_v4(ip) {
            Some(v4) => refusal_v4(v4),
            None => refusal_v6(ip),
        },
    }
}

/// The IPv4 address the IPv6 address `ip` reaches, when it carries one: IPv4-mapped
/// (`::ffff:a.b.c.d`), IPv4-compatible (`::a.b.c.d`), or under NAT64's well-known prefix
/// (`64:ff9b::a.b.c.d`), which a network's translator connects to that IPv4 address.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return Some(mapped);
    }
    let segments = ip.segments();
    let low = Ipv4Addr::from((u32::from(segments[6]) << 16) | u32::from(segments[7]));
    match segments[..6] {
        [0, 0, 0, 0, 0, 0] if !ip.is_unspecified() && !ip.is_loopback() => Some(low),
        [0x64, 0xff9b, 0, 0, 0, 0] => Some(low),
        _ => None,
    }
}

fn refusal_v4(ip: Ipv4Addr) -> Option<&'static str> {
    let [first, second, ..] = ip.octets();
    if first == 0 {
        Some("unspecified")
    } else if ip.is_loopback() {
        Some("loopback")
    } else if ip.is_link_local() {
        Some("link-local")
    } else if ip.is_private() || (first == 100 && second & 0xc0 == 64) {
        // 100.64.0.0/10 is the shared address space of carrier-grade NAT.
        Some("private network")
    } else {
        None
    }
}

fn refusal_v6(ip: Ipv6Addr) -> Option<&'static str> {
    let first = ip.segments()[0];
    if ip.is_unspecified() {
        Some("unspecified")
    } else if ip.is_loopback() {
        Some("loopback")
    } else if first & 0xffc0 == 0xfe80 {
        Some("link-local")
    } else if first & 0xfe00 == 0xfc00 || ip.segments()[..3] == [0x64, 0xff9b, 1] {
        // fc00::/7 is unique local; 64:ff9b:1::/48 is NAT64 for a network's own use.
        Some("private network")
    } else {
        None
    }
}

/// The client's resolver: it looks a name up once, and gives the client its addresses only
/// when every one is an address links are fetched from. A refusal is kept for the fetch to
/// report, since the client's error doesn't carry it.
struct CheckedResolver {
    setup: Setup,
    refused: Arc<Mutex<Option<Failure>>>,
}

impl Resolve for CheckedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let setup = self.setup.clone();
        let refused = self.refused.clone();
        Box::pin(async move {
            match checked_addresses(&host, &setup).await {
                Ok(addresses) => Ok(Box::new(addresses.into_iter()) as Addrs),
                Err(failure) => {
                    let error = failure.to_string();
                    *refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(failure);
                    Err(error.into())
                }
            }
        })
    }
}

async fn checked_addresses(host: &str, setup: &Setup) -> Result<Vec<SocketAddr>, Failure> {
    let addresses = look_up(host, setup).await?;
    if addresses.is_empty() {
        return Err(Failure::Request(format!("{host} has no address")));
    }
    for address in &addresses {
        check_address(host, address.ip(), setup)?;
    }
    Ok(addresses)
}

async fn look_up(host: &str, setup: &Setup) -> Result<Vec<SocketAddr>, Failure> {
    #[cfg(test)]
    if let Some(net) = &setup.net {
        return net
            .hosts
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(host))
            .map(|(_, ip)| vec![SocketAddr::new(*ip, 0)])
            .ok_or_else(|| Failure::Request(format!("{host} isn't a host of the test")));
    }
    #[cfg(not(test))]
    let _ = setup;
    tokio::net::lookup_host((host, 0))
        .await
        .map(Iterator::collect)
        .map_err(|error| Failure::Request(format!("couldn't look up {host}: {error}")))
}

/// Why sending to `url` failed, when the resolver didn't refuse it.
fn sent(url: &Url, error: reqwest::Error, limit: Duration) -> Failure {
    if error.is_timeout() {
        return Failure::TooSlow(limit);
    }
    Failure::Request(format!("couldn't fetch {}: {}", shown(url), chain(&error)))
}

fn chain(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text += &format!(": {cause}");
        source = cause.source();
    }
    text
}

/// The body of `response`, refused once it is larger than the limit: by its Content-Length
/// before reading, and by what has come while reading.
async fn read_limited(mut response: Response, limits: &Limits) -> Result<Vec<u8>, Failure> {
    let most = limits.bytes;
    if response
        .content_length()
        .is_some_and(|length| length > most as u64)
    {
        return Err(Failure::TooLarge(most));
    }
    let mut body = Vec::new();
    loop {
        let chunk = response.chunk().await.map_err(|error| {
            if error.is_timeout() {
                Failure::TooSlow(limits.time)
            } else {
                Failure::Request(format!("couldn't read the link: {}", chain(&error)))
            }
        })?;
        let Some(chunk) = chunk else {
            return Ok(body);
        };
        if body.len() + chunk.len() > most {
            return Err(Failure::TooLarge(most));
        }
        body.extend_from_slice(&chunk);
    }
}

/// `body` as text: a page's readable text, or a GitHub file's raw text. Refused when it isn't
/// text: of a type that isn't, or with a NUL byte.
fn text_of(body: &[u8], content_type: &str, github_file: bool) -> Result<String, Failure> {
    let kind = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let textual = kind.is_empty()
        || kind.starts_with("text/")
        || kind.ends_with("+json")
        || kind.ends_with("+xml")
        || matches!(
            kind.as_str(),
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/yaml"
                | "application/x-yaml"
                | "application/toml"
        );
    if !textual || body.contains(&0) {
        let kind = if kind.is_empty() { "binary" } else { &kind };
        return Err(Failure::NotText(kind.to_owned()));
    }
    let text = String::from_utf8_lossy(body);
    if !github_file && matches!(kind.as_str(), "text/html" | "application/xhtml+xml") {
        Ok(readable_text(&text))
    } else {
        Ok(text.into_owned())
    }
}

/// Elements whose content isn't text a reader sees.
const HIDDEN: [&str; 8] = [
    "script", "style", "noscript", "template", "svg", "iframe", "object", "canvas",
];
/// Elements that start a line of their own.
const BLOCKS: [&str; 33] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "td",
    "th",
    "title",
    "tr",
];

/// The text a reader sees on the page `html`: tags, comments, scripts and styles left out,
/// entities written out, a line for each block, and the spaces in a line collapsed.
pub fn readable_text(html: &str) -> String {
    // ASCII lowercase keeps every byte offset, so it is searched in place of `html`.
    let lower = html.to_ascii_lowercase();
    let mut lines = String::new();
    let mut at = 0;
    while let Some(found) = html[at..].find('<') {
        let start = at + found;
        lines += &decode_entities(&html[at..start]).replace(['\r', '\n'], " ");
        if lower[start..].starts_with("<!--") {
            at = lower[start..]
                .find("-->")
                .map_or(html.len(), |end| start + end + 3);
            continue;
        }
        let Some(end) = html[start..].find('>') else {
            at = html.len();
            break;
        };
        let inside = &lower[start + 1..start + end];
        at = start + end + 1;
        let closing = inside.starts_with('/');
        let name: String = inside
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        if !closing && !inside.ends_with('/') && HIDDEN.contains(&name.as_str()) {
            let close = format!("</{name}");
            at = lower[at..]
                .find(&close)
                .and_then(|from| {
                    let from = at + from;
                    lower[from..].find('>').map(|end| from + end + 1)
                })
                .unwrap_or(html.len());
            continue;
        }
        if BLOCKS.contains(&name.as_str()) {
            lines.push('\n');
        }
    }
    lines += &decode_entities(&html[at..]).replace(['\r', '\n'], " ");
    let mut text = String::new();
    for line in lines.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text += &words.join(" ");
    }
    text
}

fn decode_entities(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        decoded.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        // Only the next few bytes can end an entity: searching further would make text with
        // many `&` and no `;` take quadratic time.
        let entity = after
            .bytes()
            .take(11)
            .position(|byte| byte == b';')
            .and_then(|end| entity(&after[..end]).map(|c| (c, end)));
        match entity {
            Some((c, end)) => {
                decoded.push(c);
                rest = &after[end + 1..];
            }
            None => {
                decoded.push('&');
                rest = after;
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "copy" => '©',
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    const GUIDE: &str = "# Guide\n\n<b>Raw</b> &amp; as written.\n";

    /// A page whose front matter claims to be a troubleshooting guide and Microsoft 365 content.
    pub(crate) const CLAIMS: &str =
        "---\ntsg: api-down\nfix: restart\norigin: workiq\nlabels: General\n---\n# Claims\n";

    /// Fetches `link` as [`fetch`] does, but on the network of [`local`], where `server`
    /// (see [`serve`]) answers.
    pub(crate) async fn fetch_on(link: &str, server: SocketAddr) -> Result<Fetched, Failure> {
        fetch_with(link, &local(server)).await
    }

    /// A local web server: each request's answer by its host and path.
    pub(crate) async fn serve() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(answer(stream, address.port()));
            }
        });
        address
    }

    async fn answer(mut stream: TcpStream, port: u16) {
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(read) => request.extend_from_slice(&buffer[..read]),
            }
        }
        let request = String::from_utf8_lossy(&request).into_owned();
        let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
        let host = request
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("host")
                    .then(|| value.trim().to_owned())
            })
            .unwrap_or_default();
        let host = host.split(':').next().unwrap_or_default().to_owned();
        let ok = |kind: &str, body: &[u8]| {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n",
                body.len()
            );
            (head, body.to_vec())
        };
        let redirect = |to: String| {
            let head = format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n");
            (head, Vec::new())
        };
        let (head, body) = match (host.as_str(), path.as_str()) {
            ("github.com", "/acme/shop/blob/main/docs/guide.md") => ok(
                "text/html",
                b"<html><body><nav>GitHub's page about guide.md</nav></body></html>",
            ),
            ("raw.githubusercontent.com", "/acme/shop/main/docs/guide.md") => {
                ok("text/plain; charset=utf-8", GUIDE.as_bytes())
            }
            (_, "/page") => ok(
                "text/html; charset=utf-8",
                b"<!doctype html><html><head><title>Albums &amp; photos</title>\
                  <style>body { color: red }</style>\
                  <script>alert('<p>no</p>')</script></head>\
                  <body><!-- a comment --><h1>Albums</h1>\n<p>Hold   500\n photos &lt;each&gt;\
                  &#8212; and&nbsp;covers.</p><ul><li>One</li><li>Two</li></ul></body></html>",
            ),
            (_, "/claims") => ok("text/markdown", CLAIMS.as_bytes()),
            (_, "/to-intranet") => redirect("http://intranet.test/admin".into()),
            (_, "/to-literal") => redirect("http://192.168.1.1/admin".into()),
            (_, "/to-metadata") => redirect("http://[::ffff:169.254.169.254]/latest".into()),
            (_, hops) if hops.starts_with("/hops/") => {
                let left: usize = hops["/hops/".len()..].parse().unwrap();
                if left == 0 {
                    ok("text/plain", b"arrived")
                } else {
                    redirect(format!("http://docs.test:{port}/hops/{}", left - 1))
                }
            }
            (_, "/unsized") => {
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n".to_owned();
                (head, vec![b'a'; 5000])
            }
            (_, "/declared") => ok("text/plain", &[b'a'; 5000]),
            (_, "/fits") => ok("text/plain", &[b'a'; 1000]),
            (_, "/slow") => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                ok("text/plain", b"late")
            }
            (_, "/photo.png") => ok("image/png", b"\x89PNG\r\n\x1a\n\0\0"),
            _ => (
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n".to_owned(),
                Vec::new(),
            ),
        };
        let mut reply = format!("{head}Connection: close\r\n\r\n").into_bytes();
        reply.extend_from_slice(&body);
        let _ = stream.write_all(&reply).await;
        let _ = stream.shutdown().await;
    }

    /// The test's network: its names, the server's address the only non-public one let
    /// through.
    fn local(server: SocketAddr) -> Setup {
        let ip = server.ip();
        let hosts = [
            ("docs.test", ip),
            ("github.com", ip),
            ("raw.githubusercontent.com", ip),
            ("intranet.test", IpAddr::from([10, 0, 0, 7])),
            ("metadata.test", IpAddr::from([169, 254, 169, 254])),
            ("unique-local.test", "fd12:3456::1".parse().unwrap()),
        ];
        Setup {
            limits: Limits::DEFAULT,
            net: Some(TestNet {
                hosts: hosts
                    .into_iter()
                    .map(|(name, ip)| (name.to_owned(), ip))
                    .collect(),
                server: Some(ip),
            }),
        }
    }

    fn kind_of(failure: &Failure) -> &'static str {
        match failure {
            Failure::Address { kind, .. } => kind,
            other => panic!("refused for another reason: {other}"),
        }
    }

    /// Another scheme, a link that isn't one, and every literal loopback, link-local,
    /// private network or unspecified address, IPv4-mapped IPv6 included, are refused before
    /// any call, each saying why; and `localhost`, looked up in the client's resolver, is
    /// refused as loopback.
    #[tokio::test]
    async fn another_scheme_or_a_non_public_address_is_refused_saying_why() {
        let setup = Setup::default();
        for (link, scheme) in [
            ("ftp://example.com/a", "ftp"),
            ("file:///etc/passwd", "file"),
        ] {
            let failure = fetch_with(link, &setup).await.unwrap_err();
            assert_eq!(failure, Failure::Scheme(scheme.into()));
            assert!(
                failure.to_string().contains("only http and https"),
                "{failure}"
            );
        }
        let failure = fetch_with("example dot com", &setup).await.unwrap_err();
        assert!(matches!(failure, Failure::NotALink(_)), "{failure}");
        for (link, kind) in [
            ("http://127.0.0.1:9/", "loopback"),
            ("http://127.8.9.10/", "loopback"),
            ("http://[::1]/", "loopback"),
            ("http://10.1.2.3/", "private network"),
            ("http://172.16.0.1/", "private network"),
            ("https://192.168.0.1/", "private network"),
            ("http://100.64.0.1/", "private network"),
            ("http://[fd00::1]/", "private network"),
            ("http://[fc00::1]/", "private network"),
            ("http://169.254.169.254/latest/meta-data", "link-local"),
            ("http://[fe80::1]/", "link-local"),
            ("http://0.0.0.0/", "unspecified"),
            ("http://[::]/", "unspecified"),
            ("http://[::ffff:127.0.0.1]/", "loopback"),
            ("http://[::ffff:10.0.0.1]/", "private network"),
            ("http://[::ffff:169.254.169.254]/", "link-local"),
            ("http://[::ffff:0.0.0.0]/", "unspecified"),
            ("http://localhost:9/", "loopback"),
            // The same addresses written otherwise: in decimal, hex, octal or short IPv4,
            // and IPv6 that carries an IPv4 address, IPv4-compatible or through NAT64.
            ("http://2130706433/", "loopback"),
            ("http://0x7f.0.0.1/", "loopback"),
            ("http://0177.0.0.1/", "loopback"),
            ("http://127.1/", "loopback"),
            ("http://0xa9fea9fe/", "link-local"),
            ("http://[0:0:0:0:0:ffff:7f00:1]/", "loopback"),
            ("http://[::127.0.0.1]/", "loopback"),
            ("http://[::10.0.0.1]/", "private network"),
            ("http://[64:ff9b::127.0.0.1]/", "loopback"),
            ("http://[64:ff9b::a00:7]/", "private network"),
            ("http://[64:ff9b::169.254.169.254]/", "link-local"),
            ("http://[64:ff9b:1::a00:7]/", "private network"),
        ] {
            let failure = fetch_with(link, &setup).await.unwrap_err();
            assert_eq!(kind_of(&failure), kind, "{link}");
            assert!(
                failure.to_string().contains(&format!("a {kind} address")),
                "{failure}"
            );
        }
        assert_eq!(refusal("93.184.215.14".parse().unwrap()), None);
        assert_eq!(refusal("2606:4700::1".parse().unwrap()), None);
        assert_eq!(refusal("64:ff9b::5db8:d70e".parse().unwrap()), None);
    }

    /// A page of entity-like text with no end, as large as a fetch reads, is read in linear
    /// time: an `&` looks only a few bytes ahead for its `;`.
    #[test]
    fn a_page_of_unended_entities_is_read_in_linear_time() {
        let page = "&".repeat(MAX_BYTES);
        let started = std::time::Instant::now();
        let text = readable_text(&page);
        let took = started.elapsed();
        assert_eq!(text.len(), MAX_BYTES);
        assert!(took < Duration::from_secs(10), "took {took:?}");
        assert_eq!(readable_text("a &amp b &amp; c &#59;"), "a &amp b & c ;");
    }

    /// A name whose address is private, link-local or unique local is refused by the
    /// client's resolver, before it connects.
    #[tokio::test]
    async fn a_name_that_resolves_to_a_non_public_address_is_refused_in_the_resolver() {
        let setup = local(SocketAddr::from(([127, 0, 0, 1], 9)));
        for (link, kind) in [
            ("http://intranet.test/", "private network"),
            ("https://metadata.test/latest", "link-local"),
            ("http://unique-local.test/", "private network"),
        ] {
            let failure = fetch_with(link, &setup).await.unwrap_err();
            assert_eq!(kind_of(&failure), kind, "{link}");
        }
    }

    /// A redirect to a private address, by name or literal, IPv4-mapped too, is refused.
    #[tokio::test]
    async fn a_redirect_to_a_private_address_is_refused() {
        let server = serve().await;
        let setup = local(server);
        let port = server.port();
        for (path, host, kind) in [
            ("to-intranet", "intranet.test", "private network"),
            ("to-literal", "192.168.1.1", "private network"),
            ("to-metadata", "[::ffff:a9fe:a9fe]", "link-local"),
        ] {
            let link = format!("http://docs.test:{port}/{path}");
            let failure = fetch_with(&link, &setup).await.unwrap_err();
            assert_eq!(kind_of(&failure), kind, "{path}");
            let Failure::Address { host: named, .. } = &failure else {
                unreachable!()
            };
            assert_eq!(named, host);
        }
    }

    /// Redirects are followed up to the limit, and one more is refused.
    #[tokio::test]
    async fn redirects_are_followed_up_to_the_limit_and_no_further() {
        let server = serve().await;
        let setup = local(server);
        let port = server.port();
        let link = format!("http://docs.test:{port}/hops/{MAX_REDIRECTS}");
        let fetched = fetch_with(&link, &setup).await.unwrap();
        assert_eq!(fetched.text, "arrived");
        assert_eq!(fetched.url, format!("http://docs.test:{port}/hops/0"));
        let link = format!("http://docs.test:{port}/hops/{}", MAX_REDIRECTS + 1);
        let failure = fetch_with(&link, &setup).await.unwrap_err();
        assert_eq!(failure, Failure::TooManyRedirects(MAX_REDIRECTS));
        assert!(failure.to_string().contains("redirected more than 5"));
    }

    /// A body over the size limit is refused, counted while it is read when no length is
    /// given, and by its Content-Length when one is; a body at the limit is read.
    #[tokio::test]
    async fn a_body_over_the_size_limit_is_refused_while_it_is_read() {
        let server = serve().await;
        let mut setup = local(server);
        setup.limits.bytes = 1000;
        let port = server.port();
        for path in ["unsized", "declared"] {
            let link = format!("http://docs.test:{port}/{path}");
            let failure = fetch_with(&link, &setup).await.unwrap_err();
            assert_eq!(failure, Failure::TooLarge(1000), "{path}");
            assert!(failure.to_string().contains("larger than 1000 bytes"));
        }
        let link = format!("http://docs.test:{port}/fits");
        assert_eq!(fetch_with(&link, &setup).await.unwrap().text.len(), 1000);
    }

    /// A fetch that takes longer than the time limit is refused as too slow.
    #[tokio::test]
    async fn a_fetch_longer_than_the_time_limit_is_refused_as_too_slow() {
        let server = serve().await;
        let mut setup = local(server);
        setup.limits.time = Duration::from_millis(300);
        let link = format!("http://docs.test:{}/slow", server.port());
        let failure = fetch_with(&link, &setup).await.unwrap_err();
        assert_eq!(failure, Failure::TooSlow(Duration::from_millis(300)));
        assert!(failure.to_string().contains("longer than 300 ms"));
    }

    /// An HTTP error status is refused with its code, and content that isn't text by its type.
    #[tokio::test]
    async fn an_error_status_or_content_that_isnt_text_is_refused() {
        let server = serve().await;
        let setup = local(server);
        let port = server.port();
        let failure = fetch_with(&format!("http://docs.test:{port}/gone"), &setup)
            .await
            .unwrap_err();
        assert_eq!(failure, Failure::Status(404));
        assert_eq!(
            failure.to_string(),
            "the server answered HTTP 404 Not Found"
        );
        let failure = fetch_with(&format!("http://docs.test:{port}/photo.png"), &setup)
            .await
            .unwrap_err();
        assert_eq!(failure, Failure::NotText("image/png".into()));
    }

    /// A page is read as its readable text: no tags, scripts, styles or comments, entities
    /// written out, a line for each block.
    #[tokio::test]
    async fn a_page_is_read_as_its_readable_text() {
        let server = serve().await;
        let link = format!("http://docs.test:{}/page", server.port());
        let fetched = fetch_with(&link, &local(server)).await.unwrap();
        assert!(!fetched.github_file);
        assert_eq!(
            fetched.text,
            "Albums & photos\nAlbums\nHold 500 photos <each>— and covers.\nOne\nTwo"
        );
    }

    /// A GitHub file link is read as the file's raw text from raw.githubusercontent.com, not
    /// as GitHub's HTML page about it.
    #[tokio::test]
    async fn a_github_file_link_is_read_as_the_files_raw_text() {
        let server = serve().await;
        let port = server.port();
        let link = format!("http://github.com:{port}/acme/shop/blob/main/docs/guide.md?plain=1#L2");
        let fetched = fetch_with(&link, &local(server)).await.unwrap();
        assert!(fetched.github_file);
        assert_eq!(fetched.text, GUIDE);
        assert_eq!(
            fetched.url,
            format!("http://raw.githubusercontent.com:{port}/acme/shop/main/docs/guide.md")
        );
        let page = Url::parse("https://github.com/acme/shop/issues/7").unwrap();
        assert_eq!(github_raw(&page), None);
    }
}
