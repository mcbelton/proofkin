//! Links attached to a message (#1840): an issue, pull request or file of a GitHub repository
//! this profile links, read with the profile's own GitHub account into the text a model gets
//! as external content (see [`super::AttachedText`]). No other repository or address is read:
//! a link is refused before any call unless it names a repository the profile links, on the
//! host of its account.

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::Value;

use super::{AttachedText, Source};
use crate::github::{Repo, RepoStore};
use crate::profile::Profile;

/// The most comments of an issue or pull request a link's text carries, the first ones.
const MAX_COMMENTS: usize = 30;
/// The largest file a link reads, in bytes.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// What a link may be, in words.
const LINKS: &str = "a link is to an issue, pull request or file of a GitHub repository this \
                     agent links, such as https://github.com/acme/shop/issues/7, \
                     https://github.com/acme/shop/pull/8 or \
                     https://github.com/acme/shop/blob/main/README.md";

/// What a link names in its repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Issue(u64),
    PullRequest(u64),
    /// A file at a branch, tag or commit.
    File {
        at: String,
        path: String,
    },
}

/// A link to an issue, pull request or file of a GitHub repository, as it parses: before it is
/// known to be one the profile links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Lowercase.
    pub host: String,
    /// `owner/name`.
    pub slug: String,
    pub item: Item,
}

impl Link {
    /// The link `url` is: `https://<host>/<owner>/<repo>/issues/<n>`, `.../pull/<n>` (and any
    /// tab of it, such as `/files`), or `.../blob/<branch, tag or commit>/<path>`; a query or
    /// fragment is left out. Refused, saying what a link may be, for anything else, an address
    /// with credentials or a port included.
    pub fn parse(url: &str) -> Result<Self> {
        let given = url.trim();
        let refuse = || anyhow!("{given} isn't a link Proofkin reads: {LINKS}");
        // URL parsers disagree on these, so the link could name another host elsewhere.
        if given.contains(|c: char| c == '\\' || c.is_whitespace() || c.is_control()) {
            return Err(refuse());
        }
        let parsed = reqwest::Url::parse(given).map_err(|_| refuse())?;
        if parsed.scheme() != "https"
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.port().is_some()
        {
            return Err(refuse());
        }
        let host = parsed.host_str().ok_or_else(refuse)?.to_ascii_lowercase();
        let parts: Vec<&str> = parsed
            .path_segments()
            .ok_or_else(refuse)?
            .filter(|part| !part.is_empty())
            .collect();
        let [owner, repo, kind, rest @ ..] = parts.as_slice() else {
            return Err(refuse());
        };
        let slug = format!("{owner}/{repo}");
        if !crate::github::valid_repo_slug(&slug) {
            return Err(refuse());
        }
        let item = match (*kind, rest) {
            ("issues", [n]) => Item::Issue(positive(n).ok_or_else(refuse)?),
            ("pull", [n, ..]) => Item::PullRequest(positive(n).ok_or_else(refuse)?),
            ("blob", [at, path @ ..]) if !path.is_empty() => {
                let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
                if !at.chars().all(plain) {
                    return Err(refuse());
                }
                Item::File {
                    at: (*at).to_owned(),
                    path: path.join("/"),
                }
            }
            _ => return Err(refuse()),
        };
        Ok(Self { host, slug, item })
    }

    /// How an attachment names it: `github.com/acme/shop/issues/7`.
    pub fn name(&self) -> String {
        let what = match &self.item {
            Item::Issue(number) => format!("issues/{number}"),
            Item::PullRequest(number) => format!("pull/{number}"),
            Item::File { at, path } => format!("blob/{at}/{path}"),
        };
        format!("{}/{}/{what}", self.host, self.slug)
    }

