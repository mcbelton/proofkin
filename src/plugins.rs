//! Plugins: skills and MCP servers packaged together, imported from a folder, a git
//! repository, GitHub or an HTTPS ZIP archive, in the layouts GitHub Copilot CLI, Claude Code
//! and Agent Plugins use (`plugin.json`, `.claude-plugin/plugin.json`, `skills/*/SKILL.md`,
//! `mcp.json` / `.mcp.json`), or picked from a marketplace catalog
//! (`marketplace.json`).
//!
//! Importing runs nothing. A plugin's skills become available to plan steps
//! (`skill=name`), and its agents too (`agent=name`: instructions with the skills they
//! follow and the MCP servers they use). Its MCP servers are templates: their owner
//! offers one in a shared folder when they choose, with the access and tools they
//! allow and the values (keys, tokens) it needs. Commands, hooks and LSP servers are
//! listed and left out; hooks never run.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::evidence::sha256_hex;
use crate::mcp::{Fill, McpInput, McpOrigin, McpServer, McpTemplate};
use crate::profile::validate_name;
use crate::redact::redact;
use crate::shares::ShareStore;
use crate::upgrade::read_bounded;
use crate::workiq::client::http_client_builder;

/// The most a plugin may hold (files, bytes), and the longest skill.
const MAX_FILES: usize = 5_000;
const MAX_BYTES: u64 = 100 * 1024 * 1024;
const MAX_SKILL_BYTES: u64 = 64 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(180);

/// Where a plugin comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A folder on this machine.
    Folder(PathBuf),
    /// An HTTPS ZIP archive, optionally pinned by its SHA-256 digest.
    Archive { url: String, sha256: Option<String> },
    /// A git repository (`path`: the plugin's folder inside it).
    Git {
        url: String,
        path: Option<String>,
        /// The GitHub host, for repositories given as `owner/repo`.
        host: Option<String>,
    },
}

const SOURCE_HELP: &str = "use owner/repo, owner/repo:path/to/plugin, a git URL (https://..., add #path for a folder in it), an HTTPS .zip archive URL or a folder on this machine";
const ARCHIVE_MARKETPLACE: &str = "a .zip archive holds one plugin, not a marketplace";
const ARCHIVE_USERINFO: &str = "an archive URL can't include a user name or password";

fn zip_stem(path: &str) -> Option<&str> {
    let (stem, ext) = path.rsplit_once('.')?;
    ext.eq_ignore_ascii_case("zip").then_some(stem)
}

fn has_zip_path(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .and_then(|base| base.split_once("://"))
        .and_then(|(_, rest)| rest.split_once('/'))
        .is_some_and(|(_, path)| zip_stem(path).is_some())
}

fn archive_spec_url(input: &str) -> Option<&str> {
    let (scheme, rest) = input.split_once(':')?;
    if scheme.eq_ignore_ascii_case("zip") {
        return Some(rest);
    }
    ((scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && rest.starts_with("//")
        && has_zip_path(input))
    .then_some(input)
}

/// Redacts archive URLs for display without changing the source used on update.
pub fn display_source(spec: &str) -> Cow<'_, str> {
    if archive_spec_url(spec.trim()).is_some() {
        Cow::Owned(redact(spec).0)
    } else {
        Cow::Borrowed(spec)
    }
}

fn has_userinfo(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

fn archive_url(url: &str) -> Result<Url> {
    let url = Url::parse(url).context("invalid archive URL")?;
    ensure!(url.scheme() == "https", "use https:// for archive URLs");
    ensure!(!has_userinfo(&url), "{ARCHIVE_USERINFO}");
    Ok(url)
}

pub(crate) fn is_sha256(pin: &str) -> bool {
    pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit())
}

fn clean_subpath(path: &str) -> Result<Option<String>> {
    let path = path.trim().trim_start_matches("./").trim_matches('/');
    if path.is_empty() || path == "." {
        return Ok(None);
    }
    let p = Path::new(path);
    if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        bail!("{path:?} must be a folder inside the repository");
    }
    Ok(Some(path.replace('\\', "/")))
}

impl Source {
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        if input.is_empty() {
            bail!("give where the plugin is: {SOURCE_HELP}");
        }
        if Path::new(input).is_dir() {
            return Ok(Source::Folder(PathBuf::from(input)));
        }
        if let Some(url) = archive_spec_url(input) {
            return Self::parse_archive(url);
        }
        let lower = input.to_ascii_lowercase();
        if lower.starts_with("https://")
            || lower.starts_with("http://")
            || lower.starts_with("file://")
            || lower.starts_with("git@")
        {
            if lower.starts_with("http://") {
                bail!("use https:// for git URLs");
            }
            let (url, path) = match input.split_once('#') {
                Some((u, p)) => (u.to_owned(), clean_subpath(p)?),
                None => (input.to_owned(), None),
            };
            let host = github_host(&url);
            return Ok(Source::Git { url, path, host });
        }
        let (repo, path) = match input.split_once(':') {
            Some((r, p)) => (r, clean_subpath(p)?),
            None => (input, None),
        };
        let parts: Vec<&str> = repo.split('/').filter(|p| !p.is_empty()).collect();
        let ok = |s: &str| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        let (host, owner, name) = match parts.as_slice() {
            [owner, name] => ("github.com", *owner, *name),
            [host, owner, name] if host.contains('.') => (*host, *owner, *name),
            _ => bail!("{input:?} is not a plugin source: {SOURCE_HELP}"),
        };
        if !(ok(host) && ok(owner) && ok(name)) {
            bail!("{input:?} is not a plugin source: {SOURCE_HELP}");
        }
        let name = name.trim_end_matches(".git");
        Ok(Source::Git {
            url: format!("https://{host}/{owner}/{name}.git"),
            path,
            host: Some(host.to_owned()),
        })
    }

    fn parse_archive(input: &str) -> Result<Self> {
        let (url, fragment) = input
            .split_once('#')
            .map_or((input, None), |(url, fragment)| (url, Some(fragment)));
        archive_url(url)?;
        let sha256 = fragment
            .map(|s| {
                s.strip_prefix("sha256=")
                    .filter(|pin| is_sha256(pin))
                    .map(str::to_ascii_lowercase)
                    .context("an archive URL takes only #sha256= and 64 hexadecimal digits")
            })
            .transpose()?;
        Ok(Source::Archive {
            url: url.into(),
            sha256,
        })
    }

    /// Applies a pin from `plugin add --sha256`, checking any pin already in the URL.
    pub fn with_sha256(mut self, flag: Option<&str>) -> Result<Self> {
        if let Some(flag) = flag {
            let Source::Archive { sha256, .. } = &mut self else {
                bail!("--sha256 is for a .zip archive URL");
            };
            ensure!(is_sha256(flag), "--sha256 takes 64 hexadecimal digits");
            let pin = flag.to_ascii_lowercase();
            ensure!(
                sha256.as_deref().is_none_or(|old| old == pin),
                "--sha256 does not match the archive URL's #sha256"
            );
            *sha256 = Some(pin);
        }
        Ok(self)
    }

    /// The same source, pointing at `sub` inside it (a marketplace's relative entry).
    pub fn join(&self, sub: &str) -> Result<Source> {
        let Some(sub) = clean_subpath(sub)? else {
            return Ok(self.clone());
        };
        Ok(match self {
            Source::Folder(dir) => Source::Folder(dir.join(&sub)),
            Source::Archive { .. } => bail!("{ARCHIVE_MARKETPLACE}"),
            Source::Git { url, path, host } => Source::Git {
                url: url.clone(),
                path: Some(match path {
                    Some(p) => format!("{p}/{sub}"),
                    None => sub,
                }),
                host: host.clone(),
            },
        })
    }

    /// How it is written back (and parsed again when the plugin updates).
    pub fn spec(&self) -> String {
        match self {
            Source::Folder(dir) => dir.display().to_string(),
            Source::Archive { url, sha256 } => {
                let spec = if has_zip_path(url) {
                    url.clone()
                } else {
                    format!("zip:{url}")
                };
                match sha256 {
                    Some(pin) => format!("{spec}#sha256={pin}"),
                    None => spec,
                }
            }
            Source::Git { url, path, host } => {
                let slug = host.as_ref().and_then(|h| {
                    url.strip_prefix(&format!("https://{h}/"))
                        .map(|s| s.trim_end_matches(".git").to_owned())
                });
                match (slug, path) {
                    (Some(slug), Some(p)) if host.as_deref() == Some("github.com") => {
                        format!("{slug}:{p}")
                    }
                    (Some(slug), None) if host.as_deref() == Some("github.com") => slug,
                    (Some(slug), Some(p)) => {
                        format!("{}/{slug}:{p}", host.as_deref().unwrap_or_default())
                    }
                    (Some(slug), None) => format!("{}/{slug}", host.as_deref().unwrap_or_default()),
                    (None, Some(p)) => format!("{url}#{p}"),
                    (None, None) => url.clone(),
                }
            }
        }
    }
}

/// The GitHub host of an https git URL (`https://github.com/o/r.git` -> `github.com`).
fn github_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split('/').next()?;
    (host == "github.com" || host.ends_with(".ghe.com") || host.starts_with("github."))
        .then(|| host.to_ascii_lowercase())
}

/// A plugin's files, fetched for review before import (removed when dropped if
/// they were fetched into a temporary folder).
#[derive(Debug)]
pub struct Fetched {
    pub source: Source,
    /// The plugin's (or marketplace's) folder.
    pub root: PathBuf,
    /// The commit fetched (git sources).
    pub commit: Option<String>,
    /// The repository's root (git sources), for marketplace entries in it.
    checkout: Option<PathBuf>,
    temp: Option<PathBuf>,
}

impl Drop for Fetched {
    fn drop(&mut self) {
        if let Some(t) = self.temp.take() {
            let _ = std::fs::remove_dir_all(t);
        }
    }
}

fn random_id() -> String {
    data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes()[..8])
}

