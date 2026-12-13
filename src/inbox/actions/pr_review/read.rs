//! What a review task gets of a pull request (see [`super::task`]), as its repository's account
//! reads it: its diff, the lines its head changes (where a review's threads may go), and its
//! comments. On GitHub, its files' patches and its comments, those of its conversation and
//! those on its lines. On Azure Repos, which gives no patch, its files' blocks of changed lines,
//! as Git's file diffs count them for the size gate (see [`super::PrReview`]), with their lines
//! read at its base and its head through Git's items, and the comments of its threads.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::inbox::actions::act::{GIT_VERSION, Repository, Rest};
use crate::inbox::cut;
use crate::repo_account::AzureRepo;

/// The most of its diff the review gets, in characters.
pub const MAX_DIFF_CHARS: usize = 120_000;
/// The most comments the review gets.
const MAX_COMMENTS: usize = 50;
/// The most of a comment the review gets, in characters.
const MAX_COMMENT_CHARS: usize = 2000;
/// The most pages of 100 files GitHub lists of a pull request.
const MAX_FILE_PAGES: u32 = 3;
/// The most of a file Proofkin reads at a commit for its diff on Azure Repos, in characters:
/// a bigger one shows its blocks of lines only.
const MAX_FILE_CHARS: usize = 200_000;

/// The lines a pull request's head changes in a file (its path from the repository's root):
/// each range of lines of its new version, its first and its last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    pub path: String,
    pub lines: Vec<[u64; 2]>,
}

impl Changed {
    /// Whether the head changes line `line` of the file.
    pub fn changes(&self, line: u64) -> bool {
        self.lines
            .iter()
            .any(|[first, last]| (*first..=*last).contains(&line))
    }
}

/// What a review gets of a pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Read {
    /// Its diff, as a unified diff.
    pub diff: String,
    /// The lines its head changes, by file.
    pub changed: Vec<Changed>,
    /// Its comments, each with who wrote it, and where on its lines.
    pub comments: Vec<String>,
}

/// What a review gets of pull request `number` of `repository` on GitHub.
pub(super) async fn github(repository: &Repository, number: u64) -> Result<Read, String> {
    let slug = &repository.repo().slug;
    let mut read = Read::default();
    for page in 1..=MAX_FILE_PAGES {
        let endpoint = format!("repos/{slug}/pulls/{number}/files?per_page=100&page={page}");
        let listed = repository.github("GET", &endpoint, None).await?;
        let files = listed
            .as_array()
            .ok_or("GitHub didn't list the files it changes")?;
        for file in files {
            let Some(path) = file["filename"].as_str() else {
                continue;
            };
            let from = file["previous_filename"].as_str().unwrap_or(path);
            read.diff.push_str(&format!(
                "diff --git a/{from} b/{path}\n--- a/{from}\n+++ b/{path}\n"
            ));
            match file["patch"].as_str() {
                Some(patch) => {
                    read.diff.push_str(patch.trim_end());
                    read.diff.push('\n');
                    let lines = added_lines(patch);
                    read.changed.push(Changed {
                        path: path.to_owned(),
                        lines,
                    });
                }
                None => read
                    .diff
                    .push_str("(GitHub shows no diff of it: it is binary, or too big)\n"),
            }
        }
        if files.len() < 100 {
            break;
        }
    }
    let endpoint = format!("repos/{slug}/issues/{number}/comments?per_page=100");
    let said = repository.github("GET", &endpoint, None).await?;
    for comment in said.as_array().into_iter().flatten() {
        let who = comment["user"]["login"].as_str().unwrap_or("someone");
        push_comment(&mut read.comments, who, None, &comment["body"]);
    }
    let endpoint = format!("repos/{slug}/pulls/{number}/comments?per_page=100");
    let said = repository.github("GET", &endpoint, None).await?;
    for comment in said.as_array().into_iter().flatten() {
        let who = comment["user"]["login"].as_str().unwrap_or("someone");
        let line = comment["line"]
            .as_u64()
            .or_else(|| comment["original_line"].as_u64());
        let on = comment["path"]
            .as_str()
            .map(|path| (path, line.unwrap_or(0)));
        push_comment(&mut read.comments, who, on, &comment["body"]);
    }
    Ok(read)
}