    /// The repository of `linked` (the profile's linked repositories) it is in: none when the
    /// profile links none of that name on that host.
    pub fn linked<'a>(&self, linked: &'a [Repo]) -> Option<&'a Repo> {
        linked.iter().find(|repo| {
            repo.host.eq_ignore_ascii_case(&self.host) && repo.slug.eq_ignore_ascii_case(&self.slug)
        })
    }
}

/// The number `text` is, if it is a positive one, as an issue's or pull request's.
fn positive(text: &str) -> Option<u64> {
    text.parse::<u64>().ok().filter(|n| *n > 0)
}

/// What reads GitHub for a link, with the profile's own account (a fake in tests).
#[async_trait]
pub trait Reader: Send + Sync {
    /// GitHub's JSON answer to `GET endpoint` (a REST path such as `repos/acme/shop/issues/7`).
    async fn get(&self, endpoint: &str) -> Result<Value>;
}

#[async_trait]
impl Reader for crate::tracker::GhApi {
    async fn get(&self, endpoint: &str) -> Result<Value> {
        self.rest("GET", endpoint, None).await
    }
}

/// The text of `link` read through `reader`: an issue's or pull request's title, state, author
/// and text, then its first comments; a file's text (UTF-8, at most 1 MB). It is the caller's
/// to have checked that `link` is in a linked repository (see [`Link::linked`]).
pub async fn read_with(reader: &dyn Reader, link: &Link) -> Result<AttachedText> {
    let slug = &link.slug;
    let text = match &link.item {
        Item::Issue(number) | Item::PullRequest(number) => {
            let (what, endpoint) = match link.item {
                Item::Issue(_) => ("issue", format!("repos/{slug}/issues/{number}")),
                _ => ("pull request", format!("repos/{slug}/pulls/{number}")),
            };
            let item = reader
                .get(&endpoint)
                .await
                .with_context(|| format!("reading {what} {slug}#{number}"))?;
            if matches!(link.item, Item::Issue(_))
                && item.get("pull_request").is_some_and(|pull| !pull.is_null())
            {
                bail!("{slug}#{number} is a pull request: link it as .../pull/{number}");
            }
            let comments = reader
                .get(&format!(
                    "repos/{slug}/issues/{number}/comments?per_page={MAX_COMMENTS}"
                ))
                .await
                .with_context(|| format!("reading the comments of {what} {slug}#{number}"))?;
            discussion(what, slug, *number, &item, &comments)
        }
        Item::File { at, path } => {
            let file = reader
                .get(&format!("repos/{slug}/contents/{path}?ref={at}"))
                .await
                .with_context(|| format!("reading {path} of {slug} at {at}"))?;
            file_text(&file, path)?
        }
    };
    Ok(AttachedText::new(Source::Link, &link.name(), &text))
}

/// An issue's or pull request's text, with its comments: as GitHub's REST API gives `item` and
/// `comments`.
fn discussion(what: &str, slug: &str, number: u64, item: &Value, comments: &Value) -> String {
    let field = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let author = |value: &Value| {
        value
            .pointer("/user/login")
            .and_then(Value::as_str)
            .unwrap_or("someone")
            .to_owned()
    };
    let mut text = format!(
        "# {}\n\n{what} {slug}#{number}, {}, opened by {}\n\n{}",
        field(item, "title"),
        field(item, "state"),
        author(item),
        field(item, "body")
    );
    let comments = comments.as_array().map(Vec::as_slice).unwrap_or_default();
    if !comments.is_empty() {
        text += "\n\n## Comments";
        for comment in comments {
            text += &format!("\n\n{}:\n{}", author(comment), field(comment, "body"));
        }
    }
    text
}