/// Resolves `sub` inside `root` and checks it stays there.
fn inside(root: &Path, sub: Option<&str>) -> Result<PathBuf> {
    let path = match sub {
        Some(s) => root.join(s),
        None => root.to_path_buf(),
    };
    let real = std::fs::canonicalize(&path)
        .with_context(|| format!("{} is not in the source", sub.unwrap_or(".")))?;
    let base = std::fs::canonicalize(root)?;
    if !real.starts_with(&base) {
        bail!("{} leads outside the source", sub.unwrap_or("."));
    }
    if !real.is_dir() {
        bail!("{} is not a folder", sub.unwrap_or("."));
    }
    Ok(real)
}

/// Fetches `source` for review: a folder is read where it is; a git repository is
/// cloned (shallow) into `staging`, with `creds` for its GitHub host if given;
/// an archive is downloaded over HTTPS and unpacked into `staging`.
pub async fn fetch(
    source: &Source,
    staging: &Path,
    creds: Option<&crate::github::GithubCredentials>,
) -> Result<Fetched> {
    fetch_with(source, staging, creds, download_archive).await
}

async fn fetch_with(
    source: &Source,
    staging: &Path,
    creds: Option<&crate::github::GithubCredentials>,
    download: impl AsyncFnOnce(Url) -> Result<Vec<u8>>,
) -> Result<Fetched> {
    match source {
        Source::Folder(dir) => {
            let root = std::fs::canonicalize(dir)
                .with_context(|| format!("{} is not an existing folder", dir.display()))?;
            if !root.is_dir() {
                bail!("{} is not a folder", dir.display());
            }
            Ok(Fetched {
                source: Source::Folder(plain(root.clone())),
                root,
                commit: None,
                checkout: None,
                temp: None,
            })
        }
        Source::Archive { url, .. } => {
            let url = archive_url(url)?;
            let stem = archive_stem(&url);
            let bytes = download(url).await?;
            let source = source.clone();
            let staging = staging.to_path_buf();
            tokio::task::spawn_blocking(move || stage_archive(source, &staging, &stem, &bytes))
                .await?
        }
        Source::Git { url, path, host } => {
            std::fs::create_dir_all(staging)?;
            let temp = staging.join(random_id());
            let mut fetched = Fetched {
                source: source.clone(),
                root: temp.clone(),
                commit: None,
                checkout: Some(temp.clone()),
                temp: Some(temp.clone()),
            };
            // git removes the folder it made when it fails, so a second try can make it again.
            let clone = |env: Vec<(String, String)>| {
                let mut cmd = tokio::process::Command::new("git");
                cmd.args(["clone", "--depth", "1", "--quiet", "--no-tags"])
                    .arg(url)
                    .arg(&temp)
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .env("GIT_ASKPASS", "")
                    .env("GCM_INTERACTIVE", "never");
                for var in crate::profile::INHERITED_CREDENTIAL_VARS {
                    cmd.env_remove(var);
                }
                cmd.envs(env);
                async move {
                    tokio::time::timeout(FETCH_TIMEOUT, cmd.output())
                        .await
                        .map_err(|_| anyhow!("it took over 3 minutes"))?
                        .context("running git (is git installed?)")
                }
            };
            let out = match (creds, host) {
                (Some(creds), Some(host)) if creds.host.eq_ignore_ascii_case(host) => {
                    creds.with_plugin_git_env(clone).await
                }
                _ => clone(Vec::new()).await,
            };
            let out = out.with_context(|| format!("couldn't fetch {url}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                let err = crate::redact::redact(err.trim()).0;
                bail!(
                    "couldn't fetch {url}: {err}{}",
                    if err.contains("not found") || err.contains("Authentication") {
                        " (for a private repository, sign the profile in to GitHub first)"
                    } else {
                        ""
                    }
                );
            }
            let head = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&temp)
                .args(["rev-parse", "HEAD"])
                .stdin(Stdio::null())
                .output()
                .await?;
            fetched.commit = Some(String::from_utf8_lossy(&head.stdout).trim().to_owned())
                .filter(|c| !c.is_empty());
            fetched.root = inside(&temp, path.as_deref())?;
            Ok(fetched)
        }
    }
}

async fn download_archive(url: Url) -> Result<Vec<u8>> {
    let shown = redact(url.as_str()).0;
    async {
        let http = http_client_builder(FETCH_TIMEOUT)?
            .user_agent(concat!("proofkin/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            // Don't forward signed URLs as a Referer.
            .referer(false)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.url().scheme() != "https" {
                    attempt.error("use https:// for archive URLs")
                } else if has_userinfo(attempt.url()) {
                    attempt.error(ARCHIVE_USERINFO)
                } else if attempt.previous().len() > 5 {
                    attempt.error("too many redirects (at most 5)")
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .context("could not build the HTTP client")?;
        let response = http
            .get(url)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        let status = response.status();
        ensure!(status.as_u16() < 400, "HTTP {status}");
        read_bounded(response, MAX_BYTES as usize).await
    }
    .await
    .map_err(|error| {
        anyhow!(
            "couldn't download {shown}: {}",
            redact(&format!("{error:#}")).0
        )
    })
}

pub(crate) fn windows_archive_name_ok(name: &str) -> bool {
    // Win32 treats these as aliases, streams or device names rather than ordinary paths.
    if name.contains(':') || name.ends_with(['.', ' ']) {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_lowercase();
    let port = base
        .strip_prefix("com")
        .or_else(|| base.strip_prefix("lpt"));
    !matches!(
        base.as_str(),
        "aux" | "con" | "nul" | "prn" | "conin$" | "conout$"
    ) && !matches!(
        port,
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{b9}" | "\u{b2}" | "\u{b3}")
    )
}

fn archive_stem(url: &Url) -> String {
    let name = url.path().rsplit('/').next().unwrap_or_default();
    let stem = safe_name(zip_stem(name).unwrap_or(name));
    if stem.is_empty() || (cfg!(windows) && !windows_archive_name_ok(&stem)) {
        "plugin".to_owned()
    } else {
        stem
    }
}

fn stage_archive(source: Source, staging: &Path, stem: &str, bytes: &[u8]) -> Result<Fetched> {
    if let Source::Archive {
        sha256: Some(expected),
        ..
    } = &source
    {
        let got = sha256_hex(bytes);
        ensure!(
            &got == expected,
            "the archive's SHA-256 is {got}, not {expected}; nothing was imported"
        );
    }
    std::fs::create_dir_all(staging)?;
    let temp = staging.join(random_id());
    std::fs::create_dir(&temp)?;
    let mut fetched = Fetched {
        source,
        root: temp.join(stem),
        commit: None,
        checkout: None,
        temp: Some(temp),
    };
    unpack_archive(bytes, &fetched.root, MAX_FILES, MAX_BYTES)?;
    // A catalog can consist of just `.github/`, which would look like a wrapping folder.
    let mut has_marketplace = first_file(&fetched.root, MARKETPLACES).is_some();
    let mut entries = std::fs::read_dir(&fetched.root)?;
    if let Some(first) = entries.next().transpose()?
        && entries.next().transpose()?.is_none()
        && first.file_type()?.is_dir()
    {
        fetched.root = first.path();
        has_marketplace |= first_file(&fetched.root, MARKETPLACES).is_some();
    }
    ensure!(
        !has_marketplace || first_file(&fetched.root, MANIFESTS).is_some(),
        "{ARCHIVE_MARKETPLACE}"
    );
    Ok(fetched)
}

fn unpack_archive(bytes: &[u8], root: &Path, max_files: usize, max_bytes: u64) -> Result<()> {
    std::fs::create_dir(root)?;
    let mut zip =
        zip::ZipArchive::new(Cursor::new(bytes)).context("couldn't open the .zip archive")?;
    let (mut files, mut bytes) = (0, 0);
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name_for_error = || {
            entry
                .name()
                .unwrap_or_else(|_| String::from_utf8_lossy(entry.name_raw()))
        };
        ensure!(
            !entry
                .unix_mode()
                .is_some_and(|mode| mode & 0o170000 == 0o120000),
            "archive entry {:?} is a symbolic link",
            name_for_error()
        );
        // enclosed_name() can make rooted or drive-prefixed names relative.
        let path = entry
            .name()
            .ok()
            .filter(|name| {
                let separator = |byte: &u8| matches!(*byte, b'/' | 0x5c); // slash or backslash
                let name = name.as_bytes();
                !name.first().is_some_and(separator)
                    && !name.split(separator).any(
                        |part| matches!(part, [drive, b':', ..] if drive.is_ascii_alphabetic()),
                    )
            })
            .and_then(|_| entry.enclosed_name())
            .filter(|path| {
                !cfg!(windows)
                    || path.components().all(|component| match component {
                        Component::Normal(name) => windows_archive_name_ok(&name.to_string_lossy()),
                        _ => true,
                    })
            })
            .with_context(|| format!("archive entry {:?} has an unsafe path", name_for_error()))?;
        let target = root.join(path);
        if entry.is_dir() {
            std::fs::create_dir_all(target)?;
        } else {
            files += 1;
            ensure!(
                files <= max_files,
                "the archive has more than {max_files} files"
            );
            std::fs::create_dir_all(target.parent().context("missing archive entry folder")?)?;
            let mut file = std::fs::File::create_new(target)?;
            bytes += io::copy(&mut entry.by_ref().take(max_bytes - bytes), &mut file)?;
            if bytes == max_bytes && entry.read(&mut [0])? != 0 {
                bail!("the archive has more than {max_bytes} bytes of files");
            }
        }
    }
    Ok(())
}

impl Fetched {
    /// The plugin a marketplace entry points to: in the same repository or folder,
    /// or another source.
    pub async fn entry(
        &self,
        entry: &MarketEntry,
        staging: &Path,
        creds: Option<&crate::github::GithubCredentials>,
    ) -> Result<Fetched> {
        match &entry.source {
            MarketSource::Relative(sub) => {
                let base = self.checkout.as_deref().unwrap_or(&self.root);
                let source = match &self.source {
                    Source::Git { url, host, .. } => Source::Git {
                        url: url.clone(),
                        path: clean_subpath(sub)?,
                        host: host.clone(),
                    },
                    Source::Folder(_) => Source::Folder(base.join(sub)),
                    Source::Archive { .. } => bail!("{ARCHIVE_MARKETPLACE}"),
                };
                let root = inside(base, clean_subpath(sub)?.as_deref())?;
                let source = match source {
                    Source::Folder(_) => Source::Folder(plain(root.clone())),
                    other => other,
                };
                Ok(Fetched {
                    source,
                    root,
                    commit: self.commit.clone(),
                    checkout: None,
                    temp: None,
                })
            }
            MarketSource::Other(spec) => {
                Box::pin(fetch(&Source::parse(spec)?, staging, creds)).await
            }
            MarketSource::Unsupported(why) => {
                bail!("plugin '{}' can't be imported: {why}", entry.name)
            }
        }
    }
}

/// A skill a plugin contains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSkill {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Its `SKILL.md`, relative to the plugin's folder.
    pub path: String,
}

/// An agent a plugin contains: a role plan steps can take (see [`crate::skills`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginAgent {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Its file, relative to the plugin's folder.
    pub path: String,
    /// The skills it follows and the MCP servers it uses, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
}

/// An imported plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Which layout it uses (Agent Plugins, Copilot CLI, Claude Code, a skills folder...).
    pub format: String,
    /// Where it came from (folder, git repository or archive URL): updates fetch it again.
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub installed_unix: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_unix: Option<i64>,
    #[serde(default)]
    pub skills: Vec<PluginSkill>,
    #[serde(default)]
    pub agents: Vec<PluginAgent>,
    /// MCP server templates by name.
    #[serde(default)]
    pub mcp: BTreeMap<String, McpTemplate>,
    /// What it contains that isn't used here, and other notes from the import.
    #[serde(default)]
    pub notes: Vec<String>,
}

