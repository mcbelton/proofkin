//! Learn this repository (#1157): a starter skill for a linked repository, drafted by a
//! model from the repository's own docs and build files, and reviewed by its owner.
//!
//! Drafting reads only the files [`rank`] allows: AGENTS.md, `.github/copilot-instructions.md`,
//! the contributing guide, the README, the build files and the CI files, and the names in the
//! folder's layout. Their text goes into the prompt, redacted, as external content, and the
//! model runs read-only in an empty folder, so it reads nothing else. A draft is kept apart
//! from the folder's share and is never used: only the skill its owner saves (the draft as
//! they edited it) goes with the model tasks in the folder, unless the task's step follows
//! skills of its own (`skill=`, or its agent's).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::audit::{AuditEntry, AuditLog, Outcome};
use crate::boundary::{DIRECTIVE, guard, wrap, wrap_limited};
use crate::evidence::sha256_hex;
use crate::factory::draft::{DraftModel, Reading, ask_until};
use crate::llm::{Access, Executor, LlmTask, Provider};
use crate::shares::Share;

/// The longest skill, in bytes.
pub const MAX_BYTES: usize = 64 * 1024;
/// The most of one file drafting reads, in bytes.
const FILE_BYTES: usize = 24 * 1024;
/// The most of all files drafting reads, in bytes.
const TOTAL_BYTES: usize = 120 * 1024;
/// How many folders deep the layout goes.
const DEPTH: usize = 3;
/// The most entries of one folder the layout names.
const PER_FOLDER: usize = 40;
/// The longest layout, in lines.
const LAYOUT_LINES: usize = 400;
/// Folders of builds, dependencies and caches: the layout names them without their content.
const SKIPPED: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "dist",
    "build",
    "out",
    "bin",
    "obj",
    "__pycache__",
    ".venv",
    "venv",
    "coverage",
];
/// The folders drafting looks in for files to read.
const FOLDERS: &[&str] = &["", ".github", ".github/workflows", ".circleci", "docs"];
/// The build files drafting reads at the repository's top.
const BUILD: &[&str] = &[
    "Cargo.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
    "clippy.toml",
    "package.json",
    "tsconfig.json",
    "deno.json",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "tox.ini",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "global.json",
    "Directory.Build.props",
    "CMakeLists.txt",
    "Makefile",
    "makefile",
    "GNUmakefile",
    "meson.build",
    "justfile",
    "Justfile",
    "Dockerfile",
    "docker-compose.yml",
    ".editorconfig",
    ".pre-commit-config.yaml",
];
/// The CI files drafting reads at the repository's top.
const CI: &[&str] = &[
    ".gitlab-ci.yml",
    "azure-pipelines.yml",
    "Jenkinsfile",
    ".travis.yml",
    "bitbucket-pipelines.yml",
    "appveyor.yml",
];
/// How a prompt puts instructions in front of a task (see [`crate::plan::Plan::prepare`]).
const INSTRUCTIONS: &str = "Follow these instructions:\n";

/// Whether drafting reads the file at `path` (relative to the repository's top, with `/`
/// between folders), and how early the model sees it: the repository's instructions for
/// agents first, then its contributing guide, its README, its build files and its CI.
fn rank(path: &str) -> Option<u8> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let doc = |stem: &str| {
        let lower = name.to_ascii_lowercase();
        lower == stem
            || [".md", ".markdown", ".rst", ".txt"]
                .iter()
                .any(|ext| lower.strip_suffix(ext) == Some(stem))
    };
    let workflow = name.ends_with(".yml") || name.ends_with(".yaml");
    match dir {
        "" if name == "AGENTS.md" => Some(0),
        ".github" if name == "copilot-instructions.md" => Some(1),
        "" | ".github" | "docs" if doc("contributing") => Some(2),
        "" | ".github" if doc("readme") => Some(3),
        "" if BUILD.contains(&name) || name.ends_with(".sln") || name.ends_with(".csproj") => {
            Some(4)
        }
        "" if CI.contains(&name) => Some(5),
        ".github/workflows" if workflow => Some(5),
        ".circleci" if name == "config.yml" => Some(5),
        _ => None,
    }
}