/// The text of the file GitHub's contents API gave as `file` for `path`: refused for a folder,
/// anything but a file, one over 1 MB, and one that isn't UTF-8 text.
fn file_text(file: &Value, path: &str) -> Result<String> {
    if file.is_array() {
        bail!("{path} is a folder: link a file");
    }
    if file.get("type").and_then(Value::as_str) != Some("file") {
        bail!("{path} isn't a file: link a file");
    }
    let size = file.get("size").and_then(Value::as_u64).unwrap_or_default();
    if size > MAX_FILE_BYTES {
        bail!("{path} is larger than 1 MB: link a smaller file");
    }
    if file.get("encoding").and_then(Value::as_str) != Some("base64") {
        bail!("GitHub gave {path} without its content");
    }
    let encoded: String = file
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let bytes = data_encoding::BASE64
        .decode(encoded.as_bytes())
        .with_context(|| format!("GitHub gave {path}'s content in a form it can't be read in"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| anyhow!("{path} isn't text: link a text file"))?;
    if text.contains('\0') {
        bail!("{path} isn't text: link a text file");
    }
    Ok(text)
}

/// Reads link `url` for `profile`: refused before any call unless it names a repository the
/// profile links, on the host of the profile's GitHub account, and read with that account.
pub async fn read(profile: &Profile, url: &str) -> Result<AttachedText> {
    let link = Link::parse(url)?;
    let linked = RepoStore::load(&profile.repos_path())?;
    if link.linked(&linked.repos).is_none() {
        bail!(
            "{} on {} isn't a repository this agent links: only a linked repository's issues, \
             pull requests and files are read ({})",
            link.slug,
            link.host,
            link.name()
        );
    }
    let creds = profile
        .github()
        .context("a link is read with this profile's GitHub account")?;
    if !creds.host.eq_ignore_ascii_case(&link.host) {
        bail!(
            "{} is on {}, and this profile's GitHub account is on {}: a link is read with that \
             account only",
            link.name(),
            link.host,
            creds.host
        );
    }
    read_with(&crate::tracker::GhApi::new(creds), &link).await
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;

    /// GitHub as a link reads it: what each endpoint answers, and the endpoints asked.
    #[derive(Default)]
    struct FakeGithub {
        answers: Vec<(String, Value)>,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Reader for FakeGithub {
        async fn get(&self, endpoint: &str) -> Result<Value> {
            self.asked.lock().unwrap().push(endpoint.to_owned());
            self.answers
                .iter()
                .find(|(asked, _)| asked == endpoint)
                .map(|(_, answer)| answer.clone())
                .ok_or_else(|| anyhow!("404 Not Found"))
        }
    }

    fn repo(slug: &str) -> Repo {
        Repo {
            name: "shop".into(),
            slug: slug.into(),
            host: "github.com".into(),
            path: std::path::PathBuf::from("shop"),
            branch: "main".into(),
        }
    }

    /// An issue, a pull request (with a tab of it) and a file of a repository parse; anything
    /// else, credentials, a port, another scheme or an odd ref is refused before any call; and
    /// only a repository the profile links on that host is one a link may be read in.
    #[test]
    fn a_link_names_an_issue_pull_request_or_file_and_only_a_linked_repositorys_is_read() {
        let issue = Link::parse("https://github.com/acme/shop/issues/7#comment-1").unwrap();
        assert_eq!(issue.item, Item::Issue(7));
        assert_eq!(issue.name(), "github.com/acme/shop/issues/7");
        let pull = Link::parse("https://GitHub.com/acme/shop/pull/8/files").unwrap();
        assert_eq!(pull.host, "github.com");
        assert_eq!(pull.item, Item::PullRequest(8));
        let file =
            Link::parse("https://github.com/acme/shop/blob/main/docs/spec.md?plain=1").unwrap();
        assert_eq!(
            file.item,
            Item::File {
                at: "main".into(),
                path: "docs/spec.md".into()
            }
        );
        for refused in [
            "http://github.com/acme/shop/issues/7",
            "https://user:pw@github.com/acme/shop/issues/7",
            "https://github.com:8443/acme/shop/issues/7",
            "https://github.com/acme/shop",
            "https://github.com/acme/shop/issues/0",
            "https://github.com/acme/shop/issues/7/extra",
            "https://github.com/acme/shop/blob/main",
            "https://github.com/acme/shop/blob/a&b=c/x.md",
            "https://github.com/acme/shop/wiki/Home",
            "https://example.com\\@github.com/acme/shop/issues/7",
            "acme/shop#7",
        ] {
            let error = Link::parse(refused).unwrap_err().to_string();
            assert!(
                error.contains("isn't a link Proofkin reads"),
                "{refused}: {error}"
            );
        }
        let linked = [repo("acme/shop")];
        assert!(issue.linked(&linked).is_some());
        let other = Link::parse("https://github.com/evil/shop/issues/7").unwrap();
        assert!(other.linked(&linked).is_none());
        let elsewhere = Link::parse("https://ghe.example.com/acme/shop/issues/7").unwrap();
        assert!(elsewhere.linked(&linked).is_none());
    }

    /// An issue is read with its comments, and a file as its text, each as a linked page under
    /// its address, with secrets redacted; a pull request linked as an issue, a folder and a
    /// file that isn't text are refused.
    #[tokio::test]
    async fn a_linked_issue_or_file_is_read_as_text_with_its_secrets_redacted() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let github = FakeGithub {
            answers: vec![
                (
                    "repos/acme/shop/issues/7".into(),
                    json!({ "title": "Albums", "state": "open", "user": { "login": "ada" },
                            "body": format!("Hold 500 photos. Token {token}") }),
                ),
                (
                    "repos/acme/shop/issues/7/comments?per_page=30".into(),
                    json!([{ "user": { "login": "bob" }, "body": "And covers." }]),
                ),
                (
                    "repos/acme/shop/issues/8".into(),
                    json!({ "title": "A pull", "pull_request": { "url": "x" } }),
                ),
                (
                    "repos/acme/shop/contents/docs/spec.md?ref=main".into(),
                    json!({ "type": "file", "size": 9, "encoding": "base64",
                            "content": data_encoding::BASE64.encode(b"# Spec\nok\n") }),
                ),
                ("repos/acme/shop/contents/docs?ref=main".into(), json!([])),
                (
                    "repos/acme/shop/contents/logo.png?ref=main".into(),
                    json!({ "type": "file", "size": 4, "encoding": "base64",
                            "content": data_encoding::BASE64.encode(b"\x89PN\0") }),
                ),
            ],
            ..FakeGithub::default()
        };
        let issue = Link::parse("https://github.com/acme/shop/issues/7").unwrap();
        let read = read_with(&github, &issue).await.unwrap();
        assert_eq!(
            github.asked.lock().unwrap().as_slice(),
            [
                "repos/acme/shop/issues/7",
                "repos/acme/shop/issues/7/comments?per_page=30"
            ]
        );
        assert_eq!(read.source, Source::Link);
        assert_eq!(read.name, "github.com/acme/shop/issues/7");
        assert!(
            read.text.starts_with(
                "# Albums\n\nissue acme/shop#7, open, opened by ada\n\nHold 500 photos. Token \
                 [REDACTED"
            ),
            "{}",
            read.text
        );
        assert!(
            read.text.ends_with("## Comments\n\nbob:\nAnd covers."),
            "{}",
            read.text
        );
        assert_eq!(read.redacted, 1);
        assert!(!read.to_prompt().contains(&token));

        let file = Link::parse("https://github.com/acme/shop/blob/main/docs/spec.md").unwrap();
        assert_eq!(
            read_with(&github, &file).await.unwrap().text,
            "# Spec\nok\n"
        );
        for (link, why) in [
            ("https://github.com/acme/shop/issues/8", "is a pull request"),
            ("https://github.com/acme/shop/blob/main/docs", "is a folder"),
            (
                "https://github.com/acme/shop/blob/main/logo.png",
                "isn't text",
            ),
        ] {
            let link = Link::parse(link).unwrap();
            let error = read_with(&github, &link).await.unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
    }
}
