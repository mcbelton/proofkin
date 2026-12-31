//! The small artifacts of a failed GitHub Actions job's run, which a CI-fix round saves for its
//! model with the job's log (issue #1657): their text files, redacted as the log is, in
//! `.proofkin-tmp/ci/artifacts/<artifact>/` of the round's checkout. An artifact too big isn't
//! downloaded, and the files that aren't text or are too big aren't saved: the round's prompt
//! names them as skipped.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::{Cursor, Read};
use std::num::NonZeroU64;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt as _;

use super::{CI_FOLDER, SavedFile, safe_name, windows_device};
use crate::github::{GithubCredentials, Repo};
use crate::llm::policy::TEMP_DIR;
use crate::tracker::GhApi;

/// A round downloads a run's artifacts, the smallest first, while their zips come to at most
/// this many bytes: an artifact that would take it past them isn't downloaded.
const DOWNLOAD_MAX_BYTES: u64 = 10 << 20;

/// The biggest file of an artifact a round saves: it stops reading a file there.
const FILE_MAX_BYTES: u64 = 1 << 20;

/// The most bytes of artifacts' files a round saves, all together, ...
const SAVED_MAX_BYTES: u64 = 20 << 20;

/// ... and the most files.
const SAVED_MAX_FILES: usize = 50;

/// The files of an artifact a round saves, by their extensions: text.
const TEXT_FILES: [&str; 5] = ["md", "json", "txt", "log", "xml"];

/// The folder in the round's CI folder where it saves the artifacts' files.
const ARTIFACTS_FOLDER: &str = "artifacts";

/// How many of the files of an artifact skipped for one reason the prompt names.
const NAMED: usize = 5;

/// The most characters of a name, or of GitHub's words, the prompt shows.
const NAME_CHARS: usize = 100;
const SAID_CHARS: usize = 200;

/// How long a round waits for each answer to an artifact's download, and how many redirects
/// it follows.
const DOWNLOAD_WAIT: Duration = Duration::from_secs(120);
const REDIRECTS: usize = 3;

/// The most time a round spends downloading a run's artifacts: it downloads none after it.
const ARTIFACTS_WAIT: Duration = Duration::from_secs(5 * 60);

/// The longest path in an artifact, in characters, of a file a round saves.
const PATH_CHARS: usize = 150;

/// What a CI-fix round read of a failed run's artifacts (see [`read`]): the files it saves for
/// its model, and what it skipped.
#[derive(Debug, Clone, Default)]
pub(crate) struct Artifacts {
    /// Each artifact it downloaded, with the files it saves of it.
    downloaded: Vec<Artifact>,
    /// What it skipped, each as the prompt says it after "Skipped": "artifact `ux-report`
    /// (48.2 MiB), not downloaded: …".
    skipped: Vec<String>,
    /// How many files it saves of all the artifacts, and how many bytes.
    files: usize,
    bytes: u64,
}

/// An artifact a round downloaded, and the files it saves of it.
#[derive(Debug, Clone)]
struct Artifact {
    /// Its name, as the prompt shows it (see [`plain`]).
    name: String,
    /// Its folder in `.proofkin-tmp/ci/artifacts/` (see [`Artifacts::folder`]).
    folder: String,
    /// The files the round saves: each one's path in the folder, with forward slashes, and its
    /// text, redacted.
    files: Vec<(String, String)>,
}

/// Why a round doesn't save a file of an artifact, in the order the prompt says them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Skip {
    /// Its name isn't a plain relative path (see [`plain_path`]): it is refused.
    Unsafe,
    /// Its path is longer than [`PATH_CHARS`].
    Long,
    Link,
    /// It isn't text: a screenshot, a trace, a zip.
    Binary,
    /// It is bigger than [`FILE_MAX_BYTES`].
    Big,
    /// A file saved before has its name, as a file system that ignores case sees it.
    Taken,
    /// The round saves [`SAVED_MAX_FILES`] files already.
    Files,
    /// It would take the round past [`SAVED_MAX_BYTES`].
    Bytes,
    Unreadable,
}