/// A file drafting read: where it is, its text (secrets redacted) and whether it was cut.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadFile {
    path: String,
    text: String,
    cut: bool,
}

/// What drafting read of a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gathered {
    /// The files, in the order the model sees them.
    files: Vec<ReadFile>,
    /// Files it would have read, left out as there was too much to read.
    left_out: Vec<String>,
    /// The names in the repository, a few folders deep (see [`layout`]).
    layout: String,
}

/// Whether `dir` (relative to `root`, with `/` between folders) is a folder in `root`, not a
/// link to one.
fn real_dir(root: &Path, dir: &str) -> bool {
    let mut path = root.to_path_buf();
    root.is_dir()
        && dir.split('/').filter(|part| !part.is_empty()).all(|part| {
            path.push(part);
            std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
        })
}

/// Reads what drafting reads of the repository at `root`: the files [`rank`] allows, at most
/// [`FILE_BYTES`] of each and [`TOTAL_BYTES`] in all, and its layout. Links are never
/// followed, so nothing outside the repository is read.
fn gather(root: &Path) -> Result<Gathered> {
    let mut found = Vec::new();
    for dir in FOLDERS {
        if !real_dir(root, dir) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.chars().any(char::is_control) {
                continue;
            }
            let path = if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            };
            if let Some(rank) = rank(&path) {
                found.push((rank, path));
            }
        }
    }
    found.sort();
    let mut gathered = Gathered {
        layout: layout(root),
        ..Gathered::default()
    };
    let mut left = TOTAL_BYTES;
    for (_, path) in found {
        let full = root.join(&path);
        // Only a file: a link could point anywhere.
        if !std::fs::symlink_metadata(&full).is_ok_and(|m| m.is_file()) {
            continue;
        }
        if left == 0 {
            gathered.left_out.push(path);
            continue;
        }
        let limit = FILE_BYTES.min(left);
        let mut bytes = Vec::new();
        std::fs::File::open(&full)
            .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
            .with_context(|| format!("reading {}", full.display()))?;
        // Not text.
        if bytes.contains(&0) {
            continue;
        }
        let cut = bytes.len() > limit;
        bytes.truncate(limit);
        left -= bytes.len();
        let (text, _) = crate::redact::redact(&String::from_utf8_lossy(&bytes));
        gathered.files.push(ReadFile { path, text, cut });
    }
    Ok(gathered)
}

/// The names in the repository at `root`, [`DEPTH`] folders deep, one per line, indented by
/// folder, folders ending in `/`. No file is opened and no link followed; `.git` isn't shown,
/// and folders of builds, dependencies and caches or hidden ones (but `.github`) are named
/// without their content (`name/…`).
fn layout(root: &Path) -> String {
    let mut lines = Vec::new();
    if walk(root, 0, &mut lines) {
        lines.push(format!("… (the layout stops at {LAYOUT_LINES} lines)"));
    }
    lines.join("\n")
}

/// Adds the names in `dir`, at `depth`, to `lines`; whether the layout is full.
fn walk(dir: &Path, depth: usize, lines: &mut Vec<String>) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut entries: Vec<(String, bool)> = entries
        .flatten()
        .map(|e| {
            let name = e
                .file_name()
                .to_string_lossy()
                .replace(char::is_control, "?");
            (name, e.file_type().is_ok_and(|t| t.is_dir()))
        })
        .filter(|(name, _)| name != ".git")
        .collect();
    entries.sort();
    let indent = "  ".repeat(depth);
    let total = entries.len();
    for (shown, (name, is_dir)) in entries.into_iter().enumerate() {
        if lines.len() >= LAYOUT_LINES {
            return true;
        }
        if shown == PER_FOLDER {
            lines.push(format!("{indent}… {} more", total - shown));
            return false;
        }
        if !is_dir {
            lines.push(format!("{indent}{name}"));
            continue;
        }
        let hidden = name.starts_with('.') && name != ".github";
        if depth + 1 >= DEPTH || hidden || SKIPPED.contains(&name.as_str()) {
            lines.push(format!("{indent}{name}/…"));
            continue;
        }
        lines.push(format!("{indent}{name}/"));
        if walk(&dir.join(&name), depth + 1, lines) {
            return true;
        }
    }
    false
}