impl Plugin {
    /// Its MCP server template `server`; none given: the one named `name`, or its only one.
    pub fn pick_server(&self, server: Option<&str>, name: &str) -> Result<String> {
        let names = || self.mcp.keys().cloned().collect::<Vec<_>>().join(", ");
        if self.mcp.is_empty() {
            bail!("plugin '{}' has no MCP servers", self.name);
        }
        match server {
            Some(s) if self.mcp.contains_key(s) => Ok(s.to_owned()),
            Some(s) => bail!(
                "plugin '{}' has no MCP server '{s}' (it has: {})",
                self.name,
                names()
            ),
            None if self.mcp.contains_key(name) => Ok(name.to_owned()),
            None if self.mcp.len() == 1 => Ok(self.mcp.keys().next().cloned().unwrap_or_default()),
            None => bail!(
                "plugin '{}' has several MCP servers ({}): pick one with --server",
                self.name,
                names()
            ),
        }
    }
}

fn yes() -> bool {
    true
}

/// Where a marketplace entry's plugin is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum MarketSource {
    /// A folder in the marketplace's own repository.
    Relative(String),
    /// Another source (`owner/repo`, a git URL).
    Other(String),
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarketEntry {
    pub name: String,
    pub description: String,
    pub version: String,
    pub source: MarketSource,
}

/// What a fetched source holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inspection {
    Plugin(Box<Plugin>),
    Marketplace {
        name: String,
        plugins: Vec<MarketEntry>,
    },
}

fn read_json(path: &Path) -> Result<Value> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .with_context(|| format!("{} isn't valid JSON", path.display()))
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// A name proofkin accepts, from `name` (`My Plugin` -> `my-plugin`).
fn safe_name(name: &str) -> String {
    let mut out: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let out: String = out.trim_matches(['-', '.']).chars().take(64).collect();
    out
}

/// `name:` and `description:` from a skill's front matter, read as YAML reads them (see
/// [`crate::skills::front_matter`]); the description on one line.
fn front_matter(text: &str) -> (Option<String>, String) {
    let (fields, _) = crate::skills::front_matter(text);
    let one = |key: &str| fields.get(key).and_then(|values| values.first());
    let name = one("name")
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    let description = one("description")
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    (name, description)
}