impl Skip {
    /// Why, as the prompt says it.
    fn why(self) -> String {
        match self {
            Skip::Unsafe => "not a plain relative path".to_owned(),
            Skip::Long => format!("a path over {PATH_CHARS} characters"),
            Skip::Link => "a link".to_owned(),
            Skip::Binary => "not text".to_owned(),
            Skip::Big => format!("over {}", size(FILE_MAX_BYTES)),
            Skip::Taken => "named like a file saved before".to_owned(),
            Skip::Files => format!("past the {SAVED_MAX_FILES} files a round saves"),
            Skip::Bytes => format!("past the {} of files a round saves", size(SAVED_MAX_BYTES)),
            Skip::Unreadable => "unreadable".to_owned(),
        }
    }
}

/// The small artifacts of run `run` of `repo`, read with `creds`: those GitHub lists for the
/// run, downloaded from its REST API (see [`listed`]). It doesn't fail: what it couldn't read,
/// it says it skipped.
pub(super) async fn read(repo: &Repo, creds: &GithubCredentials, run: NonZeroU64) -> Artifacts {
    let endpoint = format!(
        "repos/{}/actions/runs/{run}/artifacts?per_page=100",
        repo.slug
    );
    match GhApi::new(creds.clone()).rest("GET", &endpoint, None).await {
        Ok(listing) => {
            let api = crate::account_proof::api_base(&repo.host);
            listed(&listing, &api, &repo.slug, creds).await
        }
        Err(error) => Artifacts {
            skipped: vec![format!(
                "the run's artifacts: GitHub didn't list them ({})",
                plain(&format!("{error:#}"), SAID_CHARS)
            )],
            ..Artifacts::default()
        },
    }
}

/// The artifacts `listing`, GitHub's list of a run's, names: downloaded from GitHub's REST API
/// at `api` for repository `slug` with `creds`, whose token each download reads, the smallest
/// first, while they come to at most [`DOWNLOAD_MAX_BYTES`] and within [`ARTIFACTS_WAIT`]. A
/// bigger one isn't downloaded.
async fn listed(listing: &Value, api: &str, slug: &str, creds: &GithubCredentials) -> Artifacts {
    /// An artifact as GitHub lists it.
    #[derive(Deserialize)]
    struct Listed {
        id: u64,
        name: String,
        size_in_bytes: u64,
        #[serde(default)]
        expired: bool,
    }
    let mut read = Artifacts::default();
    let Ok(mut artifacts) = Vec::<Listed>::deserialize(&listing["artifacts"]) else {
        read.skipped
            .push("the run's artifacts: GitHub's list of them couldn't be read".to_owned());
        return read;
    };
    let listed = artifacts.len() as u64;
    if let Some(more) = listing["total_count"]
        .as_u64()
        .and_then(|total| total.checked_sub(listed))
        .filter(|more| *more > 0)
    {
        read.skipped.push(format!(
            "{more} more artifacts of the run: GitHub listed only {listed}"
        ));
    }
    artifacts.sort_by_key(|artifact| artifact.size_in_bytes);
    let mut left = DOWNLOAD_MAX_BYTES;
    let until = tokio::time::Instant::now() + ARTIFACTS_WAIT;
    for artifact in artifacts {
        let name = plain(&artifact.name, NAME_CHARS);
        if artifact.expired {
            read.skipped
                .push(format!("artifact `{name}`, not downloaded: it expired"));
        } else if artifact.size_in_bytes > left {
            read.skipped.push(format!(
                "artifact `{name}` ({}), not downloaded: a round downloads at most {} of \
                 artifacts",
                size(artifact.size_in_bytes),
                size(DOWNLOAD_MAX_BYTES)
            ));
        } else {
            let downloading = download(api, slug, artifact.id, creds, left);
            match tokio::time::timeout_at(until, downloading).await {
                Ok(Ok(zip)) => {
                    left = left.saturating_sub(zip.len() as u64);
                    read.unpack(&artifact.name, &zip);
                }
                Ok(Err(error)) => read.skipped.push(format!(
                    "artifact `{name}`: its download failed ({})",
                    plain(&format!("{error:#}"), SAID_CHARS)
                )),
                Err(_) => read.skipped.push(format!(
                    "artifact `{name}`, not downloaded: a round spends at most {} on artifacts",
                    crate::check_history::span(
                        u64::try_from(ARTIFACTS_WAIT.as_millis()).unwrap_or(u64::MAX)
                    )
                )),
            }
        }
    }
    read
}