/// How the model writes the skill.
const SHAPE: &str = "## How to write the skill\n\n\
Write it for a model that works in this repository on its own: what it must know to make a \
change the way the repository's maintainers would. Use plain Markdown, without front matter, \
in about 150 lines, under these headings:\n\
- `## Layout`: where the code, tests, docs and tools are, and what each main folder holds.\n\
- `## Building and testing`: the commands that build, test, lint and format it, as its files \
give them, and what must pass before a change is done.\n\
- `## Conventions`: how its code is written, named, tested, documented and committed.\n\
- `## What not to touch`: generated, vendored or locked files, and what its files say to leave \
alone.\n\n\
Say only what the files above show, as instructions (\"Run `cargo test` before you finish\"); \
leave out what they don't say rather than guess. Answer with the skill in one block fenced \
with four backticks (````markdown), and nothing else.";

/// The prompt that asks for a skill for the repository shared as `folder`, from what was read
/// of it (`gathered`), starting from the skill its owner saved before (`saved`) if there is one.
fn prompt(folder: &str, gathered: &Gathered, saved: Option<&str>) -> String {
    let mut out = format!(
        "Write a skill for the repository shared as folder `{folder}`: the instructions every \
         model task in the folder follows, once its owner has reviewed them.\n\n\
         Below is what you may use: the repository's instructions for agents, its docs, its \
         build and CI files, and the names in its layout. The folder you run in is empty: \
         don't run commands, and don't create or change files.\n"
    );
    if gathered.files.is_empty() {
        out.push_str(
            "\nThe repository has none of the files read for this (a README, a contributing \
             guide, AGENTS.md, build or CI files).\n",
        );
    }
    for file in &gathered.files {
        let cut = if file.cut {
            " (only its start: it is longer)"
        } else {
            ""
        };
        out.push_str(&format!(
            "\n### {}{cut}\n{}\n",
            file.path,
            wrap(&format!("file {}", file.path), &file.text)
        ));
    }
    if !gathered.left_out.is_empty() {
        out.push_str(&format!(
            "\nNot read, as there was too much to read: {}\n",
            gathered.left_out.join(", ")
        ));
    }
    out.push_str(&format!(
        "\n### The folder layout\nFolders end in `/`; `…` marks what isn't listed.\n{}\n",
        wrap("folder layout", &gathered.layout)
    ));
    if let Some(saved) = saved {
        out.push_str(&format!(
            "\n### The skill its owner saved before\nStart from it: keep what is still true, \
             change what isn't, and add what is missing.\n{}\n",
            wrap("the skill saved before", saved)
        ));
    }
    out.push('\n');
    out.push_str(SHAPE);
    guard(&out)
}

/// The skill in the model's `answer`: the block fenced with four backticks or more; or, in a
/// `markdown` block fenced with three, all up to its last fence (the skill's own code blocks
/// use three); else the whole answer.
fn skill_in(answer: &str) -> Result<String> {
    let lines: Vec<&str> = answer.lines().collect();
    let ticks = |line: &str| line.trim().chars().take_while(|&c| c == '`').count();
    let fence = |line: &str, at_least: usize| {
        ticks(line) >= at_least && line.trim().chars().all(|c| c == '`')
    };
    let four = lines.iter().position(|line| ticks(line) >= 4).map(|start| {
        let n = ticks(lines[start]);
        let end = lines[start + 1..]
            .iter()
            .position(|line| fence(line, n))
            .map_or(lines.len(), |i| start + 1 + i);
        lines[start + 1..end].join("\n")
    });
    let three = || {
        let start = lines.iter().position(|line| {
            let line = line.trim();
            ticks(line) == 3 && matches!(line[3..].trim(), "markdown" | "md")
        })?;
        let end = lines
            .iter()
            .rposition(|line| fence(line, 3))
            .filter(|&end| end > start)
            .unwrap_or(lines.len());
        Some(lines[start + 1..end].join("\n"))
    };
    let text = four.or_else(three).unwrap_or_else(|| answer.to_owned());
    let text = text.trim();
    if text.is_empty() {
        bail!("the answer has no skill");
    }
    if text.len() > MAX_BYTES {
        bail!(
            "the skill is {} KB: a skill may have at most {} KB",
            text.len().div_ceil(1024),
            MAX_BYTES / 1024
        );
    }
    Ok(text.to_owned())
}