/// Paths a manifest field names (`"skills/"`, `["a", "b"]`).
fn paths(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The skills in `dir`: `dir/SKILL.md` itself, or `dir/*/SKILL.md`.
fn skills_in(root: &Path, dir: &Path, skills: &mut Vec<PluginSkill>, notes: &mut Vec<String>) {
    let mut add = |skill_md: &Path, folder: &Path| {
        let meta = match std::fs::symlink_metadata(skill_md) {
            Ok(m) if m.is_file() => m,
            _ => return,
        };
        let folder_name = folder
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("skill")
            .to_owned();
        if meta.len() > MAX_SKILL_BYTES {
            notes.push(format!(
                "skill {folder_name}: SKILL.md is over 64 KB, left out"
            ));
            return;
        }
        let text = std::fs::read_to_string(skill_md).unwrap_or_default();
        let (name, description) = front_matter(&text);
        let wanted = name.unwrap_or(folder_name);
        let name = safe_name(&wanted);
        if name.is_empty() || validate_name(&name).is_err() {
            notes.push(format!("skill {wanted:?}: no usable name, left out"));
            return;
        }
        if name != wanted {
            notes.push(format!("skill {wanted:?} is used as '{name}'"));
        }
        if skills.iter().any(|s| s.name == name) {
            notes.push(format!(
                "skill '{name}' appears twice; the first one is used"
            ));
            return;
        }
        let others = std::fs::read_dir(folder)
            .map(|d| d.flatten().filter(|e| e.file_name() != "SKILL.md").count())
            .unwrap_or(0);
        if others > 0 && folder != root {
            notes.push(format!(
                "skill '{name}': only SKILL.md's text reaches peers, not its {others} other file{}",
                if others == 1 { "" } else { "s" }
            ));
        }
        skills.push(PluginSkill {
            name,
            description,
            path: rel(root, skill_md),
        });
    };
    if dir.join("SKILL.md").is_file() {
        add(&dir.join("SKILL.md"), dir);
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        add(&sub.join("SKILL.md"), &sub);
    }
}

/// MCP servers from a manifest's `mcpServers` value or a file it names.
fn mcp_from(
    root: &Path,
    v: &Value,
    known: &BTreeMap<String, McpInput>,
    servers: &mut BTreeMap<String, McpTemplate>,
    notes: &mut Vec<String>,
) {
    let mut load = |config: &Value, origin: &str| match crate::mcp::parse_config(config, known) {
        Ok((found, more)) => {
            servers.extend(found);
            notes.extend(more);
        }
        Err(e) => notes.push(format!("{origin}: {e:#}")),
    };
    match v {
        Value::String(p) => match clean_subpath(p).and_then(|p| inside_file(root, p.as_deref())) {
            Ok(file) => match read_json(&file) {
                Ok(config) => load(&config, p),
                Err(e) => notes.push(format!("{e:#}")),
            },
            Err(e) => notes.push(format!("MCP configuration {p:?}: {e:#}")),
        },
        Value::Array(items) => {
            for item in items {
                mcp_from(root, item, known, servers, notes);
            }
        }
        Value::Object(o) if o.contains_key("mcpServers") || o.contains_key("servers") => {
            load(v, "plugin.json")
        }
        Value::Object(_) => load(&serde_json::json!({ "mcpServers": v }), "plugin.json"),
        _ => {}
    }
}

fn inside_file(root: &Path, sub: Option<&str>) -> Result<PathBuf> {
    let sub = sub.context("names no file")?;
    let real =
        std::fs::canonicalize(root.join(sub)).with_context(|| format!("{sub} doesn't exist"))?;
    if !real.starts_with(std::fs::canonicalize(root)?) {
        bail!("{sub} leads outside the plugin");
    }
    Ok(real)
}

/// The values a Claude Code plugin's `userConfig` describes.
fn user_config(manifest: &Value) -> BTreeMap<String, McpInput> {
    let mut known = BTreeMap::new();
    if let Some(cfg) = manifest.get("userConfig").and_then(|v| v.as_object()) {
        for (key, spec) in cfg {
            known.insert(
                key.clone(),
                McpInput {
                    name: key.clone(),
                    description: str_field(spec, "description"),
                    default: spec
                        .get("default")
                        .and_then(|d| d.as_str())
                        .map(str::to_owned),
                    secret: spec
                        .get("sensitive")
                        .and_then(|s| s.as_bool())
                        .unwrap_or(false),
                },
            );
        }
    }
    known
}

const MANIFESTS: &[&str] = &[
    "plugin.json",
    ".plugin/plugin.json",
    ".github/plugin/plugin.json",
    ".claude-plugin/plugin.json",
];
const MARKETPLACES: &[&str] = &[
    ".github/plugin/marketplace.json",
    ".claude-plugin/marketplace.json",
    "marketplace.json",
];

fn first_file(root: &Path, paths: &[&str]) -> Option<PathBuf> {
    paths.iter().map(|p| root.join(p)).find(|p| p.is_file())
}

/// What `root` holds: a plugin (with a manifest, or just skills and MCP servers),
/// or a marketplace catalog.
pub fn inspect(root: &Path) -> Result<Inspection> {
    let manifest_path = first_file(root, MANIFESTS);
    if manifest_path.is_none()
        && let Some(market) = first_file(root, MARKETPLACES)
    {
        return marketplace(&read_json(&market)?);
    }
    let manifest = match &manifest_path {
        Some(p) => read_json(p)?,
        None => Value::Object(Default::default()),
    };
    let mut notes = Vec::new();
    let agent_plugins =
        str_field(&manifest, "$schema").starts_with("https://agent-plugins.org/schemas/");
    let format = match &manifest_path {
        _ if agent_plugins => "Agent Plugins",
        Some(p)
            if p.ends_with(".claude-plugin/plugin.json")
                || p.ends_with(".claude-plugin\\plugin.json") =>
        {
            "Claude Code plugin"
        }
        Some(_) => "Copilot CLI plugin",
        None => "skills and MCP servers folder",
    };
    let folder_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("plugin")
        .to_owned();
    let wanted = Some(str_field(&manifest, "name"))
        .filter(|n| !n.is_empty())
        .unwrap_or(folder_name);
    let name = safe_name(&wanted);
    if name.is_empty() || validate_name(&name).is_err() {
        bail!("the plugin's name {wanted:?} isn't usable; name it with letters, digits and -");
    }

    // Skills.
    let mut skills = Vec::new();
    let skill_dirs: Vec<String> = if agent_plugins {
        vec!["skills".into()]
    } else {
        let declared = paths(manifest.get("skills"));
        if declared.is_empty() {
            vec!["skills".into()]
        } else {
            declared
        }
    };
    for dir in &skill_dirs {
        match clean_subpath(dir) {
            Ok(sub) => {
                let path = match &sub {
                    Some(s) => root.join(s),
                    None => root.to_path_buf(),
                };
                if path.is_dir() {
                    skills_in(root, &path, &mut skills, &mut notes);
                }
            }
            Err(e) => notes.push(format!("skills {dir:?}: {e:#}")),
        }
    }
    if skills.is_empty() && !agent_plugins && root.join("SKILL.md").is_file() {
        skills_in(root, root, &mut skills, &mut notes);
    }

    // MCP servers: the root file first, then what the manifest declares (later wins).
    let mut mcp = BTreeMap::new();
    let known = user_config(&manifest);
    let root_files: &[&str] = if agent_plugins {
        &["mcp.json"]
    } else {
        &[".mcp.json", "mcp.json"]
    };
    for file in root_files {
        let path = root.join(file);
        if path.is_file() {
            match read_json(&path) {
                Ok(config) => mcp_from(root, &config, &known, &mut mcp, &mut notes),
                Err(e) => notes.push(format!("{e:#}")),
            }
            break;
        }
    }
    if !agent_plugins && let Some(declared) = manifest.get("mcpServers") {
        mcp_from(root, declared, &known, &mut mcp, &mut notes);
    }

    // Agents: what the manifest declares, else `agents/` (Copilot CLI's own folder too).
    let mut agents = Vec::new();
    let declared = paths(manifest.get("agents"));
    let agent_paths = if declared.is_empty() {
        vec!["agents".to_owned(), "com.github.copilot/agents".to_owned()]
    } else {
        declared
    };
    for dir in &agent_paths {
        match clean_subpath(dir) {
            Ok(sub) => {
                let path = sub.map_or_else(|| root.to_path_buf(), |s| root.join(s));
                agents_in(root, &path, &mcp, &mut agents, &mut notes);
            }
            Err(e) => notes.push(format!("agents {dir:?}: {e:#}")),
        }
    }

    // What isn't used here.
    let mut unused = Vec::new();
    let has = |dir: &str| root.join(dir).is_dir();
    if has("commands") || manifest.get("commands").is_some() || has("com.github.copilot/commands") {
        unused.push("commands");
    }
    if has("hooks")
        || root.join("hooks.json").is_file()
        || manifest.get("hooks").is_some()
        || has("com.github.copilot/hooks")
    {
        unused.push("hooks (they never run here)");
    }
    if manifest.get("lspServers").is_some()
        || has("lsp-config")
        || root.join("com.github.copilot/lsp.json").is_file()
    {
        unused.push("LSP servers");
    }
    if has("com.github.copilot/rules") || has("rules") {
        unused.push("rules");
    }
    if !unused.is_empty() {
        notes.insert(0, format!("Not used here: {}.", unused.join(", ")));
    }
    if skills.is_empty() && mcp.is_empty() && agents.is_empty() {
        bail!(
            "{} has no skills (skills/NAME/SKILL.md), agents (agents/*.md) or MCP servers (.mcp.json or mcp.json) that proofkin can use{}",
            if manifest_path.is_some() {
                format!("plugin '{name}'")
            } else {
                "this folder".into()
            },
            if unused.is_empty() {
                String::new()
            } else {
                format!("; it has {}", unused.join(", "))
            }
        );
    }
    let description: String = str_field(&manifest, "description")
        .chars()
        .take(1024)
        .collect();
    Ok(Inspection::Plugin(Box::new(Plugin {
        name,
        version: str_field(&manifest, "version"),
        description,
        format: format.into(),
        source: String::new(),
        commit: None,
        enabled: true,
        installed_unix: 0,
        updated_unix: None,
        skills,
        agents,
        mcp,
        notes,
    })))
}

/// The agents in `path`, a folder of `*.md` files (`NAME.agent.md` too) or one file;
/// what can't be used is a note.
fn agents_in(
    root: &Path,
    path: &Path,
    mcp: &BTreeMap<String, McpTemplate>,
    agents: &mut Vec<PluginAgent>,
    notes: &mut Vec<String>,
) {
    let files: Vec<PathBuf> = if path.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        files.sort();
        files
    } else if path.is_file() {
        vec![path.to_path_buf()]
    } else {
        return;
    };
    for file in files {
        // Not through links: a plugin's files stay inside it.
        let Ok(meta) = std::fs::symlink_metadata(&file) else {
            continue;
        };
        let stem = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("agent")
            .trim_end_matches(".md")
            .trim_end_matches(".agent")
            .to_owned();
        if !meta.is_file() {
            continue;
        }
        if meta.len() > MAX_SKILL_BYTES {
            notes.push(format!("agent {stem}: over 64 KB, left out"));
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let def = match crate::skills::parse_agent(&text, &safe_name(&stem)) {
            Ok(def) => def,
            Err(e) => {
                notes.push(format!("agent {stem}: {e:#}; left out"));
                continue;
            }
        };
        if agents.iter().any(|a| a.name == def.name) {
            notes.push(format!(
                "agent '{}' appears twice; the first one is used",
                def.name
            ));
            continue;
        }
        for server in def.mcp.iter().filter(|m| !mcp.contains_key(*m)) {
            notes.push(format!(
                "agent '{}' uses MCP server '{server}', which this plugin doesn't bring: steps with it need a folder that offers one by that name",
                def.name
            ));
        }
        notes.extend(
            def.notes
                .iter()
                .map(|n| format!("agent '{}': {n}", def.name)),
        );
        agents.push(PluginAgent {
            name: def.name,
            // On one line, as its skills' are.
            description: def
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            path: file
                .strip_prefix(root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/"),
            skills: def.skills,
            mcp: def.mcp,
        });
    }
}

fn marketplace(v: &Value) -> Result<Inspection> {
    let name = str_field(v, "name");
    let base = v
        .get("metadata")
        .map(|m| str_field(m, "pluginRoot"))
        .unwrap_or_default();
    let mut plugins = Vec::new();
    for entry in v
        .get("plugins")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
    {
        let source = match entry.get("source") {
            Some(Value::String(s)) if s.starts_with("https://") || s.starts_with("git@") => {
                MarketSource::Other(s.clone())
            }
            Some(Value::String(s)) => {
                let joined = if base.is_empty() {
                    s.clone()
                } else {
                    format!(
                        "{}/{}",
                        base.trim_end_matches('/'),
                        s.trim_start_matches("./")
                    )
                };
                MarketSource::Relative(joined)
            }
            Some(Value::Object(o)) => {
                let kind = o.get("source").and_then(|k| k.as_str()).unwrap_or_default();
                let text = |k: &str| {
                    o.get(k)
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_owned()
                };
                match kind {
                    "github" if !text("repo").is_empty() => {
                        MarketSource::Other(if text("path").is_empty() {
                            text("repo")
                        } else {
                            format!("{}:{}", text("repo"), text("path"))
                        })
                    }
                    "url" | "git" if !text("url").is_empty() => {
                        MarketSource::Other(if text("path").is_empty() {
                            text("url")
                        } else {
                            format!("{}#{}", text("url"), text("path"))
                        })
                    }
                    other => MarketSource::Unsupported(format!(
                        "its source kind {other:?} isn't supported"
                    )),
                }
            }
            _ => MarketSource::Unsupported("it has no source".into()),
        };
        plugins.push(MarketEntry {
            name: str_field(entry, "name"),
            description: str_field(entry, "description"),
            version: str_field(entry, "version"),
            source,
        });
    }
    if plugins.is_empty() {
        bail!("marketplace '{name}' lists no plugins");
    }
    Ok(Inspection::Marketplace { name, plugins })
}

/// Copies `from` into `to` (which must not exist): no `.git` folder, no symbolic
/// links, at most [`MAX_FILES`] files and [`MAX_BYTES`] bytes.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let (mut files, mut bytes) = (0usize, 0u64);
    let mut stack = vec![(from.to_path_buf(), to.to_path_buf())];
    std::fs::create_dir_all(to)?;
    while let Some((src, dst)) = stack.pop() {
        for entry in
            std::fs::read_dir(&src).with_context(|| format!("reading {}", src.display()))?
        {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            if kind.is_symlink() || name == ".git" {
                continue;
            }
            let target = dst.join(&name);
            if kind.is_dir() {
                std::fs::create_dir_all(&target)?;
                stack.push((entry.path(), target));
            } else if kind.is_file() {
                files += 1;
                bytes += entry.metadata()?.len();
                if files > MAX_FILES || bytes > MAX_BYTES {
                    bail!("the plugin is too large (over {MAX_FILES} files or 100 MB)");
                }
                std::fs::copy(entry.path(), &target)?;
            }
        }
    }
    Ok(())
}

/// `C:\x` instead of `\\?\C:\x`.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Index {
    #[serde(default)]
    plugins: Vec<Plugin>,
}

/// A profile's imported plugins: `plugins.json`, their files in `plugins/<name>/`
/// and a folder each may write to in `plugin-data/<name>/`.
#[derive(Debug, Clone)]
pub struct PluginStore {
    profile_dir: PathBuf,
}

/// What changed when a plugin was updated or removed, for its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub lines: Vec<String>,
    /// Whether the profile's shared folders changed (save and tell peers).
    pub shares_changed: bool,
}

impl PluginStore {
    pub fn new(profile_dir: impl Into<PathBuf>) -> Self {
        Self {
            profile_dir: profile_dir.into(),
        }
    }

    fn index_path(&self) -> PathBuf {
        self.profile_dir.join("plugins.json")
    }

    /// Where sources are fetched for review.
    pub fn staging(&self) -> PathBuf {
        self.profile_dir.join("plugins").join(".staging")
    }

    pub fn plugin_dir(&self, name: &str) -> PathBuf {
        self.profile_dir.join("plugins").join(name)
    }

    pub fn data_dir(&self, name: &str) -> PathBuf {
        self.profile_dir.join("plugin-data").join(name)
    }