/// The zip of artifact `id` of repository `slug`, of at most `limit` bytes, from GitHub's REST
/// API at `api` with the token of `creds`. GitHub answers with a redirect to where it keeps the
/// zip, at an address signed for the download: the round asks there without the token, which
/// only GitHub's API gets.
async fn download(
    api: &str,
    slug: &str,
    id: u64,
    creds: &GithubCredentials,
    limit: u64,
) -> Result<Vec<u8>> {
    let http = crate::workiq::client::http_client_builder(DOWNLOAD_WAIT)?
        .user_agent(concat!("proofkin/", env!("CARGO_PKG_VERSION")))
        // Tests answer as GitHub on this machine, over plain HTTP.
        .https_only(api.starts_with("https://"))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("could not build the HTTP client")?;
    let refused = |answer: &reqwest::Response| answer.status() == reqwest::StatusCode::UNAUTHORIZED;
    let mut answer = creds
        .call(refused, |token| {
            let asked = http
                .get(format!("{api}/repos/{slug}/actions/artifacts/{id}/zip"))
                .bearer_auth(token)
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .send();
            async move { Ok(asked.await.map_err(reqwest::Error::without_url)?) }
        })
        .await?;
    for _ in 0..REDIRECTS {
        if !answer.status().is_redirection() {
            break;
        }
        let to = answer
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|to| to.to_str().ok())
            .and_then(|to| answer.url().join(to).ok())
            .context("GitHub redirected the download to no valid address")?;
        // Without the token.
        answer = http
            .get(to)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
    }
    let status = answer.status();
    ensure!(status.is_success(), "HTTP {status}");
    crate::upgrade::read_bounded(answer, usize::try_from(limit)?).await
}

/// The zip of artifact `name` of run `run` of repository `slug`, read with `creds` from the
/// REST API of their host, of at most `limit` bytes: none when GitHub lists no such artifact
/// for the run. One that expired, or is bigger, fails. Fix main first reads the UX check's
/// report so (#2617).
pub(crate) async fn named_zip(
    creds: &GithubCredentials,
    slug: &str,
    run: u64,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>> {
    #[derive(Deserialize)]
    struct Listed {
        id: u64,
        name: String,
        size_in_bytes: u64,
        #[serde(default)]
        expired: bool,
    }
    let endpoint = format!("repos/{slug}/actions/runs/{run}/artifacts?per_page=100");
    let listing = GhApi::new(creds.clone())
        .rest("GET", &endpoint, None)
        .await?;
    let listed = Vec::<Listed>::deserialize(&listing["artifacts"])
        .context("GitHub's list of the run's artifacts couldn't be read")?;
    let Some(artifact) = listed.into_iter().find(|artifact| artifact.name == name) else {
        return Ok(None);
    };
    ensure!(!artifact.expired, "it expired");
    ensure!(
        artifact.size_in_bytes <= limit,
        "it is {}, more than the {} read",
        size(artifact.size_in_bytes),
        size(limit)
    );
    let api = crate::account_proof::api_base(&creds.host);
    let downloading = download(&api, slug, artifact.id, creds, limit);
    tokio::time::timeout(DOWNLOAD_WAIT, downloading)
        .await
        .context("its download took too long")?
        .map(Some)
}

/// Text file `path` of an artifact's zip `bytes`, of at most [`FILE_MAX_BYTES`], redacted:
/// none when the zip has no such file. A zip it can't read, or a bigger file, fails.
pub(crate) fn zip_text(bytes: &[u8], path: &str) -> Result<Option<String>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).context("not a zip")?;
    let Ok(entry) = zip.by_name(path) else {
        return Ok(None);
    };
    let data = read_capped(entry, FILE_MAX_BYTES)
        .context("unreadable")?
        .with_context(|| format!("{path} is more than {}", size(FILE_MAX_BYTES)))?;
    Ok(Some(
        crate::redact::redact(&String::from_utf8_lossy(&data)).0,
    ))
}