/// The prompt that asks again, after `answer` to `base` couldn't be used (`error`).
fn again(base: &str, answer: &str, error: &anyhow::Error) -> String {
    guard(&format!(
        "{base}\n\n## Your last answer can't be used: {error:#}\n\n{}\n\n\
         Write the whole skill again, in one block fenced with four backticks (````markdown).",
        wrap_limited("your last answer", answer, 8000)
    ))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A skill a model drafted for a folder, for its owner to review. It is never used: only the
/// skill its owner saves goes with tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// The skill as the model wrote it, secrets redacted.
    pub text: String,
    /// The files it was drafted from.
    pub files: Vec<String>,
    /// Files it would have been drafted from, left out as there was too much to read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub tries: u32,
    /// When it was drafted, in milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// The prompt's SHA-256 and length, as the audit records them (not its text).
    pub prompt_sha256: String,
    pub prompt_chars: usize,
    /// Drafted again from the skill saved before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh: bool,
}

/// Asks `executor`'s model (`model`) for a skill for the repository at `root`, shared as
/// `folder`, from what [`gather`] reads of it: read-only, in an empty folder, asking again
/// while its answer has no skill (see [`ask_until`]). With `saved`, the model starts from the
/// skill its owner saved before. `progress` hears each try.
pub(crate) async fn draft(
    executor: &dyn Executor,
    model: DraftModel,
    root: &Path,
    folder: &str,
    saved: Option<&str>,
    progress: &(dyn Fn(String) + Send + Sync),
) -> Result<Draft> {
    let provider = model.provider;
    let gathered = gather(root)?;
    let base = prompt(folder, &gathered, saved);
    let read = |answer: &str| match skill_in(answer) {
        Ok(text) => Reading {
            written: Some(text),
            errors: 0,
            again: String::new(),
        },
        Err(error) => Reading {
            written: None,
            errors: 1,
            again: again(&base, answer, &error),
        },
    };
    let tried = ask_until(executor, model, &base, "skill", &read, progress).await?;
    let Some(text) = tried.written else {
        bail!("the model didn't write a skill in {} tries", tried.tries);
    };
    Ok(Draft {
        text: crate::redact::redact(&text).0,
        files: gathered.files.into_iter().map(|f| f.path).collect(),
        left_out: gathered.left_out,
        provider,
        model: tried.model,
        effort: tried.effort,
        tries: tried.tries,
        at_ms: now_ms(),
        prompt_sha256: sha256_hex(base.as_bytes()),
        prompt_chars: base.chars().count(),
        refresh: saved.is_some(),
    })
}

/// Where the draft for `folder` is kept, in the profile's folder `profile_dir`.
fn draft_path(profile_dir: &Path, folder: &str) -> Result<PathBuf> {
    crate::profile::validate_name(folder).context("invalid folder name")?;
    Ok(profile_dir
        .join("repo-skills")
        .join(format!("{folder}.draft.json")))
}

/// Keeps `draft` for `folder` until its owner saves or discards it.
pub fn save_draft(profile_dir: &Path, folder: &str, draft: &Draft) -> Result<()> {
    crate::store::write_atomic(
        &draft_path(profile_dir, folder)?,
        &serde_json::to_vec_pretty(draft)?,
    )
}