/// What a review gets of pull request `number` of `repository` on Azure Repos, whose head
/// `head` changes the files of `file_diffs` (as Git's file diffs give them) since `base`, its
/// common commit with its base.
pub(super) async fn azure(
    repository: &Repository,
    number: u64,
    base: &str,
    head: &str,
    file_diffs: &[Value],
) -> Result<Read, String> {
    let azure = repository.azure()?;
    let mut read = Read::default();
    for file in file_diffs {
        let Some(path) = file["path"]
            .as_str()
            .map(|path| path.trim_start_matches('/'))
        else {
            continue;
        };
        let from = file["originalPath"]
            .as_str()
            .map_or(path, |from| from.trim_start_matches('/'));
        let blocks: Vec<Block> = file["lineDiffBlocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Block::of)
            .collect();
        let adds = blocks.iter().any(|block| block.added > 0);
        let deletes = blocks.iter().any(|block| block.deleted > 0);
        let new = match adds {
            true => item(repository, &azure, path, head).await,
            false => None,
        };
        let old = match deletes {
            true => item(repository, &azure, from, base).await,
            false => None,
        };
        read.diff.push_str(&format!(
            "diff --git a/{from} b/{path}\n--- a/{from}\n+++ b/{path}\n"
        ));
        let mut lines = Vec::new();
        for block in &blocks {
            read.diff.push_str(&format!(
                "@@ -{},{} +{},{} @@\n",
                block.from, block.deleted, block.to, block.added
            ));
            for n in 0..block.deleted {
                push_line(&mut read.diff, '-', old.as_deref(), block.from + n);
            }
            for n in 0..block.added {
                push_line(&mut read.diff, '+', new.as_deref(), block.to + n);
            }
            if block.added > 0 {
                lines.push([block.to, block.to + block.added - 1]);
            }
        }
        read.changed.push(Changed {
            path: path.to_owned(),
            lines,
        });
    }
    let route = [("pullRequestId", number.to_string())];
    let threads = repository
        .invoke(&azure, "git", "pullRequestThreads", &route, "GET", None)
        .await?;
    for thread in threads["value"].as_array().into_iter().flatten() {
        if thread["isDeleted"].as_bool() == Some(true) {
            continue;
        }
        let context = &thread["threadContext"];
        let on = context["filePath"].as_str().map(|path| {
            let line = context["rightFileStart"]["line"].as_u64().unwrap_or(0);
            (path.trim_start_matches('/'), line)
        });
        for comment in thread["comments"].as_array().into_iter().flatten() {
            let kept = comment["isDeleted"].as_bool() != Some(true)
                && comment["commentType"]
                    .as_str()
                    .is_none_or(|kind| kind == "text");
            if kept {
                let author = &comment["author"];
                let who = author["displayName"]
                    .as_str()
                    .or(author["uniqueName"].as_str())
                    .unwrap_or("someone");
                push_comment(&mut read.comments, who, on, &comment["content"]);
            }
        }
    }
    Ok(read)
}

/// A block of lines a file diff on Azure Repos changes: the lines it deletes from its old
/// version, from line `from`, and those it adds to its new one, from line `to`, an edited line
/// counting as one of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    from: u64,
    deleted: u64,
    to: u64,
    added: u64,
}