impl Artifacts {
    /// What the round skipped, each as the prompt says it after "Skipped".
    pub(super) fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Reads the files of artifact `name`'s zip `bytes` that the round saves in the artifact's
    /// folder: its text files, at plain relative paths (see [`plain_path`]), each of at most
    /// [`FILE_MAX_BYTES`], redacted, while the round's files stay within [`SAVED_MAX_FILES`]
    /// and [`SAVED_MAX_BYTES`]. It notes the others as skipped, and why.
    fn unpack(&mut self, name: &str, bytes: &[u8]) {
        let shown = plain(name, NAME_CHARS);
        let mut zip = match zip::ZipArchive::new(Cursor::new(bytes)) {
            Ok(zip) => zip,
            Err(error) => {
                let said = plain(&error.to_string(), SAID_CHARS);
                self.skipped
                    .push(format!("artifact `{shown}`: not a zip ({said})"));
                return;
            }
        };
        let mut artifact = Artifact {
            name: shown,
            folder: self.folder(name),
            files: Vec::new(),
        };
        let mut taken = Taken::default();
        let mut notes = BTreeMap::new();
        for index in 0..zip.len() {
            let Ok(mut entry) = zip.by_index(index) else {
                note(
                    &mut notes,
                    Skip::Unreadable,
                    &format!("entry {}", index + 1),
                );
                continue;
            };
            if entry.is_dir() {
                continue;
            }
            let (name, decoded) = match entry.name() {
                Ok(name) => (name.to_string(), true),
                Err(_) => (
                    String::from_utf8_lossy(entry.name_raw()).into_owned(),
                    false,
                ),
            };
            let link = entry
                .unix_mode()
                .is_some_and(|mode| mode & 0o170_000 == 0o120_000);
            let file = 'file: {
                let Some(path) = plain_path(&name).filter(|_| decoded) else {
                    break 'file Err(Skip::Unsafe);
                };
                if path.chars().count() > PATH_CHARS {
                    break 'file Err(Skip::Long);
                }
                if link {
                    break 'file Err(Skip::Link);
                }
                if !is_text(&path) {
                    break 'file Err(Skip::Binary);
                }
                if entry.size() > FILE_MAX_BYTES {
                    break 'file Err(Skip::Big);
                }
                if self.files == SAVED_MAX_FILES {
                    break 'file Err(Skip::Files);
                }
                let data = match read_capped(&mut entry, FILE_MAX_BYTES) {
                    Ok(Some(data)) => data,
                    Ok(None) => break 'file Err(Skip::Big),
                    Err(_) => break 'file Err(Skip::Unreadable),
                };
                if data.contains(&0) {
                    break 'file Err(Skip::Binary);
                }
                let text = crate::redact::redact(&String::from_utf8_lossy(&data)).0;
                if self.bytes + text.len() as u64 > SAVED_MAX_BYTES {
                    break 'file Err(Skip::Bytes);
                }
                if !taken.claim(&path) {
                    break 'file Err(Skip::Taken);
                }
                Ok((path, text))
            };
            match file {
                Ok((path, text)) => {
                    self.files += 1;
                    self.bytes += text.len() as u64;
                    artifact.files.push((path, text));
                }
                Err(skip) => note(&mut notes, skip, &name),
            }
        }
        for (skip, (count, names)) in notes {
            let named: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
            let mut line = format!(
                "from artifact `{}` ({}): {}",
                artifact.name,
                skip.why(),
                named.join(", ")
            );
            if count > named.len() {
                write!(line, " and {} more", count - named.len()).expect("writing to a String");
            }
            self.skipped.push(line);
        }
        self.downloaded.push(artifact);
    }

    /// The folder of artifact `name` in `.proofkin-tmp/ci/artifacts/`: a file-name-safe form
    /// of its name, redacted (see [`safe_name`]), with `-2`, `-3`… after one that an earlier
    /// artifact's folder has, whatever the case.
    fn folder(&self, name: &str) -> String {
        let safe = safe_name(&crate::redact::redact(name).0, "artifact");
        let taken = |folder: &str| {
            self.downloaded
                .iter()
                .any(|artifact| artifact.folder.eq_ignore_ascii_case(folder))
        };
        let mut folder = safe.clone();
        let mut n = 1;
        while taken(&folder) {
            n += 1;
            folder = format!("{safe}-{n}");
        }
        folder
    }

    /// Saves the files it read in `ci`, the round's CI folder, which the round cleared: each
    /// in its artifact's folder in `artifacts/`, at its path there. The files it saved.
    pub(super) async fn save(&self, ci: &Path) -> Result<Vec<SavedFile>> {
        let mut saved = Vec::new();
        for artifact in &self.downloaded {
            let folder = ci.join(ARTIFACTS_FOLDER).join(&artifact.folder);
            for (path, text) in &artifact.files {
                let file = path
                    .split('/')
                    .fold(folder.clone(), |at, part| at.join(part));
                if let Some(parent) = file.parent() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .with_context(|| format!("creating {}", parent.display()))?;
                }
                let failed = || format!("saving a file of CI's artifacts as {}", file.display());
                // A new file, in folders the round made: none of them leads elsewhere.
                let mut out = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&file)
                    .await
                    .with_context(failed)?;
                out.write_all(text.as_bytes()).await.with_context(failed)?;
                out.flush().await.with_context(failed)?;
                saved.push(SavedFile {
                    path: format!(
                        "{TEMP_DIR}/{CI_FOLDER}/{ARTIFACTS_FOLDER}/{}/{path}",
                        artifact.folder
                    ),
                    lines: text.lines().count(),
                    artifact: Some(artifact.name.clone()),
                });
            }
        }
        Ok(saved)
    }
}