/// The draft kept for `folder`, if there is one.
pub fn load_draft(profile_dir: &Path, folder: &str) -> Result<Option<Draft>> {
    let path = draft_path(profile_dir, folder)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Discards the draft kept for `folder`, if there is one.
pub fn remove_draft(profile_dir: &Path, folder: &str) -> Result<()> {
    let path = draft_path(profile_dir, folder)?;
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Whether a draft is kept for `folder`.
pub fn has_draft(profile_dir: &Path, folder: &str) -> bool {
    draft_path(profile_dir, folder).is_ok_and(|path| path.is_file())
}

/// Records `draft` for `folder`, which `by` asked for at `started`, in the profile's audit
/// (whose own id is `own_id`): who asked, the provider, model, effort and tries, and the
/// prompt's SHA-256, not its text.
pub fn record(
    profile: &crate::profile::Profile,
    draft: &Draft,
    folder: &str,
    by: &str,
    own_id: &str,
    started: SystemTime,
) {
    AuditLog::new(profile.audit_path()).record(&AuditEntry {
        ts_ms: started
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
        peer: by.to_owned(),
        peer_id: own_id.to_owned(),
        task_id: 0,
        provider: draft.provider,
        share: folder.to_owned(),
        access: Some(Access::ReadOnly),
        outcome: Outcome::Done,
        duration_ms: started.elapsed().unwrap_or_default().as_millis() as u64,
        prompt_sha256: draft.prompt_sha256.clone(),
        prompt_chars: draft.prompt_chars,
        error: None,
        origin: Some("a repository skill draft".into()),
        team: false,
        model: crate::models::with_effort(draft.model.clone(), draft.effort.as_deref()),
        fallback: None,
        usage: None,
        agent: None,
        attempts: Some(draft.tries),
        checks: None,
        workspace_processes: None,
        refused_by: None,
        approval_note: None,
        automatic_merge: false,
        account: None,
        mcp: Vec::new(),
    });
}

/// What the activity says of `draft` for `folder`, which `by` asked for.
pub fn activity(draft: &Draft, folder: &str, by: &str) -> String {
    let model = draft
        .model
        .as_deref()
        .map(|m| format!(" ({m})"))
        .unwrap_or_default();
    let tries = if draft.tries == 1 { "try" } else { "tries" };
    format!(
        "Drafted a skill for folder {folder} with {}'s model{model} in {} {tries} for {by}, \
         from {} files: it is used once it is saved",
        draft.provider,
        draft.tries,
        draft.files.len()
    )
}

/// The skill a folder's owner saved for it: it goes with the model tasks in the folder whose
/// steps follow no skills of their own (see [`for_task`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSkill {
    /// The skill, in Markdown.
    pub text: String,
    /// When its owner saved it, in milliseconds since the Unix epoch.
    pub saved_ms: u64,
    /// The branch it was also committed to as AGENTS.md, if its owner asked for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_md: Option<String>,
}

impl FolderSkill {
    /// The skill `text` its owner saves now: trimmed, not empty and at most [`MAX_BYTES`].
    pub fn new(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            bail!("the skill is empty: write it, or stop using it");
        }
        if text.len() > MAX_BYTES {
            bail!(
                "the skill is {} KB: a skill may have at most {} KB",
                text.len().div_ceil(1024),
                MAX_BYTES / 1024
            );
        }
        Ok(Self {
            text: text.to_owned(),
            saved_ms: now_ms(),
            agents_md: None,
        })
    }

    /// `prompt`, a task's in folder `folder`, with the skill in front of it: first among the
    /// instructions it starts with if it has any, after the rule for external content.
    pub fn prompt(&self, folder: &str, prompt: &str) -> String {
        let rest = prompt.strip_prefix(DIRECTIVE).unwrap_or(prompt);
        let section = format!(
            "\n### Skill: the repository's conventions (folder {folder})\n{}\n",
            self.text
        );
        guard(&match rest.strip_prefix(INSTRUCTIONS) {
            Some(after) => format!("{INSTRUCTIONS}{section}{after}"),
            None => format!("{INSTRUCTIONS}{section}\n---\n{rest}"),
        })
    }

    /// What the worker's signed output says of the skill when it went with the task.
    pub fn summary_line(&self, folder: &str) -> String {
        let hash = sha256_hex(self.text.as_bytes());
        format!(
            "**Skill** for folder `{folder}`, saved by its owner: SHA-256 `{}…`\n",
            &hash[..12]
        )
    }
}

/// The skill that goes with `task` in `share`: the one its owner saved, for a model task whose
/// step follows no skills of its own (`skill=`, or its agent's). Chat questions and lead
/// turns don't get it.
pub fn for_task<'a>(share: &'a Share, task: &LlmTask) -> Option<&'a FolderSkill> {
    let own = task.runs_model() && !task.question_only && task.lead.is_none();
    share
        .skill
        .as_ref()
        .filter(|_| own && task.skills.is_empty())
}