    fn load(&self) -> Result<Index> {
        let path = self.index_path();
        if !path.is_file() {
            return Ok(Index::default());
        }
        let text = crate::read_counts::read_to_string(&path)?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    fn save(&self, index: &Index) -> Result<()> {
        crate::store::write_atomic(&self.index_path(), &serde_json::to_vec_pretty(index)?)
    }

    pub fn list(&self) -> Result<Vec<Plugin>> {
        Ok(self.load()?.plugins)
    }

    pub fn get(&self, name: &str) -> Result<Plugin> {
        self.load()?
            .plugins
            .into_iter()
            .find(|p| p.name == name)
            .with_context(|| format!("there is no plugin '{name}' (see plugin list)"))
    }

    /// Imports the plugin in `fetched` as `rename` (default: its own name).
    pub fn install(&self, fetched: &Fetched, rename: Option<&str>) -> Result<Plugin> {
        let Inspection::Plugin(plugin) = inspect(&fetched.root)? else {
            bail!("this is a marketplace: pick one of its plugins");
        };
        let mut plugin = *plugin;
        if let Some(name) = rename {
            validate_name(name).context("invalid plugin name")?;
            plugin.name = name.to_owned();
        }
        let mut index = self.load()?;
        if index.plugins.iter().any(|p| p.name == plugin.name) {
            bail!(
                "a plugin named '{}' is imported already: update it, or import this one under another name",
                plugin.name
            );
        }
        self.copy_files(&fetched.root, &plugin.name)?;
        plugin.source = fetched.source.spec();
        plugin.commit = fetched.commit.clone();
        plugin.installed_unix = chrono::Local::now().timestamp();
        index.plugins.push(plugin.clone());
        index.plugins.sort_by(|a, b| a.name.cmp(&b.name));
        self.save(&index)?;
        Ok(plugin)
    }

    fn copy_files(&self, root: &Path, name: &str) -> Result<()> {
        let dir = self.plugin_dir(name);
        let temp = self
            .profile_dir
            .join("plugins")
            .join(format!(".new-{}", random_id()));
        if let Err(e) = copy_tree(root, &temp) {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(e);
        }
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("replacing {}", dir.display()))?;
        }
        std::fs::rename(&temp, &dir).with_context(|| format!("writing {}", dir.display()))?;
        Ok(())
    }

    /// Replaces plugin `name`'s files with `fetched` (a newer version) and makes its
    /// offered MCP servers again from the new templates; see [`refresh_offers`].
    pub fn update(
        &self,
        name: &str,
        fetched: &Fetched,
        shares: &mut ShareStore,
    ) -> Result<(Plugin, Changes)> {
        let old = self.get(name)?;
        let Inspection::Plugin(new) = inspect(&fetched.root)? else {
            bail!(
                "{} is a marketplace now, not a plugin",
                fetched.source.spec()
            );
        };
        let mut new = *new;
        new.name = old.name.clone();
        new.enabled = old.enabled;
        new.source = fetched.source.spec();
        new.commit = fetched.commit.clone();
        new.installed_unix = old.installed_unix;
        new.updated_unix = Some(chrono::Local::now().timestamp());
        let mut changes = Changes::default();
        if old.version != new.version && !new.version.is_empty() {
            changes.lines.push(format!(
                "version {} -> {}",
                if old.version.is_empty() {
                    "?"
                } else {
                    &old.version
                },
                new.version
            ));
        }
        let names = |s: &[PluginSkill]| {
            s.iter()
                .map(|k| k.name.clone())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let (before, after) = (names(&old.skills), names(&new.skills));
        for added in after.difference(&before) {
            changes.lines.push(format!("new skill {added}"));
        }
        for gone in before.difference(&after) {
            changes.lines.push(format!("skill {gone} removed"));
        }
        for added in new.mcp.keys().filter(|k| !old.mcp.contains_key(*k)) {
            changes
                .lines
                .push(format!("new MCP server template {added}"));
        }
        self.copy_files(&fetched.root, &new.name)?;
        let mut index = self.load()?;
        if let Some(slot) = index.plugins.iter_mut().find(|p| p.name == new.name) {
            *slot = new.clone();
        }
        self.save(&index)?;
        let more = refresh_offers(self, &new, shares)?;
        changes.shares_changed = more.shares_changed;
        changes.lines.extend(more.lines);
        if changes.lines.is_empty() {
            changes.lines.push("no changes".into());
        }
        Ok((new, changes))
    }

    /// Turns plugin `name` on or off: its skills and its offered MCP servers.
    pub fn set_enabled(
        &self,
        name: &str,
        enabled: bool,
        shares: &mut ShareStore,
    ) -> Result<Changes> {
        let mut index = self.load()?;
        let plugin = index
            .plugins
            .iter_mut()
            .find(|p| p.name == name)
            .with_context(|| format!("there is no plugin '{name}' (see plugin list)"))?;
        plugin.enabled = enabled;
        self.save(&index)?;
        let mut changes = Changes::default();
        for share in &mut shares.shares {
            for (server, def) in share.mcp.iter_mut() {
                if def.from.as_ref().is_some_and(|f| f.plugin == name) && def.plugin_off == enabled
                {
                    def.set_plugin_off(!enabled);
                    changes.shares_changed = true;
                    changes.lines.push(format!(
                        "MCP server {server} in '{}' is {}",
                        share.name,
                        if enabled {
                            "offered again"
                        } else {
                            "no longer offered"
                        }
                    ));
                }
            }
        }
        Ok(changes)
    }

    /// Removes plugin `name`, its files and the MCP servers it offered.
    pub fn remove(&self, name: &str, shares: &mut ShareStore) -> Result<Changes> {
        let mut index = self.load()?;
        let before = index.plugins.len();
        index.plugins.retain(|p| p.name != name);
        if index.plugins.len() == before {
            bail!("there is no plugin '{name}' (see plugin list)");
        }
        self.save(&index)?;
        let mut changes = Changes::default();
        for share in &mut shares.shares {
            let gone: Vec<String> = share
                .mcp
                .iter()
                .filter(|(_, d)| d.from.as_ref().is_some_and(|f| f.plugin == name))
                .map(|(n, _)| n.clone())
                .collect();
            for server in gone {
                share.mcp.remove(&server);
                changes.shares_changed = true;
                changes
                    .lines
                    .push(format!("MCP server {server} removed from '{}'", share.name));
            }
        }
        let _ = std::fs::remove_dir_all(self.plugin_dir(name));
        let _ = std::fs::remove_dir_all(self.data_dir(name));
        Ok(changes)
    }

    /// The skills of enabled plugins: (plugin, skill, its SKILL.md).
    pub fn skills(&self) -> Vec<(String, PluginSkill, PathBuf)> {
        let Ok(index) = self.load() else {
            return Vec::new();
        };
        index
            .plugins
            .into_iter()
            .filter(|p| p.enabled)
            .flat_map(|p| {
                let dir = self.plugin_dir(&p.name);
                p.skills
                    .into_iter()
                    .map(move |s| {
                        let path = dir.join(&s.path);
                        (p.name.clone(), s, path)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The agents of enabled plugins: (plugin, agent, its file).
    pub fn agents(&self) -> Vec<(String, String, PathBuf)> {
        let Ok(index) = self.load() else {
            return Vec::new();
        };
        index
            .plugins
            .into_iter()
            .filter(|p| p.enabled)
            .flat_map(|p| {
                let dir = self.plugin_dir(&p.name);
                p.agents
                    .into_iter()
                    .map(move |a| (p.name.clone(), a.name, dir.join(&a.path)))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Server `server` of plugin `plugin`, filled in for folder `folder` with
    /// `values`; the result remembers where it came from.
    pub fn instantiate(
        &self,
        plugin: &str,
        server: &str,
        folder: &Path,
        values: &BTreeMap<String, String>,
    ) -> Result<McpServer> {
        let p = self.get(plugin)?;
        if !p.enabled {
            bail!("plugin '{plugin}' is turned off; turn it on first");
        }
        let template = p.mcp.get(server).with_context(|| {
            format!(
                "plugin '{plugin}' has no MCP server '{server}' (it has: {})",
                if p.mcp.is_empty() {
                    "none".into()
                } else {
                    p.mcp.keys().cloned().collect::<Vec<_>>().join(", ")
                }
            )
        })?;
        let root = self.plugin_dir(plugin);
        let data = self.data_dir(plugin);
        let mut def = template.instantiate(&Fill {
            plugin_root: Some(&root),
            data_dir: Some(&data),
            folder,
            values,
        })?;
        def.from = Some(McpOrigin {
            plugin: plugin.to_owned(),
            server: server.to_owned(),
            values: values.clone(),
        });
        Ok(def)
    }
}

/// Makes plugin `plugin`'s offered MCP servers again from its current templates,
/// keeping each offer's name, access, tools and values. An offer whose template is
/// gone is removed; one whose command, arguments, environment, URL or headers
/// changed is paused until its owner looks at it and resumes it.
pub fn refresh_offers(
    store: &PluginStore,
    plugin: &Plugin,
    shares: &mut ShareStore,
) -> Result<Changes> {
    let mut changes = Changes::default();
    for share in &mut shares.shares {
        let folder = share.path.clone();
        let mut gone = Vec::new();
        for (name, def) in share.mcp.iter_mut() {
            let Some(origin) = def.from.clone().filter(|f| f.plugin == plugin.name) else {
                continue;
            };
            if !plugin.mcp.contains_key(&origin.server) {
                gone.push(name.clone());
                continue;
            }
            let mut fresh =
                match store.instantiate(&plugin.name, &origin.server, &folder, &origin.values) {
                    Ok(f) => f,
                    Err(e) => {
                        def.set_paused(true);
                        changes.shares_changed = true;
                        changes.lines.push(format!(
                            "MCP server {name} in '{}' is paused: {e:#}",
                            share.name
                        ));
                        continue;
                    }
                };
            fresh.access = def.access;
            fresh.tools = def.tools.clone();
            fresh.description = def.description.clone();
            fresh.paused_as(def);
            fresh.given_from = def.given_from.clone();
            // The owner's rules stay, with any the updated plugin adds.
            fresh.add_rules(&def.arg_rules);
            if !fresh.same_connection(def) {
                fresh.set_paused(true);
                changes.lines.push(format!(
                    "MCP server {name} in '{}' starts differently now ({}): paused until you review and resume it",
                    share.name,
                    fresh.describe()
                ));
            }
            if fresh != *def {
                *def = fresh;
                changes.shares_changed = true;
            }
        }
        for name in gone {
            share.mcp.remove(&name);
            changes.shares_changed = true;
            changes.lines.push(format!(
                "MCP server {name} removed from '{}': the plugin no longer has it",
                share.name
            ));
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const ZIP_URL: &str = "https://example.com/reviewer.zip";

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A Claude Code style plugin: manifest, a skill with a helper file, an MCP
    /// server with a key from userConfig, an agent and a hook.
    fn claude_plugin(dir: &Path) {
        write(
            dir,
            ".claude-plugin/plugin.json",
            r#"{"name": "web-tools", "version": "1.2.0", "description": "Browse and test web apps",
                "userConfig": {"api_key": {"description": "Search API key", "sensitive": true}}}"#,
        );
        write(
            dir,
            "skills/smoke-test/SKILL.md",
            "---\nname: smoke-test\ndescription: >\n  Check a web app's main pages\n  load without errors\n---\n# Smoke test\nOpen each page.",
        );
        write(dir, "skills/smoke-test/pages.txt", "/\n/login\n");
        write(
            dir,
            ".mcp.json",
            r#"{"mcpServers": {
                "browser": {"command": "node", "args": ["${CLAUDE_PLUGIN_ROOT}/server.js", "--root", "${workspaceFolder}"]},
                "search": {"type": "http", "url": "https://search.example.com/mcp", "headers": {"Authorization": "Bearer ${user_config.api_key}"}},
                "socket": {"type": "ws", "url": "wss://x.example.com"}
            }}"#,
        );
        write(
            dir,
            "agents/helper.md",
            "---\nname: helper\ndescription: Checks the site\nskills: [smoke-test]\nmcp-servers: [browser, ghost]\ntools: Read\n---\nHelp.",
        );
        write(dir, "hooks/hooks.json", "{}");
    }

    #[test]
    fn sources_are_folders_github_repositories_or_git_urls() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Source::parse(dir.path().to_str().unwrap()).unwrap(),
            Source::Folder(dir.path().into())
        );
        let gh = Source::parse("acme/tools:plugins/web").unwrap();
        assert_eq!(
            gh,
            Source::Git {
                url: "https://github.com/acme/tools.git".into(),
                path: Some("plugins/web".into()),
                host: Some("github.com".into())
            }
        );
        assert_eq!(gh.spec(), "acme/tools:plugins/web");
        let ghe = Source::parse("acme.ghe.com/team/tools").unwrap();
        assert_eq!(ghe.spec(), "acme.ghe.com/team/tools");
        let url = Source::parse("https://git.example.com/x/y.git#sub").unwrap();
        assert_eq!(url.spec(), "https://git.example.com/x/y.git#sub");
        assert_eq!(
            Source::parse("acme/tools")
                .unwrap()
                .join("./plugins/a")
                .unwrap()
                .spec(),
            "acme/tools:plugins/a"
        );
        for bad in [
            "",
            "nope",
            "acme/tools:../x",
            "http://example.com/x.git",
            "a/b/c/d",
            "acme/.hidden",
        ] {
            assert!(Source::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn archive_sources_round_trip_with_or_without_a_pin() {
        let upper = "AB01".repeat(16);
        let lower = upper.to_ascii_lowercase();
        for (prefix, url) in [
            ("", "https://example.com/files/reviewer.ZiP?version=1"),
            ("zip:", "https://example.com/download?name=reviewer.zip"),
        ] {
            for pin in [None, Some(upper.as_str())] {
                let suffix = pin.map_or_else(String::new, |p| format!("#sha256={p}"));
                let spec = format!("{prefix}{url}{suffix}");
                let source = Source::parse(&spec).unwrap();
                assert_eq!(
                    source,
                    Source::Archive {
                        url: url.into(),
                        sha256: pin.map(|_| lower.clone()),
                    }
                );
                assert_eq!(
                    source.spec(),
                    format!("{prefix}{url}{}", suffix.to_ascii_lowercase())
                );
                assert_eq!(Source::parse(&source.spec()).unwrap(), source);
            }
        }
        assert_eq!(
            Source::parse(&format!("zip:{ZIP_URL}")).unwrap().spec(),
            ZIP_URL
        );
        for git in [
            "https://example.com/download?name=reviewer.zip",
            "https://example.zip",
        ] {
            assert!(matches!(Source::parse(git).unwrap(), Source::Git { .. }));
        }
    }

    #[test]
    fn archive_sources_refuse_http_userinfo_and_bad_fragments() {
        for spec in [
            "http://example.com/reviewer.zip",
            "zip:http://example.com/download",
        ] {
            assert_eq!(
                Source::parse(spec).unwrap_err().to_string(),
                "use https:// for archive URLs"
            );
        }
        for spec in [
            "https://alice@example.com/reviewer.zip",
            "zip:https://:unused@example.com/download",
        ] {
            assert_eq!(
                Source::parse(spec).unwrap_err().to_string(),
                "an archive URL can't include a user name or password"
            );
        }
        for suffix in [
            "#",
            "#skill",
            "#sha256=1234",
            &format!("#sha256={}", "z".repeat(64)),
        ] {
            assert_eq!(
                Source::parse(&format!("{ZIP_URL}{suffix}"))
                    .unwrap_err()
                    .to_string(),
                "an archive URL takes only #sha256= and 64 hexadecimal digits"
            );
        }
    }

    #[test]
    fn archive_source_displays_redact_signed_urls_without_changing_the_spec() {
        let input = format!("{ZIP_URL}?sig={}", "x".repeat(44));
        let spec = Source::parse(&input).unwrap().spec();
        assert_eq!(spec, input);
        assert_eq!(
            display_source(&spec).into_owned(),
            format!("{ZIP_URL}?sig=[REDACTED:azure-sas]")
        );
    }

    #[test]
    fn the_sha256_flag_only_pins_archives_and_must_agree_with_the_fragment() {
        let pin = "CAFE".repeat(16);
        let spec = format!("{ZIP_URL}#sha256={}", pin.to_ascii_lowercase());
        let archive = Source::parse(ZIP_URL).unwrap();
        let pinned = archive.clone().with_sha256(Some(&pin)).unwrap();
        assert_eq!(pinned.spec(), spec);
        assert_eq!(pinned.clone().with_sha256(Some(&pin)).unwrap(), pinned);
        assert!(
            pinned
                .with_sha256(Some(&"0".repeat(64)))
                .unwrap_err()
                .to_string()
                .contains("does not match")
        );
        for invalid in ["abc", &"z".repeat(64)] {
            assert_eq!(
                archive
                    .clone()
                    .with_sha256(Some(invalid))
                    .unwrap_err()
                    .to_string(),
                "--sha256 takes 64 hexadecimal digits"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        for spec in ["acme/tools", dir.path().to_str().unwrap()] {
            assert_eq!(
                Source::parse(spec)
                    .unwrap()
                    .with_sha256(Some(&pin))
                    .unwrap_err()
                    .to_string(),
                "--sha256 is for a .zip archive URL"
            );
        }
    }

    fn archive_writer(files: &[(&str, &str)]) -> zip::ZipWriter<Cursor<Vec<u8>>> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for &(name, text) in files {
            if name.ends_with('/') {
                archive.add_directory(name, options).unwrap();
            } else {
                archive.start_file(name, options).unwrap();
                archive.write_all(text.as_bytes()).unwrap();
            }
        }
        archive
    }

    fn archive_bytes(files: &[(&str, &str)]) -> Vec<u8> {
        archive_writer(files).finish().unwrap().into_inner()
    }

    async fn fetch_zip(source: &Source, store: &PluginStore, bytes: Vec<u8>) -> Result<Fetched> {
        fetch_with(source, &store.staging(), None, async move |url: Url| {
            assert!(url.fragment().is_none(), "the pin isn't sent to the server");
            Ok(bytes)
        })
        .await
    }

    fn assert_staging_empty(store: &PluginStore) {
        let staging = store.staging();
        assert!(!staging.exists() || std::fs::read_dir(staging).unwrap().next().is_none());
    }

    fn assert_nothing_imported(store: &PluginStore) {
        assert!(!store.index_path().exists());
        assert!(!store.plugin_dir("reviewer").exists());
        assert_staging_empty(store);
    }

    /// A plugin of a private repository isn't fetched as nobody when its account gives no token.
    #[tokio::test]
    async fn a_git_fetch_says_when_its_account_gives_no_token() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginStore::new(dir.path());
        let gh = crate::gh_auth::GhCli::with_program(dir.path().join("missing"), Vec::new())
            .with_locks(dir.path().join("locks"));
        let creds = crate::github::GithubCredentials {
            user: "octo".into(),
            host: "github.invalid".into(),
            token: crate::github::AccountToken::Gh(gh),
        };
        let source = Source::Git {
            url: "https://github.invalid/acme/tools".into(),
            path: None,
            host: Some("github.invalid".into()),
        };
        let fetched = fetch(&source, &store.staging(), Some(&creds)).await;
        let error = format!("{:#}", fetched.err().unwrap());
        assert!(
            error.starts_with("couldn't fetch https://github.invalid/acme/tools: ")
                && error.contains("running the GitHub CLI"),
            "{error}"
        );
        assert_staging_empty(&store);
    }

    #[tokio::test]
    async fn an_agent_plugins_archive_imports_its_skill_and_mcp_template() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginStore::new(dir.path());
        let bytes = archive_bytes(&[
            (
                "plugin.json",
                r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"deploy-kit"}"#,
            ),
            ("skills/a/SKILL.md", "Check the deployment."),
            (
                "mcp.json",
                r#"{"mcpServers":{"cloud":{"type":"streamable-http","url":"https://c.example.com/mcp"}}}"#,
            ),
            ("hooks/hooks.json", "{}"),
        ]);
        let fetched = fetch_zip(&Source::parse(ZIP_URL).unwrap(), &store, bytes)
            .await
            .unwrap();
        let plugin = store.install(&fetched, None).unwrap();
        assert_eq!(plugin.name, "deploy-kit");
        assert_eq!(plugin.format, "Agent Plugins");
        assert_eq!(plugin.skills.len(), 1);
        assert_eq!(plugin.skills[0].name, "a");
        assert_eq!(plugin.skills[0].path, "skills/a/SKILL.md");
        assert_eq!(
            plugin.mcp["cloud"].url.as_deref(),
            Some("https://c.example.com/mcp")
        );
        assert!(
            plugin
                .notes
                .iter()
                .any(|note| note.contains("hooks (they never run here)"))
        );
        drop(fetched);
        assert_staging_empty(&store);
        let installed_skill = store.plugin_dir("deploy-kit").join("skills/a/SKILL.md");
        assert_eq!(
            std::fs::read_to_string(installed_skill).unwrap(),
            "Check the deployment."
        );
    }

    #[tokio::test]
    async fn a_single_folder_in_an_archive_names_the_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginStore::new(dir.path());
        let bytes = archive_bytes(&[("review/SKILL.md", "Review the changes.")]);
        let fetched = fetch_zip(&Source::parse(ZIP_URL).unwrap(), &store, bytes)
            .await
            .unwrap();
        let plugin = store.install(&fetched, None).unwrap();
        assert_eq!(plugin.name, "review");
        assert_eq!(plugin.skills.len(), 1);
        assert_eq!(plugin.skills[0].path, "SKILL.md");
    }

    #[tokio::test]
    async fn a_root_skill_in_an_archive_uses_the_archive_name() {
        for (spec, name) in [
            (
                "https://example.com/tools/Team-Review.ZIP?version=2",
                "team-review",
            ),
            ("zip:https://example.com/download", "download"),
            ("https://example.com/.zip", "plugin"),
            #[cfg(windows)]
            ("https://example.com/NUL.zip", "plugin"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = PluginStore::new(dir.path());
            let bytes = archive_bytes(&[("SKILL.md", "Review the changes.")]);
            let fetched = fetch_zip(&Source::parse(spec).unwrap(), &store, bytes)
                .await
                .unwrap();
            let plugin = store.install(&fetched, None).unwrap();
            assert_eq!(plugin.name, name);
            assert_eq!(plugin.skills.len(), 1);
            assert_eq!(plugin.skills[0].name, name);
        }
    }

    #[tokio::test]
    async fn an_archive_pin_must_match_before_import() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginStore::new(dir.path());
        let bytes = archive_bytes(&[("SKILL.md", "Review the changes.")]);
        let got = sha256_hex(&bytes);
        let expected = sha256_hex(b"different bytes");
        let wrong = Source::parse(&format!("{ZIP_URL}#sha256={expected}")).unwrap();
        let error = fetch_zip(&wrong, &store, bytes.clone()).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("the archive's SHA-256 is {got}, not {expected}; nothing was imported")
        );
        assert_nothing_imported(&store);
        let spec = format!("{ZIP_URL}#sha256={got}");
        let fetched = fetch_zip(&Source::parse(&spec).unwrap(), &store, bytes)
            .await
            .unwrap();
        let plugin = store.install(&fetched, None).unwrap();
        assert_eq!(plugin.source, spec);
        assert!(store.plugin_dir("reviewer").join("SKILL.md").is_file());
    }

    #[tokio::test]
    async fn archives_refuse_unsafe_paths_and_links_and_leave_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginStore::new(dir.path());
        let source = Source::parse(ZIP_URL).unwrap();
        let skill = ("SKILL.md", "Review the changes.");
        let mut linked = archive_writer(&[skill]);
        linked
            .add_symlink("link", "SKILL.md", zip::write::SimpleFileOptions::default())
            .unwrap();
        let archive_bytes = |files: &[(&'static str, &str); 2]| (archive_bytes(files), files[1].0);
        for ((bytes, name), reason) in [
            (
                archive_bytes(&[skill, ("../evil", "ignored")]),
                "has an unsafe path",
            ),
            (
                archive_bytes(&[skill, ("/abs", "ignored")]),
                "has an unsafe path",
            ),
            (
                (linked.finish().unwrap().into_inner(), "link"),
                "is a symbolic link",
            ),
        ] {
            let err = fetch_zip(&source, &store, bytes).await.unwrap_err();
            assert_eq!(
                err.to_string(),
                format!(r#"archive entry "{name}" {reason}"#)
            );
            assert_nothing_imported(&store);
        }
    }

    #[test]
    fn archive_limits_count_files_and_bytes_written() {
        let dir = tempfile::tempdir().unwrap();
        let archive = archive_bytes(&[("docs/", ""), ("a", "abc"), ("b", "de")]);
        unpack_archive(&archive, &dir.path().join("exact"), 2, 5).unwrap();

        let root = dir.path().join("too-many-files");
        let err = unpack_archive(&archive, &root, 1, 5).unwrap_err();
        assert_eq!(err.to_string(), "the archive has more than 1 files");
        assert!(!root.join("b").exists());

        let root = dir.path().join("too-many-bytes");
        let err = unpack_archive(&archive, &root, 2, 4).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the archive has more than 4 bytes of files"
        );
        assert_eq!(std::fs::read_to_string(root.join("a")).unwrap(), "abc");
        assert_eq!(std::fs::read_to_string(root.join("b")).unwrap(), "d");
    }

    #[tokio::test]
    async fn an_archive_marketplace_is_refused_and_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginStore::new(dir.path());
        let source = Source::parse(ZIP_URL).unwrap();
        for path in [
            "marketplace.json",
            ".github/plugin/marketplace.json",
            "catalog/.github/plugin/marketplace.json",
        ] {
            let bytes = archive_bytes(&[(
                path,
                r#"{"name":"acme","plugins":[{"name":"review","source":"./plugins/review"}]}"#,
            )]);
            let err = fetch_zip(&source, &store, bytes).await.unwrap_err();
            assert_eq!(
                err.to_string(),
                "a .zip archive holds one plugin, not a marketplace"
            );
            assert_nothing_imported(&store);
        }
    }

    #[tokio::test]
    async fn an_archive_update_rechecks_its_saved_pin_and_keeps_the_installed_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginStore::new(dir.path());
        let original = archive_bytes(&[("SKILL.md", "Original instructions.")]);
        let expected = sha256_hex(&original);
        let source = Source::parse(ZIP_URL)
            .unwrap()
            .with_sha256(Some(&expected))
            .unwrap();
        let fetched = fetch_zip(&source, &store, original).await.unwrap();
        store.install(&fetched, None).unwrap();
        drop(fetched);
        let installed_index = std::fs::read(store.index_path()).unwrap();

        let changed = archive_bytes(&[("SKILL.md", "Changed instructions.")]);
        let got = sha256_hex(&changed);
        let update = async {
            let old = store.get("reviewer")?;
            let fetched = fetch_zip(&Source::parse(&old.source)?, &store, changed).await?;
            let mut shares = ShareStore::with_data(dir.path().join("data"));
            store.update(&old.name, &fetched, &mut shares)
        }
        .await;
        assert_eq!(
            update.unwrap_err().to_string(),
            format!("the archive's SHA-256 is {got}, not {expected}; nothing was imported")
        );
        assert_eq!(std::fs::read(store.index_path()).unwrap(), installed_index);
        let installed = store.plugin_dir("reviewer").join("SKILL.md");
        assert_eq!(
            std::fs::read_to_string(installed).unwrap(),
            "Original instructions."
        );
        assert_staging_empty(&store);
    }

    #[test]
    fn plugins_are_inspected_in_every_layout_and_import_runs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("web-tools");
        claude_plugin(&src);
        let Inspection::Plugin(p) = inspect(&src).unwrap() else {
            panic!()
        };
        assert_eq!(
            (p.name.as_str(), p.version.as_str(), p.format.as_str()),
            ("web-tools", "1.2.0", "Claude Code plugin")
        );
        assert_eq!(p.skills.len(), 1);
        assert_eq!(
            p.skills[0].description,
            "Check a web app's main pages load without errors"
        );
        assert_eq!(p.skills[0].path, "skills/smoke-test/SKILL.md");
        assert_eq!(p.mcp.keys().collect::<Vec<_>>(), ["browser", "search"]);
        let search = &p.mcp["search"];
        assert_eq!(search.inputs.len(), 1);
        assert!(search.inputs[0].secret && search.inputs[0].description == "Search API key");
        let notes = p.notes.join("\n");
        assert!(
            notes.contains("Not used here: hooks (they never run here)"),
            "{notes}"
        );
        // Its agent, with the skills it follows and the MCP servers it uses.
        assert_eq!(
            p.agents,
            [PluginAgent {
                name: "helper".into(),
                description: "Checks the site".into(),
                path: "agents/helper.md".into(),
                skills: vec!["smoke-test".into()],
                mcp: vec!["browser".into(), "ghost".into()],
            }]
        );
        assert!(
            notes.contains(
                "agent 'helper' uses MCP server 'ghost', which this plugin doesn't bring"
            ),
            "{notes}"
        );
        assert!(
            notes.contains("agent 'helper': its tools list is left out"),
            "{notes}"
        );
        assert!(notes.contains("socket: left out: WebSocket"), "{notes}");
        assert!(
            notes.contains("only SKILL.md's text reaches peers, not its 1 other file"),
            "{notes}"
        );

        // Agent Plugins: root plugin.json with $schema, skills/ and mcp.json only.
        let ap = dir.path().join("ap");
        write(
            &ap,
            "plugin.json",
            r#"{"$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json", "name": "deploy-kit"}"#,
        );
        write(
            &ap,
            "skills/deploy/SKILL.md",
            "---\nname: deploy\ndescription: Deploy safely\n---\nSteps.",
        );
        write(
            &ap,
            "mcp.json",
            r#"{"$schema": "x", "mcpServers": {"cloud": {"type": "streamable-http", "url": "https://c.example.com/mcp"}}}"#,
        );
        write(
            &ap,
            ".mcp.json",
            r#"{"mcpServers": {"ignored": {"command": "x"}}}"#,
        );
        let Inspection::Plugin(ap) = inspect(&ap).unwrap() else {
            panic!()
        };
        assert_eq!(ap.format, "Agent Plugins");
        assert_eq!(ap.mcp.keys().collect::<Vec<_>>(), ["cloud"]);

        // A bare folder of skills; a marketplace; nothing usable.
        let bare = dir.path().join("my skills");
        write(&bare, "skills/house-style/SKILL.md", "Write plainly.");
        let Inspection::Plugin(bare) = inspect(&bare).unwrap() else {
            panic!()
        };
        assert_eq!(
            (bare.name.as_str(), bare.skills[0].name.as_str()),
            ("my-skills", "house-style")
        );
        let market = dir.path().join("market");
        write(
            &market,
            ".github/plugin/marketplace.json",
            r#"{"name": "acme", "owner": {"name": "Acme"}, "plugins": [
                {"name": "web-tools", "description": "Web", "source": "./plugins/web-tools"},
                {"name": "remote", "source": {"source": "github", "repo": "acme/remote"}},
                {"name": "odd", "source": {"source": "npm", "package": "x"}}]}"#,
        );
        let Inspection::Marketplace { name, plugins } = inspect(&market).unwrap() else {
            panic!()
        };
        assert_eq!(name, "acme");
        assert_eq!(
            plugins[0].source,
            MarketSource::Relative("./plugins/web-tools".into())
        );
        assert_eq!(plugins[1].source, MarketSource::Other("acme/remote".into()));
        assert!(matches!(plugins[2].source, MarketSource::Unsupported(_)));
        let empty = dir.path().join("empty");
        write(&empty, "plugin.json", r#"{"name": "hooks-only"}"#);
        write(&empty, "hooks.json", "{}");
        let err = inspect(&empty).unwrap_err().to_string();
        assert!(err.contains("no skills") && err.contains("hooks"), "{err}");
    }

    #[tokio::test]
    async fn microsofts_work_iq_plugin_offers_work_iq_through_the_agents_own_gateway() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("workiq");
        // The shape of microsoft/work-iq:plugins/workiq.
        write(
            &src,
            ".github/plugin/plugin.json",
            r#"{"name": "workiq", "version": "3.0.0", "description": "WorkIQ for Microsoft 365", "skills": "./skills/"}"#,
        );
        write(
            &src,
            "skills/workiq/SKILL.md",
            "---\nname: workiq\ndescription: Find evidence in Microsoft 365 with retrieve\n---\nUse retrieve.",
        );
        write(
            &src,
            ".mcp.json",
            r#"{"mcpServers": {"workiq": {"type": "http", "url": "https://workiq.svc.cloud.microsoft/mcp",
                "oauthClientId": "ba081686-5d24-4bc6-a0d6-d034ecffed87", "oauthPublicClient": true,
                "auth": {"redirectPort": 12798}}}}"#,
        );
        let Inspection::Plugin(p) = inspect(&src).unwrap() else {
            panic!()
        };
        assert_eq!(p.skills.len(), 1, "its skills are kept");
        let template = &p.mcp["workiq"];
        assert!(template.workiq && template.url.is_none() && template.inputs.is_empty());
        let notes = p.notes.join("\n");
        assert!(
            notes.contains("Work IQ, offered through this agent's own Work IQ sign-in"),
            "{notes}"
        );
        assert!(!notes.contains("sign-in helpers aren't used"), "{notes}");

        // The CLI's server is Work IQ too; another server isn't.
        let (cli, _) = crate::mcp::parse_config(
            &serde_json::json!({"mcpServers": {
                "workiq": {"command": "npx", "args": ["-y", "@microsoft/workiq@latest", "mcp"]},
                "local": {"command": "workiq.cmd", "args": ["mcp"]},
                "other": {"command": "npx", "args": ["-y", "@acme/mcp"]}
            }}),
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(cli["workiq"].workiq && cli["local"].workiq && !cli["other"].workiq);

        // Offered in a folder, it is this agent's Work IQ server, named workiq.
        let store = PluginStore::new(dir.path().join("profile"));
        let fetched = fetch(
            &Source::parse(src.to_str().unwrap()).unwrap(),
            &store.staging(),
            None,
        )
        .await
        .unwrap();
        store.install(&fetched, None).unwrap();
        let app = dir.path().join("app");
        std::fs::create_dir(&app).unwrap();
        let mut shares = ShareStore::with_data(dir.path().join("data"));
        shares.add("app", &app, crate::Access::ReadOnly).unwrap();
        let server = store
            .instantiate("workiq", "workiq", &app, &BTreeMap::new())
            .unwrap();
        assert!(server.workiq && server.url.is_none() && server.headers.is_empty());
        assert_eq!(server.from.as_ref().unwrap().plugin, "workiq");
        let err = shares
            .add_mcp("app", "m365", server.clone())
            .unwrap_err()
            .to_string();
        assert!(err.contains("is called 'workiq'"), "{err}");
        shares.add_mcp("app", "workiq", server).unwrap();
    }

    #[tokio::test]
    async fn plugins_install_offer_update_disable_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("web-tools");
        claude_plugin(&src);
        write(&src, "server.js", "// a server\n");
        let profile = dir.path().join("profile");
        let store = PluginStore::new(&profile);
        let fetched = fetch(
            &Source::parse(src.to_str().unwrap()).unwrap(),
            &store.staging(),
            None,
        )
        .await
        .unwrap();
        let plugin = store.install(&fetched, None).unwrap();
        assert!(store.plugin_dir("web-tools").join("server.js").is_file());
        assert!(store.install(&fetched, None).is_err(), "names are unique");
        assert_eq!((store.skills().len(), store.agents().len()), (1, 1));
        let source = plain(src.canonicalize().unwrap());
        assert_eq!(plugin.source, source.display().to_string());

        // Offer the browser in a folder: placeholders filled, origin remembered.
        let app = dir.path().join("app");
        std::fs::create_dir(&app).unwrap();
        let mut shares = ShareStore::with_data(dir.path().join("data"));
        shares.add("app", &app, crate::Access::Full).unwrap();
        let folder = shares.get("app").unwrap().path.clone();
        let browser = store
            .instantiate("web-tools", "browser", &folder, &BTreeMap::new())
            .unwrap();
        let root = store.plugin_dir("web-tools");
        assert_eq!(browser.args[0], format!("{}/server.js", root.display()));
        assert_eq!(browser.args[2], folder.display().to_string());
        assert_eq!(browser.env["PLUGIN_ROOT"], root.display().to_string());
        shares.add_mcp("app", "browser", browser).unwrap();
        let err = store
            .instantiate("web-tools", "search", &folder, &BTreeMap::new())
            .unwrap_err();
        assert!(
            err.to_string().contains("needs a value for api_key"),
            "{err}"
        );
        let key = BTreeMap::from([("api_key".to_owned(), "k-123".to_owned())]);
        let search = store
            .instantiate("web-tools", "search", &folder, &key)
            .unwrap();
        assert_eq!(search.headers["Authorization"], "Bearer k-123");
        shares.add_mcp("app", "search", search).unwrap();

        // Turning it off hides its skills and agents and stops offering its servers.
        let off = store.set_enabled("web-tools", false, &mut shares).unwrap();
        assert!(off.shares_changed && store.skills().is_empty() && store.agents().is_empty());
        assert!(
            shares.visible(&["app".into()], crate::Access::Full)[0]
                .mcp
                .is_empty()
        );
        store.set_enabled("web-tools", true, &mut shares).unwrap();
        assert_eq!(
            shares.visible(&["app".into()], crate::Access::Full)[0].mcp,
            ["browser", "search"]
        );

        // An update that changes how a server starts pauses it; a removed one goes.
        write(
            &src,
            ".mcp.json",
            r#"{"mcpServers": {"browser": {"command": "node", "args": ["${CLAUDE_PLUGIN_ROOT}/server2.js"]}}}"#,
        );
        let fetched = fetch(
            &Source::parse(src.to_str().unwrap()).unwrap(),
            &store.staging(),
            None,
        )
        .await
        .unwrap();
        let (_, changes) = store.update("web-tools", &fetched, &mut shares).unwrap();
        let text = changes.lines.join("\n");
        assert!(
            text.contains("browser in 'app' starts differently now"),
            "{text}"
        );
        assert!(text.contains("search removed from 'app'"), "{text}");
        let app_share = shares.get("app").unwrap();
        assert!(app_share.mcp["browser"].paused && !app_share.mcp.contains_key("search"));

        let removed = store.remove("web-tools", &mut shares).unwrap();
        assert!(removed.lines.iter().any(|l| l.contains("browser removed")));
        assert!(!store.plugin_dir("web-tools").exists() && store.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn git_sources_are_cloned_and_marketplace_entries_resolved() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        claude_plugin(&repo.join("plugins/web-tools"));
        write(
            &repo,
            ".claude-plugin/marketplace.json",
            r#"{"name": "acme", "owner": {"name": "Acme"}, "plugins": [{"name": "web-tools", "source": "./plugins/web-tools"}]}"#,
        );
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "core.safecrlf=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                ok.status.success(),
                "{}",
                String::from_utf8_lossy(&ok.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "init",
        ]);
        let url = format!("file://{}", repo.display().to_string().replace('\\', "/"));
        let store = PluginStore::new(dir.path().join("profile"));
        let market = fetch(&Source::parse(&url).unwrap(), &store.staging(), None)
            .await
            .unwrap();
        assert!(market.commit.as_deref().is_some_and(|c| c.len() == 40));
        let Inspection::Marketplace { plugins, .. } = inspect(&market.root).unwrap() else {
            panic!()
        };
        let entry = market
            .entry(&plugins[0], &store.staging(), None)
            .await
            .unwrap();
        let plugin = store.install(&entry, None).unwrap();
        assert_eq!(plugin.source, format!("{url}#plugins/web-tools"));
        assert_eq!(plugin.commit, market.commit);
        let staged = market.root.clone();
        drop(entry);
        drop(market);
        assert!(!staged.exists(), "the clone is removed after review");
    }
}