/// Notes file `name` of an artifact in `notes` as skipped for `skip`: how many were, and the
/// first [`NAMED`] names, as the prompt shows them.
fn note(notes: &mut BTreeMap<Skip, (usize, Vec<String>)>, skip: Skip, name: &str) {
    let (count, names) = notes.entry(skip).or_default();
    *count += 1;
    if names.len() < NAMED {
        names.push(plain(name, NAME_CHARS));
    }
}

/// What `reader` reads, unless it reads more than `cap` bytes: then none, as it stops reading
/// there, whatever size the zip says the file has.
fn read_capped(reader: impl Read, cap: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut data = Vec::new();
    reader.take(cap + 1).read_to_end(&mut data)?;
    Ok((data.len() as u64 <= cap).then_some(data))
}

/// Entry `name` of an artifact's zip as a path in the artifact's folder, with forward slashes,
/// leaving out empty and `.` parts. None when it isn't a plain relative path, which the round
/// refuses, so that it never writes outside the folder: when it is absolute (from a root, or a
/// drive as in `C:`), has a `..` part, has a part that can't be a file's or folder's name
/// everywhere (see [`portable`]), or has what redacting would change, which the prompt
/// couldn't name as it is.
fn plain_path(name: &str) -> Option<String> {
    if name.starts_with(['/', '\\']) {
        return None;
    }
    let parts: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let path = parts.join("/");
    let plain = !parts.is_empty()
        && parts.iter().all(|part| *part != ".." && portable(part))
        && crate::redact::redact(&path).0 == path;
    plain.then_some(path)
}

/// Whether `part` of a path can be a file's or folder's name, as it is, everywhere a round
/// runs: with none of the characters Windows refuses or reads as a drive's or a stream's
/// (`:`), no control characters, and no backticks, which the prompt quotes paths with; not
/// ending with a dot or a space, which Windows leaves out; and not a name Windows keeps for a
/// device, even with an extension (`NUL.txt`).
fn portable(part: &str) -> bool {
    const REFUSED: [char; 9] = ['<', '>', ':', '"', '|', '?', '*', '\\', '`'];
    let base = part.split('.').next().unwrap_or(part).trim_end();
    !part.ends_with(['.', ' '])
        && !part.chars().any(|c| c.is_control() || REFUSED.contains(&c))
        && !windows_device(base)
}

/// Whether the file at `path` is text, by its extension: one of [`TEXT_FILES`].
fn is_text(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && TEXT_FILES
                .iter()
                .any(|text| extension.eq_ignore_ascii_case(text))
    })
}

/// The paths of the files a round saves in an artifact's folder, and of their folders, in
/// lower case: as a file system that ignores case sees them.
#[derive(Default)]
struct Taken {
    files: HashSet<String>,
    folders: HashSet<String>,
}

impl Taken {
    /// Takes `path` for a file, unless a file or a folder has its name already, or a file has
    /// the name of one of its folders.
    fn claim(&mut self, path: &str) -> bool {
        let path = path.to_lowercase();
        let folders: Vec<&str> = path.match_indices('/').map(|(at, _)| &path[..at]).collect();
        if self.files.contains(&path)
            || self.folders.contains(&path)
            || folders.iter().any(|folder| self.files.contains(*folder))
        {
            return false;
        }
        self.folders.extend(folders.into_iter().map(str::to_owned));
        self.files.insert(path);
        true
    }
}