impl Block {
    /// The block `block` of a file diff, as Git's file diffs give it; none of a kind it doesn't
    /// know.
    fn of(block: &Value) -> Option<Self> {
        let (adds, deletes) = match &block["changeType"] {
            Value::String(kind) if kind.eq_ignore_ascii_case("add") => (true, false),
            Value::String(kind) if kind.eq_ignore_ascii_case("delete") => (false, true),
            Value::String(kind) if kind.eq_ignore_ascii_case("edit") => (true, true),
            Value::Number(kind) => match kind.as_u64() {
                Some(1) => (true, false),
                Some(2) => (false, true),
                Some(3) => (true, true),
                _ => return None,
            },
            _ => return None,
        };
        let number = |key: &str| block[key].as_u64().unwrap_or(0);
        Some(Self {
            from: number("originalLineNumberStart"),
            deleted: if deletes {
                number("originalLinesCount")
            } else {
                0
            },
            to: number("modifiedLineNumberStart").max(1),
            added: if adds {
                number("modifiedLinesCount")
            } else {
                0
            },
        })
    }
}

/// The text of the file `path` at `commit` in `azure`, as `repository`'s account reads it
/// through Git's items; none for a binary one, one bigger than [`MAX_FILE_CHARS`], or one it
/// can't read: the diff then shows the block's lines without their text.
async fn item(
    repository: &Repository,
    azure: &AzureRepo,
    path: &str,
    commit: &str,
) -> Option<String> {
    let query = [
        format!("path=/{path}"),
        format!("versionDescriptor.version={commit}"),
        "versionDescriptor.versionType=commit".to_owned(),
        "includeContent=true".to_owned(),
    ];
    let items = Rest {
        area: "git",
        resource: "items",
        version: GIT_VERSION,
        route: &[],
        query: &query,
        method: "GET",
        body: None,
    };
    let read = repository.rest(azure, &items).await.ok()?;
    if read["contentMetadata"]["isBinary"].as_bool() == Some(true) {
        return None;
    }
    read["content"]
        .as_str()
        .filter(|content| content.chars().count() <= MAX_FILE_CHARS)
        .map(str::to_owned)
}

/// Adds line `n` (from 1) of `text` to `diff`, after `mark`: "…" for a line of a text it
/// couldn't read.
fn push_line(diff: &mut String, mark: char, text: Option<&str>, n: u64) {
    let line = text.and_then(|text| {
        let at = usize::try_from(n.checked_sub(1)?).ok()?;
        text.lines().nth(at)
    });
    diff.push(mark);
    diff.push_str(line.unwrap_or("…"));
    diff.push('\n');
}

/// Adds the comment `body` by `who`, `on` a file's line when it is on one, to `comments`, at
/// most [`MAX_COMMENTS`], each cut to [`MAX_COMMENT_CHARS`]: none that says nothing.
fn push_comment(comments: &mut Vec<String>, who: &str, on: Option<(&str, u64)>, body: &Value) {
    let body = body.as_str().unwrap_or_default().trim();
    if body.is_empty() || comments.len() >= MAX_COMMENTS {
        return;
    }
    let on = match on {
        Some((path, 0)) => format!(", on {path}"),
        Some((path, line)) => format!(", on {path} line {line}"),
        None => String::new(),
    };
    comments.push(format!("{who}{on}: {}", cut(body, MAX_COMMENT_CHARS)));
}

/// The lines of its new version a file's patch, as GitHub gives it, adds: each range, its
/// first and its last.
fn added_lines(patch: &str) -> Vec<[u64; 2]> {
    let mut ranges: Vec<[u64; 2]> = Vec::new();
    let mut line = 0u64;
    for text in patch.lines() {
        if let Some(header) = text.strip_prefix("@@") {
            line = header
                .split_whitespace()
                .find_map(|part| part.strip_prefix('+'))
                .and_then(|new| new.split(',').next()?.parse().ok())
                .unwrap_or(0);
            continue;
        }
        if line == 0 {
            continue;
        }
        match text.chars().next() {
            Some('+') => {
                match ranges.last_mut() {
                    Some(last) if last[1] + 1 == line => last[1] = line,
                    _ => ranges.push([line, line]),
                }
                line += 1;
            }
            Some('-' | '\\') => {}
            _ => line += 1,
        }
    }
    ranges
}