/// Commits `text` as AGENTS.md on a new branch `branch` (or `branch-2`…) from the current
/// commit of the repository at `repo`, in a worktree under `root`, for a pull request. The
/// branch, or None when AGENTS.md says that already (no branch is kept then).
pub async fn commit_agents_md(
    repo: &Path,
    root: &Path,
    branch: &str,
    text: &str,
) -> Result<Option<String>> {
    let worktree = crate::worktree::Worktree::create_unique(repo, root, branch).await?;
    let file = worktree.path.join("AGENTS.md");
    // A link there could point anywhere: the file replaces it.
    if std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::remove_file(&file).with_context(|| format!("removing {}", file.display()))?;
    }
    std::fs::write(&file, format!("{}\n", text.trim_end()))
        .with_context(|| format!("writing {}", file.display()))?;
    let (commit, _) = worktree
        .commit("Add AGENTS.md: how agents work in this repository")
        .await?;
    let made = worktree.branch.clone();
    drop(worktree);
    if commit.commit.is_some() {
        return Ok(Some(made));
    }
    let _ = tokio::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["branch", "-D", &made])
        .stdin(std::process::Stdio::null())
        .output()
        .await;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::factory::draft::tests::Scripted;

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn token() -> String {
        format!("ghp_{}", "Zx9".repeat(12))
    }

    /// A repository with instructions, docs, build and CI files, and files drafting mustn't
    /// read: its code, settings with secrets, other docs, build output and git's own files.
    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let readme = format!("# Demo\nRun `make test`. The bot uses {}.\n", token());
        for (path, text) in [
            ("README.md", readme.as_str()),
            ("CONTRIBUTING.md", "Every change has a test.\n"),
            ("AGENTS.md", "Never edit generated/.\n"),
            (".github/copilot-instructions.md", "Use tabs.\n"),
            (".github/workflows/ci.yml", "run: make test\n"),
            ("Cargo.toml", "[package]\nname = \"demo\"\n"),
            ("Makefile", "test:\n\tcargo test\n"),
            ("src/main.rs", "const KEY: &str = \"SOURCE-SECRET\";\n"),
            ("src/deep/er/still/mod.rs", "// DEEP-CODE\n"),
            (".env", "API_KEY=ENV-SECRET\n"),
            ("secrets.txt", "TXT-SECRET\n"),
            ("docs/guide.md", "GUIDE-TEXT\n"),
            ("target/debug/out.txt", "BUILD-OUTPUT\n"),
            (".git/config", "GIT-CONFIG\n"),
            ("logo.png", "PNG\0BINARY\n"),
        ] {
            put(dir.path(), path, text);
        }
        dir
    }

    const UNREAD: [&str; 7] = [
        "SOURCE-SECRET",
        "ENV-SECRET",
        "TXT-SECRET",
        "GUIDE-TEXT",
        "BUILD-OUTPUT",
        "GIT-CONFIG",
        "DEEP-CODE",
    ];

    fn fenced(skill: &str) -> String {
        format!("Here it is:\n\n````markdown\n{skill}\n````\n")
    }

    #[test]
    fn drafting_reads_only_the_docs_build_and_ci_files_and_names_the_layout() {
        let repo = repository();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "notes.md", "OUTSIDE-SECRET\n");
        #[cfg(unix)]
        {
            // Links are never followed: not to a file, nor to a folder.
            let to = outside.path();
            std::os::unix::fs::symlink(to.join("notes.md"), repo.path().join("README.rst"))
                .unwrap();
            std::os::unix::fs::symlink(to, repo.path().join(".github/ISSUE_TEMPLATE")).unwrap();
            std::os::unix::fs::symlink(to, repo.path().join("docs/contributing")).unwrap();
        }
        let gathered = gather(repo.path()).unwrap();
        let read: Vec<&str> = gathered.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            read,
            [
                "AGENTS.md",
                ".github/copilot-instructions.md",
                "CONTRIBUTING.md",
                "README.md",
                "Cargo.toml",
                "Makefile",
                ".github/workflows/ci.yml",
            ]
        );
        let asked = prompt("app", &gathered, None);
        assert!(asked.starts_with(DIRECTIVE), "{asked}");
        for unread in UNREAD.iter().chain(&["OUTSIDE-SECRET", "BINARY"]) {
            assert!(!asked.contains(unread), "{unread} was read: {asked}");
        }
        assert!(asked.contains("Run `make test`"));
        assert!(!asked.contains(&token()), "secrets are redacted");
        assert!(asked.contains("[REDACTED:github-token]"));
        assert!(asked.contains("<external_content source=\"file Makefile\">\ntest:"));
        // The layout names files without opening them, and doesn't list git's own files, build
        // output, hidden folders or what is deeper than three folders.
        let layout = &gathered.layout;
        for name in [
            "src/",
            "  main.rs",
            "  deep/",
            "    er/…",
            "target/…",
            "secrets.txt",
        ] {
            assert!(layout.lines().any(|line| line == name), "{name}: {layout}");
        }
        assert!(
            !layout.contains(".git/") && !layout.contains("config"),
            "{layout}"
        );
        assert!(
            !layout.contains("debug") && !layout.contains("still"),
            "{layout}"
        );
        // A long file is cut, and what doesn't fit is left out.
        put(repo.path(), "package.json", &"x".repeat(FILE_BYTES + 10));
        for n in 0..6 {
            put(
                repo.path(),
                &format!(".github/workflows/w{n}.yml"),
                &"y".repeat(FILE_BYTES),
            );
        }
        let gathered = gather(repo.path()).unwrap();
        let package = gathered.files.iter().find(|f| f.path == "package.json");
        assert!(package.is_some_and(|f| f.cut && f.text.len() == FILE_BYTES));
        let total: usize = gathered.files.iter().map(|f| f.text.len()).sum();
        assert!(total <= TOTAL_BYTES + 64, "{total}");
        assert!(!gathered.left_out.is_empty());
        assert!(
            prompt("app", &gathered, None).contains("Not read, as there was too much to read: ")
        );
    }

    #[tokio::test]
    async fn the_model_drafts_read_only_in_an_empty_folder_and_a_refresh_starts_from_the_saved_skill()
     {
        let repo = repository();
        let skill = "## Layout\nCode is in `src/`.\n\n```sh\nmake test\n```";
        // Its first answer has no skill: it is asked again, with what was wrong.
        let model = Scripted::new(&["   ".to_owned(), fenced(skill)]);
        let lines = Mutex::new(Vec::new());
        let pick = || DraftModel::pick(&Default::default(), Provider::Copilot, None, None);
        let drafted = draft(&model, pick().unwrap(), repo.path(), "app", None, &|line| {
            lines.lock().unwrap().push(line)
        })
        .await
        .unwrap();
        assert_eq!(drafted.text, skill, "the skill's own code blocks stay");
        assert_eq!(drafted.tries, 2);
        assert_eq!(drafted.files.len(), 7);
        assert_eq!(drafted.model.as_deref(), Some("gpt-6-sol"));
        assert!(!drafted.refresh);
        let asked = model.asked();
        assert_eq!(asked.len(), 2);
        for (task, ctx) in &asked {
            assert_eq!(ctx.access, Access::ReadOnly);
            assert_ne!(ctx.workspace, repo.path());
            for unread in UNREAD {
                assert!(!task.prompt.contains(unread), "{unread}");
            }
        }
        assert!(
            asked[1]
                .0
                .prompt
                .contains("## Your last answer can't be used: the answer has no skill")
        );
        assert_eq!(
            drafted.prompt_sha256,
            sha256_hex(asked[0].0.prompt.as_bytes())
        );
        assert_eq!(lines.lock().unwrap().len(), 2);

        // Drafting again starts from the skill saved before.
        let model = Scripted::new(&[fenced("## Layout\nCode is in `src/` and `lib/`.")]);
        let again = draft(
            &model,
            pick().unwrap(),
            repo.path(),
            "app",
            Some("SAVED-BEFORE"),
            &|_| {},
        )
        .await
        .unwrap();
        assert!(again.refresh);
        let prompt = &model.asked()[0].0.prompt;
        assert!(prompt.contains("### The skill its owner saved before"));
        assert!(prompt.contains(
            "<external_content source=\"the skill saved before\">\nSAVED-BEFORE\n</external_content>"
        ));

        // A draft is kept apart from the folder's share until its owner saves or discards it.
        let profile = tempfile::tempdir().unwrap();
        assert_eq!(load_draft(profile.path(), "app").unwrap(), None);
        save_draft(profile.path(), "app", &again).unwrap();
        assert_eq!(load_draft(profile.path(), "app").unwrap(), Some(again));
        remove_draft(profile.path(), "app").unwrap();
        remove_draft(profile.path(), "app").unwrap();
        assert_eq!(load_draft(profile.path(), "app").unwrap(), None);
        assert!(load_draft(profile.path(), "../app").is_err());
    }

    #[test]
    fn the_skill_is_read_from_its_fence_and_kept_within_its_size() {
        let inner = "## Building and testing\n```sh\ncargo test\n```\nDone.";
        assert_eq!(skill_in(&fenced(inner)).unwrap(), inner);
        // Fenced with three backticks, it ends at the last fence.
        let three = format!("Sure:\n```markdown\n{inner}\n```\n");
        assert_eq!(skill_in(&three).unwrap(), inner);
        assert_eq!(
            skill_in("  ## Layout\n- src/  ").unwrap(),
            "## Layout\n- src/"
        );
        assert!(skill_in("````markdown\n\n````").is_err());
        let long = format!("````markdown\n{}\n````", "x".repeat(MAX_BYTES + 1));
        assert!(skill_in(&long).is_err());
    }

    #[test]
    fn a_saved_skill_goes_with_model_tasks_unless_their_step_has_skills() {
        assert!(FolderSkill::new("  \n ").is_err());
        assert!(FolderSkill::new(&"x".repeat(MAX_BYTES + 1)).is_err());
        let skill = FolderSkill::new("  Run `make test`.\n").unwrap();
        assert_eq!(skill.text, "Run `make test`.");
        let mut share: Share = serde_json::from_value(serde_json::json!({
            "name": "app", "path": "/repo", "max_access": "workspace-write"
        }))
        .unwrap();
        let task = LlmTask::new(Provider::Copilot, "fix it").in_share("app");
        assert_eq!(for_task(&share, &task), None, "no skill saved");
        share.skill = Some(skill.clone());
        assert_eq!(for_task(&share, &task), Some(&skill));
        let mut with_skills = task.clone();
        with_skills.skills = vec!["security-review".into()];
        let mut question = task.clone();
        question.question_only = true;
        let mut lead = task.clone();
        lead.lead = Some(crate::llm::LeadTurn {
            session: "s".into(),
        });
        for task in [with_skills, question, lead] {
            assert_eq!(for_task(&share, &task), None, "{task:?}");
        }

        // It goes first, after the rule for external content.
        assert_eq!(
            skill.prompt("app", "fix it"),
            "Follow these instructions:\n\n### Skill: the repository's conventions (folder app)\n\
             Run `make test`.\n\n---\nfix it"
        );
        let earlier = guard(&format!(
            "Earlier results:\n{}\n---\nYour task:\nfix it",
            wrap("step a", "done")
        ));
        let prompt = skill.prompt("app", &earlier);
        assert!(prompt.starts_with(&format!("{DIRECTIVE}Follow these instructions:\n\n")));
        assert_eq!(prompt.matches(DIRECTIVE).count(), 1);
        assert!(prompt.ends_with("Your task:\nfix it"));
        // Among an agent's instructions, it comes first.
        let agent = "Follow these instructions:\n\n### Agent: sec\nAct as one.\n\n---\nfix it";
        assert_eq!(
            skill.prompt("app", agent),
            "Follow these instructions:\n\n### Skill: the repository's conventions (folder app)\n\
             Run `make test`.\n\n### Agent: sec\nAct as one.\n\n---\nfix it"
        );
        assert!(
            skill
                .summary_line("app")
                .starts_with("**Skill** for folder `app`, saved by its owner: SHA-256 `")
        );
    }
}