/// `text`, a name from the run or GitHub's words, as the prompt shows it in a line: redacted,
/// without control characters or backticks, and cut to `max` characters.
fn plain(text: &str, max: usize) -> String {
    let clean = crate::redact::redact(text)
        .0
        .replace(char::is_control, " ")
        .replace('`', "'");
    let clean = clean.trim();
    let mut shown: String = clean.chars().take(max).collect();
    if clean.chars().nth(max).is_some() {
        shown.push('…');
    }
    shown
}

/// `bytes` in words: "512 bytes", "1.5 KiB", "10 MiB".
fn size(bytes: u64) -> String {
    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    let (amount, unit) = match bytes {
        0..KIB => return super::excerpt::counted(bytes as usize, "byte"),
        KIB..MIB => (bytes as f64 / KIB as f64, "KiB"),
        _ => (bytes as f64 / MIB as f64, "MiB"),
    };
    let amount = format!("{amount:.1}");
    format!("{} {unit}", amount.trim_end_matches(".0"))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::sync::{Arc, Mutex};

    use axum::http::{HeaderMap, StatusCode, Uri, header};
    use serde_json::json;

    use super::*;
    use crate::pulls::ci::{CiLog, FailedCheck};

    /// A zip of `files`, with a link at `link` to its target.
    fn zip_of(files: &[(&str, &[u8])], link: Option<(&str, &str)>) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        if let Some((name, target)) = link {
            zip.add_symlink(name, target, options).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// The paths of the files under `dir`, with forward slashes, in order.
    fn files_in(dir: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut folders = vec![dir.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let relative = path.strip_prefix(dir).unwrap().to_string_lossy();
                    found.push(relative.replace('\\', "/"));
                }
            }
        }
        found.sort();
        found
    }

    /// Issue #1657: of a run's artifact, a CI-fix round saves only the text files (`.md`,
    /// `.json`, `.txt`, `.log`, `.xml`), each of at most 1 MiB and redacted, in
    /// `.proofkin-tmp/ci/artifacts/<artifact>/`. It skips the rest: binary files, by their
    /// names or a NUL in them, a file over the cap, whose reading stops there, a path over 150
    /// characters, a link, and a file named like one saved before. It refuses a path that is
    /// absolute, has a `..` part or names a drive or a device, and writes nothing outside the
    /// artifact's folder. The prompt lists each file saved, with its length, and names those
    /// skipped, and why.
    #[tokio::test]
    async fn a_ci_fix_saves_only_an_artifacts_small_text_files_and_names_those_it_skipped() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let report = format!("{{\"failed\": 2, \"token\": \"{token}\"}}\n");
        let big = vec![b'x'; FILE_MAX_BYTES as usize + 1];
        let long = format!("{}/report.md", "d".repeat(PATH_CHARS));
        let zip = zip_of(
            &[
                ("report.json", report.as_bytes()),
                ("summary.md", b"# 2 tests failed\n\n- adds\n- parses\n"),
                (
                    "logs/test.log",
                    b"test adds ... FAILED\ntest parses ... FAILED\n",
                ),
                ("results/junit.XML", b"<testsuite failures=\"2\"/>\n"),
                ("./notes.txt", b"Run on ubuntu-latest\n"),
                ("screens/home.png", b"\x89PNG\r\n\x1a\n"),
                ("trace.zip", b"PK\x03\x04"),
                ("data.txt", b"text\0with a NUL"),
                ("big.log", &big),
                (long.as_str(), b"# deep\n"),
                ("../../../../escape.txt", b"outside"),
                ("/root.txt", b"outside"),
                ("C:/drive.txt", b"outside"),
                ("logs/../../up.txt", b"outside"),
                ("logs\\..\\..\\back.txt", b"outside"),
                ("NUL.txt", b"a device"),
                ("COM\u{b9}.txt", b"a device too"),
                ("REPORT.json", b"another report"),
            ],
            Some(("link.txt", "/etc/passwd")),
        );
        let mut log = CiLog::read("CI log line\n", "the failed job's log", 1);
        log.artifacts.unpack("evidence-report", &zip);
        let checkout = tempfile::tempdir().unwrap();
        let saved = log.save(checkout.path(), "test").await.unwrap();

        let folder = ".proofkin-tmp/ci/artifacts/evidence-report";
        let file = |path: &str, lines| SavedFile {
            path: format!("{folder}/{path}"),
            lines,
            artifact: Some("evidence-report".to_owned()),
        };
        let log_file = SavedFile {
            path: ".proofkin-tmp/ci/test.log".to_owned(),
            lines: 1,
            artifact: None,
        };
        assert_eq!(
            saved,
            [
                log_file,
                file("report.json", 1),
                file("summary.md", 4),
                file("logs/test.log", 2),
                file("results/junit.XML", 1),
                file("notes.txt", 1),
            ]
        );
        let mut expected: Vec<String> = saved.iter().map(|file| file.path.clone()).collect();
        expected.sort();
        assert_eq!(files_in(checkout.path()), expected);
        let read = |path: &str| std::fs::read_to_string(checkout.path().join(path)).unwrap();
        let report = read(&format!("{folder}/report.json"));
        assert_eq!(
            report,
            "{\"failed\": 2, \"token\": \"[REDACTED:github-token]\"}\n"
        );
        assert_eq!(
            read(&format!("{folder}/logs/test.log")),
            "test adds ... FAILED\ntest parses ... FAILED\n"
        );
        let skipped = [
            "from artifact `evidence-report` (not a plain relative path): \
             `../../../../escape.txt`, `/root.txt`, `C:/drive.txt`, `logs/../../up.txt`, \
             `logs\\..\\..\\back.txt` and 2 more"
                .to_owned(),
            format!(
                "from artifact `evidence-report` (a path over 150 characters): `{}…`",
                "d".repeat(NAME_CHARS)
            ),
            "from artifact `evidence-report` (a link): `link.txt`".to_owned(),
            "from artifact `evidence-report` (not text): `screens/home.png`, `trace.zip`, \
             `data.txt`"
                .to_owned(),
            "from artifact `evidence-report` (over 1 MiB): `big.log`".to_owned(),
            "from artifact `evidence-report` (named like a file saved before): `REPORT.json`"
                .to_owned(),
        ];
        assert_eq!(log.artifacts.skipped(), skipped);
        // Reading a file stops at its cap, whatever the zip says its size is.
        assert_eq!(
            read_capped(std::io::repeat(b'x'), FILE_MAX_BYTES).unwrap(),
            None
        );
        let capped = read_capped(&b"small"[..], 5).unwrap();
        assert_eq!(capped.as_deref(), Some(&b"small"[..]));

        let prompt = FailedCheck::named("CI / build").prompt(&log, &saved, "");
        let mut shows = "\nFailed job: CI / build\nSaved: `.proofkin-tmp/ci/test.log`, the job's \
                         whole log, redacted (1 line)\n"
            .to_owned();
        for (path, lines) in [
            ("report.json", "1 line"),
            ("summary.md", "4 lines"),
            ("logs/test.log", "2 lines"),
            ("results/junit.XML", "1 line"),
            ("notes.txt", "1 line"),
        ] {
            shows += &format!(
                "Saved: `{folder}/{path}`, a file of artifact `evidence-report`, redacted \
                 ({lines})\n"
            );
        }
        for skipped in &skipped {
            shows += &format!("Skipped {skipped}\n");
        }
        shows += "\nLog (all 1 line):\nCI log line\n";
        assert!(prompt.contains(&shows), "{prompt}");
    }

    /// Issue #1657: of the artifacts GitHub lists for a failed job's run, a CI-fix round
    /// downloads, the smallest first, those that fit in the 10 MiB it downloads, and skips a
    /// bigger one and an expired one without asking for them. It asks GitHub's API for the
    /// zip with the token, and where GitHub redirects it, without.
    #[tokio::test]
    async fn a_ci_fix_downloads_only_small_artifacts_and_sends_githubs_token_only_to_github() {
        type Asked = Arc<Mutex<Vec<(String, Option<String>)>>>;
        fn asked(asked: &Asked, uri: &Uri, headers: &HeaderMap) {
            let token = headers
                .get(header::AUTHORIZATION)
                .map(|token| token.to_str().unwrap().to_owned());
            asked.lock().unwrap().push((uri.path().to_owned(), token));
        }
        let seen = Asked::default();
        let zip = zip_of(&[("summary.md", b"# 1 test failed\n")], None);
        let storage = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stored = format!("http://{}", storage.local_addr().unwrap());
        let (at_storage, kept) = (seen.clone(), zip.clone());
        let storage_app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let (seen, zip) = (at_storage.clone(), kept.clone());
            async move {
                asked(&seen, &uri, &headers);
                zip
            }
        });
        tokio::spawn(async move { axum::serve(storage, storage_app).await.unwrap() });
        // GitHub's API redirects each artifact's download to its storage, as GitHub does.
        let github = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", github.local_addr().unwrap());
        let at_github = seen.clone();
        let github_app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let (seen, stored) = (at_github.clone(), stored.clone());
            async move {
                asked(&seen, &uri, &headers);
                let id = uri
                    .path()
                    .trim_start_matches("/repos/acme/app/actions/artifacts/");
                let to = format!("{stored}/zips/{}?sig=signed", id.trim_end_matches("/zip"));
                (StatusCode::FOUND, [(header::LOCATION, to)])
            }
        });
        tokio::spawn(async move { axum::serve(github, github_app).await.unwrap() });

        let listing = json!({"total_count": 3, "artifacts": [
            {"id": 3, "name": "ux-report", "size_in_bytes": 50 << 20, "expired": false},
            {"id": 2, "name": "old-report", "size_in_bytes": 10, "expired": true},
            {"id": 1, "name": "evidence-report", "size_in_bytes": zip.len(), "expired": false},
        ]});
        let creds = GithubCredentials {
            user: "worker".to_owned(),
            host: "github.com".to_owned(),
            token: "ghs_secret".into(),
        };
        let read = listed(&listing, &api, "acme/app", &creds).await;
        let token = Some("Bearer ghs_secret".to_owned());
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("/repos/acme/app/actions/artifacts/1/zip".to_owned(), token),
                ("/zips/1".to_owned(), None),
            ],
            "{read:?}"
        );
        assert_eq!(
            read.skipped(),
            [
                "artifact `old-report`, not downloaded: it expired",
                "artifact `ux-report` (50 MiB), not downloaded: a round downloads at most 10 \
                 MiB of artifacts",
            ]
        );
        let [artifact] = read.downloaded.as_slice() else {
            panic!("one artifact downloaded: {read:?}");
        };
        assert_eq!(artifact.folder, "evidence-report");
        assert_eq!(
            artifact.files,
            [("summary.md".to_owned(), "# 1 test failed\n".to_owned())]
        );
    }

    /// Issue #1657: a CI-fix round reads a run's artifacts under the rule it read the job's
    /// log by: not for a check without a GitHub Actions job of the pull request's repository
    /// (an Azure Pipelines build, or another CI service's status), and not when it didn't
    /// read the job's log, as when CI's evidence report stood in for it. It asks GitHub for
    /// nothing then, so it has nothing to say it skipped.
    #[tokio::test]
    async fn a_ci_fix_reads_a_runs_artifacts_only_with_its_trusted_jobs_log() {
        let repo = Repo {
            name: "app".to_owned(),
            slug: "acme/app".to_owned(),
            host: "github.com".to_owned(),
            path: std::path::PathBuf::from("app"),
            branch: "main".to_owned(),
        };
        let creds = GithubCredentials {
            user: "worker".to_owned(),
            host: "github.com".to_owned(),
            token: "ghs_unused".into(),
        };
        let mut log = CiLog::read("CI log line\n", "the failed job's log", 1);
        log.read_artifacts(&FailedCheck::named("lint"), &repo, &creds)
            .await;
        assert!(log.artifacts.skipped().is_empty() && log.artifacts.downloaded.is_empty());

        let run = NonZeroU64::new(42).unwrap();
        let job = FailedCheck {
            job: Some((run, NonZeroU64::new(713).unwrap())),
            ..FailedCheck::named("test")
        };
        let mut report = CiLog::from_report("  TEST FAILED            agents::streams\n");
        report.read_artifacts(&job, &repo, &creds).await;
        assert!(report.artifacts.skipped().is_empty() && report.artifacts.downloaded.is_empty());
    }
}
