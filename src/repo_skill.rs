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
//!
//! A draft can also be for the repository's own skill, `.proofkin/skills/<name>.md` (see
//! [`crate::repository_skills`]): drafted from the file the repository keeps it in, if it has
//! one, and proposed to the repository by pull request (see [`open_pull_request`]), for its
//! maintainers to review and merge like code.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::audit::{AuditEntry, AuditLog, Outcome};
use crate::boundary::{DIRECTIVE, guard, wrap, wrap_limited};
use crate::evidence::sha256_hex;
use crate::factory::draft::{DraftModel, Reading, ask_until};
use crate::github::{GithubCredentials, Repo};
use crate::llm::{Access, Executor, LlmTask, Provider};
use crate::repository_skills::{DIR as SKILLS_DIR, lf_bytes};
use crate::shares::Share;
use crate::skills::{MAX_SKILL_BYTES, front_matter_name, parse};

/// The longest skill, in bytes.
pub const MAX_BYTES: usize = MAX_SKILL_BYTES as usize;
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
pub(crate) const INSTRUCTIONS: &str = "Follow these instructions:\n";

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

/// What was read of a repository (`gathered`), as a prompt's sections: each file as external
/// content, what was left out, and the layout.
fn sections(gathered: &Gathered) -> String {
    let mut out = String::new();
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
    out
}

/// What drafting reads of the repository at `root` (see [`gather`]) as a prompt's sections,
/// and the files it read: for other model tasks that start from a repository's docs, build
/// and CI files, such as Connect a repository's discovery of its checks.
pub(crate) fn read_for_task(root: &Path) -> Result<(String, Vec<String>)> {
    let gathered = gather(root)?;
    let read = gathered.files.iter().map(|f| f.path.clone()).collect();
    Ok((sections(&gathered), read))
}

/// The prompt that asks for a skill for the repository shared as `folder`, from what was read
/// of it (`gathered`), starting from the skill its owner saved before (`saved`) if there is one.
/// With `repository`, it asks for that skill of the repository's, starting from the file the
/// repository keeps it in instead, if it has one.
fn prompt(
    folder: &str,
    gathered: &Gathered,
    saved: Option<&str>,
    repository: Option<&RepositorySkill>,
) -> String {
    let mut out = match repository {
        None => format!(
            "Write a skill for the repository shared as folder `{folder}`: the instructions \
             every model task in the folder follows, once its owner has reviewed them.\n\n"
        ),
        Some(skill) => format!(
            "Write the skill `{}` that the repository shared as folder `{folder}` keeps in \
             `{}`: the instructions every model task in a folder of the repository follows, \
             whoever runs it, once its maintainers have reviewed and merged them.\n\n",
            skill.name, skill.file
        ),
    };
    out.push_str(
        "Below is what you may use: the repository's instructions for agents, its docs, its \
         build and CI files, and the names in its layout. The folder you run in is empty: \
         don't run commands, and don't create or change files.\n",
    );
    out.push_str(&sections(gathered));
    let kept = repository.filter(|skill| !skill.text.is_empty());
    if let Some(skill) = kept {
        let (body, _) = crate::redact::redact(parse(&skill.text).1.trim());
        out.push_str(&format!(
            "\n### The skill the repository keeps ({})\nStart from it: keep what is still true, \
             change what isn't, and add what is missing. Write its instructions only: its front \
             matter stays as it is.\n{}\n",
            skill.file,
            wrap(&format!("file {}", skill.file), &body)
        ));
    } else if let Some(saved) = saved {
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
    /// The repository's skill it is for, by name, to propose by pull request; `None`: it is
    /// for the folder's own skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// The repository's file it updates, when the repository has the skill: it was drafted
    /// from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<String>,
}

/// Asks `executor`'s model (`model`) for a skill for the repository at `root`, shared as
/// `folder`, from what [`gather`] reads of it: read-only, in an empty folder, asking again
/// while its answer has no skill (see [`ask_until`]). With `saved`, the model starts from the
/// skill its owner saved before. With `repository`, it drafts that skill of the repository's,
/// starting from the file the repository keeps it in if it has one, and the draft starts with
/// that file's front matter (or new front matter naming it). `progress` hears each try.
pub(crate) async fn draft(
    executor: &dyn Executor,
    model: DraftModel,
    root: &Path,
    folder: &str,
    saved: Option<&str>,
    repository: Option<&RepositorySkill>,
    progress: &(dyn Fn(String) + Send + Sync),
) -> Result<Draft> {
    let provider = model.provider;
    let gathered = gather(root)?;
    let base = prompt(folder, &gathered, saved, repository);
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
    let text = crate::redact::redact(&text).0;
    let updates = repository.filter(|skill| !skill.text.is_empty());
    let text = match repository {
        None => text,
        Some(skill) => {
            // Its instructions only, should the model have written front matter too.
            let body = if front_matter_of(&text).is_some() {
                parse(&text).1.trim()
            } else {
                text.as_str()
            };
            format!("{}\n\n{body}", skill.front_matter())
        }
    };
    Ok(Draft {
        text,
        files: gathered.files.into_iter().map(|f| f.path).collect(),
        left_out: gathered.left_out,
        provider,
        model: tried.model,
        effort: tried.effort,
        tries: tried.tries,
        at_ms: now_ms(),
        prompt_sha256: sha256_hex(base.as_bytes()),
        prompt_chars: base.chars().count(),
        refresh: saved.is_some() && updates.is_none(),
        repository: repository.map(|skill| skill.name.clone()),
        updates: updates.map(|skill| skill.file.clone()),
    })
}

/// How a new repository skill describes itself in its front matter: in quotes, which YAML needs
/// for its ": ".
const DESCRIPTION: &str =
    "\"How to change this repository: its layout, how to build and test it, and its conventions\"";

/// A skill the repository keeps in `.proofkin/skills/` (see [`crate::repository_skills`]),
/// or one it doesn't have yet, which Learn this repository drafts and proposes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepositorySkill {
    pub name: String,
    /// Its file, from the repository's top: `.proofkin/skills/<name>.md` for a new one.
    pub file: String,
    /// The whole file, front matter included; empty when the repository hasn't the skill.
    pub text: String,
}

impl RepositorySkill {
    /// The front matter a draft of it starts with: its file's, naming it if that doesn't,
    /// else new front matter naming and describing it.
    fn front_matter(&self) -> String {
        match front_matter_of(&self.text) {
            Some(front) if front_matter_name(front).is_some() => front.to_owned(),
            Some(front) => format!("---\nname: {}{}", self.name, &front[3..]),
            None => format!("---\nname: {}\ndescription: {DESCRIPTION}\n---", self.name),
        }
    }
}

/// `text`'s front matter, from its opening `---` through the line that closes it, if it
/// starts with one.
fn front_matter_of(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---")?;
    let close = rest.find("\n---")? + "\n---".len();
    let end = rest[close..].find('\n').map_or(rest.len(), |i| close + i);
    Some(text[..3 + end].trim_end())
}

/// Whether `name` can name a repository skill (and its file).
fn check_skill_name(name: &str) -> Result<()> {
    if !crate::profile::name_ok(name) {
        bail!(
            "the skill's name {name:?} isn't usable: use letters, digits, '-', '_' or '.', at \
             most 64, not starting with '.'"
        );
    }
    Ok(())
}

/// The skills the repository at `root` keeps, as its checkout has them, and the files left
/// out with why (see [`crate::repository_skills::load`]).
pub fn repository_skills(root: &Path) -> (Vec<RepositorySkill>, Vec<String>) {
    let loaded = crate::repository_skills::load(root);
    let mut left_out = loaded.left_out;
    let mut skills = Vec::new();
    for skill in loaded.skills {
        let path = root.join(&skill.file);
        // Only a file: a link could point anywhere.
        if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            left_out.push(format!("{}: it isn't a file", skill.file));
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => skills.push(RepositorySkill {
                name: skill.name,
                file: skill.file,
                text: text.trim_start_matches('\u{feff}').to_owned(),
            }),
            Err(e) => left_out.push(format!("{}: {e}", skill.file)),
        }
    }
    (skills, left_out)
}

/// Skill `name` of the repository at `root`: the one it keeps, or a new one, whose file
/// would be `.proofkin/skills/<name>.md`.
pub fn repository_skill(root: &Path, name: &str) -> Result<RepositorySkill> {
    check_skill_name(name)?;
    let (skills, _) = repository_skills(root);
    Ok(skills
        .into_iter()
        .find(|skill| skill.name == name)
        .unwrap_or_else(|| RepositorySkill {
            name: name.to_owned(),
            file: format!("{SKILLS_DIR}/{name}.md"),
            text: String::new(),
        }))
}

/// The file of repository skill `name` with `text`, as its owner reviewed it: as it is when
/// it starts with front matter naming the skill, else with front matter added that names and
/// describes it. It has instructions after its front matter, and at most [`MAX_BYTES`].
pub fn skill_file(name: &str, text: &str) -> Result<String> {
    check_skill_name(name)?;
    let text = text.trim();
    let file = match front_matter_of(text) {
        Some(front) => match front_matter_name(front) {
            Some(named) if named == name => text.to_owned(),
            Some(named) => bail!("its front matter names the skill '{named}', not '{name}'"),
            None => bail!("its front matter has no name: add `name: {name}`"),
        },
        None => format!("---\nname: {name}\ndescription: {DESCRIPTION}\n---\n\n{text}"),
    };
    if parse(&file).1.trim().is_empty() {
        bail!("the skill is empty: write its instructions after its front matter");
    }
    let file = format!("{file}\n");
    let size = lf_bytes(file.as_bytes());
    if size > MAX_SKILL_BYTES {
        bail!(
            "the skill is {} KB: a skill may have at most {} KB",
            size.div_ceil(1024),
            MAX_SKILL_BYTES / 1024
        );
    }
    Ok(file)
}

/// Writes `content`, repository skill `name`'s file (see [`skill_file`]), in the checkout at
/// `root`: over the file the repository keeps the skill in, else as
/// `.proofkin/skills/<name>.md`. Its file, and whether the repository had the skill. Links
/// aren't followed: a `.proofkin` or `.proofkin/skills` that is one is refused, and so is a
/// file of the skill's name that isn't the skill.
fn put_repository_skill(root: &Path, name: &str, content: &str) -> Result<(String, bool)> {
    let mut dir = root.to_path_buf();
    let mut shown = String::new();
    for part in SKILLS_DIR.split('/') {
        dir.push(part);
        if !shown.is_empty() {
            shown.push('/');
        }
        shown.push_str(part);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => bail!("{shown} in the repository isn't a folder (links aren't followed)"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&dir).with_context(|| format!("creating {shown}"))?;
            }
            Err(e) => return Err(e).with_context(|| format!("reading {shown}")),
        }
    }
    let (skills, left_out) = repository_skills(root);
    let found = skills.into_iter().find(|skill| skill.name == name);
    let updated = found.is_some();
    let file = found.map_or_else(|| format!("{SKILLS_DIR}/{name}.md"), |skill| skill.file);
    let path = root.join(&file);
    if !updated && std::fs::symlink_metadata(&path).is_ok() {
        let why = left_out
            .iter()
            .find_map(|line| line.strip_prefix(&format!("{file}: ")))
            .map(|why| format!(" ({why})"))
            .unwrap_or_default();
        bail!(
            "{file} is in the repository already, but isn't skill '{name}'{why}: rename the \
             skill, or fix the file"
        );
    }
    std::fs::write(&path, content).with_context(|| format!("writing {file}"))?;
    Ok((file, updated))
}

/// A pull request that adds or updates a repository's skill (see [`open_pull_request`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Proposal {
    pub url: String,
    /// The skill's file, from the repository's top.
    pub file: String,
    /// The new branch it comes from.
    pub branch: String,
    /// It changes a skill the repository has; else it adds one.
    pub updated: bool,
}

/// The description of the pull request that adds (or, `updated`, updates) repository skill
/// file `file`; it says what drafted it, from `drafted`, if a model did.
fn pull_request_text(file: &str, updated: bool, drafted: Option<&Draft>) -> String {
    let what = if updated { "updates" } else { "adds" };
    let mut text = format!(
        "This {what} `{file}`, a skill this repository keeps for Proofkin: once merged, every \
         model task in a folder of this repository follows it, whichever peer runs it.\n\n"
    );
    if let Some(draft) = drafted {
        let model = draft
            .model
            .as_deref()
            .map(|m| format!(" ({m})"))
            .unwrap_or_default();
        let files = if draft.files.is_empty() {
            "its folder layout".to_owned()
        } else {
            draft.files.join(", ")
        };
        let from = draft
            .updates
            .as_deref()
            .map(|file| format!(", starting from `{file}`"))
            .unwrap_or_default();
        text += &format!(
            "{}'s model{model} drafted it with Learn this repository, from {files}{from}. ",
            draft.provider
        );
    }
    text += "Its owner reviewed it before opening this pull request. Review it as you review \
             code: it goes into the prompts of the tasks here.\n";
    text
}

/// Opens a pull request, with `creds`, that puts `text` (as its owner reviewed it) in linked
/// repository `repo` as its skill `name` (see [`skill_file`]): committed on a new
/// `proofkin/skill-…` branch from the repository's branch as GitHub has it now, in a checkout
/// under `root`, over the file the repository keeps the skill in, else as
/// `.proofkin/skills/<name>.md`. `drafted`, the draft it came from if any, is named in its
/// description. Nothing is pushed when the repository says that already.
pub async fn open_pull_request(
    creds: &GithubCredentials,
    repo: &Repo,
    root: &Path,
    name: &str,
    text: &str,
    drafted: Option<&Draft>,
) -> Result<Proposal> {
    let content = skill_file(name, text)?;
    let base = creds
        .fetched_branch_head(repo)
        .await
        .with_context(|| format!("fetching {}'s {}", repo.slug, repo.branch))?;
    let checkout = crate::worktree::Worktree::for_check(&repo.path, root, &base)
        .await
        .with_context(|| format!("checking out {}", repo.branch))?;
    let (file, updated) = put_repository_skill(&checkout.path, name, &content)?;
    let verb = if updated { "Update" } else { "Add" };
    let title = format!("{verb} the repository's skill {name}");
    let (commit, _) = checkout.commit(&title).await?;
    let Some(commit) = commit.commit else {
        bail!(
            "{file} on {} says that already: there is nothing to propose",
            repo.branch
        );
    };
    let branch = format!(
        "proofkin/skill-{}-{}",
        crate::worktree::branch_part(name),
        now_ms() / 1000
    );
    creds
        .push_new_branch(repo, &commit, &branch)
        .await
        .with_context(|| format!("pushing {branch}"))?;
    let url = creds
        .create_pr(
            repo,
            &branch,
            &title,
            &pull_request_text(&file, updated, drafted),
        )
        .await?;
    Ok(Proposal {
        url,
        file,
        branch,
        updated,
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
        timed_out: false,
        account: None,
        mcp: Vec::new(),
        images: Vec::new(),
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
        let asked = prompt("app", &gathered, None, None);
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
            prompt("app", &gathered, None, None)
                .contains("Not read, as there was too much to read: ")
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
        let drafted = draft(
            &model,
            pick().unwrap(),
            repo.path(),
            "app",
            None,
            None,
            &|line| lines.lock().unwrap().push(line),
        )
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
            None,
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

    #[tokio::test]
    async fn a_draft_for_the_repositorys_skill_starts_from_its_file_and_keeps_its_front_matter() {
        let repo = repository();
        let kept = "---\nname: app-dev\ndescription: How to change app\n---\nRun `make old`.\n";
        put(repo.path(), ".proofkin/skills/dev.md", kept);
        let (skills, left_out) = repository_skills(repo.path());
        assert!(left_out.is_empty(), "{left_out:?}");
        let skill = repository_skill(repo.path(), "app-dev").unwrap();
        assert_eq!(
            skills,
            [RepositorySkill {
                name: "app-dev".into(),
                file: ".proofkin/skills/dev.md".into(),
                text: kept.into(),
            }]
        );
        assert_eq!(skill, skills[0]);
        // One the repository hasn't yet would go in a file of its name.
        let new = repository_skill(repo.path(), "app-review").unwrap();
        assert_eq!(new.file, ".proofkin/skills/app-review.md");
        assert_eq!(new.text, "");
        assert!(repository_skill(repo.path(), "../app").is_err());
        let pick = || DraftModel::pick(&Default::default(), Provider::Copilot, None, None);

        // Drafted from the repository's file, not the folder's saved skill; its front matter
        // stays, and the model's own is left out.
        let answer = fenced("---\nname: other\n---\n## Building and testing\nRun `make test`.");
        let model = Scripted::new(&[answer]);
        let drafted = draft(
            &model,
            pick().unwrap(),
            repo.path(),
            "app",
            Some("SAVED-BEFORE"),
            Some(&skill),
            &|_| {},
        )
        .await
        .unwrap();
        assert_eq!(
            drafted.text,
            "---\nname: app-dev\ndescription: How to change app\n---\n\n\
             ## Building and testing\nRun `make test`."
        );
        assert_eq!(drafted.repository.as_deref(), Some("app-dev"));
        assert_eq!(drafted.updates.as_deref(), Some(".proofkin/skills/dev.md"));
        assert!(!drafted.refresh);
        let prompt = &model.asked()[0].0.prompt;
        assert!(
            prompt.contains("Write the skill `app-dev` that the repository shared as folder `app`")
        );
        assert!(prompt.contains(
            "### The skill the repository keeps (.proofkin/skills/dev.md)\nStart from it"
        ));
        assert!(prompt.contains(
            "<external_content source=\"file .proofkin/skills/dev.md\">\nRun `make old`.\n\
             </external_content>"
        ));
        assert!(!prompt.contains("SAVED-BEFORE"), "{prompt}");

        // A new one starts from the folder's saved skill, under front matter naming it.
        let model = Scripted::new(&[fenced("Run `make test`.")]);
        let drafted = draft(
            &model,
            pick().unwrap(),
            repo.path(),
            "app",
            Some("SAVED-BEFORE"),
            Some(&new),
            &|_| {},
        )
        .await
        .unwrap();
        assert_eq!(
            drafted.text,
            format!("---\nname: app-review\ndescription: {DESCRIPTION}\n---\n\nRun `make test`.")
        );
        assert_eq!(drafted.updates, None);
        assert!(drafted.refresh);
        assert!(model.asked()[0].0.prompt.contains("SAVED-BEFORE"));
    }

    #[test]
    fn a_repository_skill_file_names_its_skill_and_goes_where_the_repository_keeps_it() {
        // Front matter naming the skill is kept; without any, it gets front matter.
        let reviewed = "---\nname: app-dev\ndescription: Ours\n---\nRun `make test`.";
        assert_eq!(
            skill_file("app-dev", &format!("\n{reviewed}\n\n")).unwrap(),
            format!("{reviewed}\n")
        );
        let added = skill_file("app-dev", "Run `make test`.").unwrap();
        assert_eq!(
            added,
            format!("---\nname: app-dev\ndescription: {DESCRIPTION}\n---\n\nRun `make test`.\n")
        );
        // Front matter YAML reads (#2033).
        assert_eq!(crate::skills::front_matter_error(&added), None);
        assert_eq!(
            parse(&added).0,
            "How to change this repository: its layout, how to build and test it, and its \
             conventions"
        );
        for (text, error) in [
            (
                "---\nname: other\n---\nRun it.",
                "its front matter names the skill 'other', not 'app-dev'",
            ),
            (
                "---\ndescription: Ours\n---\nRun it.",
                "its front matter has no name: add `name: app-dev`",
            ),
            (
                "---\nname: app-dev\n---\n  \n",
                "the skill is empty: write its instructions after its front matter",
            ),
            (
                "  ",
                "the skill is empty: write its instructions after its front matter",
            ),
        ] {
            let refused = skill_file("app-dev", text).unwrap_err();
            assert_eq!(format!("{refused:#}"), error, "{text:?}");
        }
        assert!(skill_file("app-dev", &"x".repeat(MAX_BYTES)).is_err());
        let exact = reviewed.replace('\n', "\r\n") + &"x".repeat(MAX_BYTES - reviewed.len() - 1);
        let file = skill_file("app-dev", &exact).unwrap();
        assert_eq!(file.replace("\r\n", "\n").len(), MAX_BYTES);
        assert!(skill_file("app-dev", &(exact + "x")).is_err());
        let bad = skill_file("../app", "Run it.").unwrap_err();
        assert!(
            format!("{bad:#}").starts_with("the skill's name \"../app\" isn't usable"),
            "{bad:#}"
        );

        // A new skill goes in a file of its name, and the folders are made.
        let root = tempfile::tempdir().unwrap();
        let read = |file: &str| std::fs::read_to_string(root.path().join(file)).unwrap();
        let content = skill_file("app-dev", "Run `make test`.").unwrap();
        assert_eq!(
            put_repository_skill(root.path(), "app-dev", &content).unwrap(),
            (".proofkin/skills/app-dev.md".to_owned(), false)
        );
        assert_eq!(read(".proofkin/skills/app-dev.md"), content);
        // One the repository has is written over its own file, whatever its file's name.
        put(
            root.path(),
            ".proofkin/skills/review.md",
            "---\nname: app-review\n---\nOld.\n",
        );
        let review = skill_file("app-review", "---\nname: app-review\n---\nNew.").unwrap();
        assert_eq!(
            put_repository_skill(root.path(), "app-review", &review).unwrap(),
            (".proofkin/skills/review.md".to_owned(), true)
        );
        assert_eq!(read(".proofkin/skills/review.md"), review);
        assert!(!root.path().join(".proofkin/skills/app-review.md").exists());
        // A file of the skill's name that is another skill isn't written over.
        let other = "---\nname: app-new\n---\nOld.\n";
        put(root.path(), ".proofkin/skills/app-old.md", other);
        let refused = put_repository_skill(
            root.path(),
            "app-old",
            &skill_file("app-old", "New.").unwrap(),
        )
        .unwrap_err();
        assert!(
            format!("{refused:#}").starts_with(
                ".proofkin/skills/app-old.md is in the repository already, but isn't skill \
                 'app-old'"
            ),
            "{refused:#}"
        );
        assert_eq!(read(".proofkin/skills/app-old.md"), other);
        #[cfg(unix)]
        {
            // Links aren't followed: nothing is written where `.proofkin` points.
            let linked = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), linked.path().join(".proofkin")).unwrap();
            let refused = put_repository_skill(linked.path(), "app-dev", &content).unwrap_err();
            assert_eq!(
                format!("{refused:#}"),
                ".proofkin in the repository isn't a folder (links aren't followed)"
            );
            assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
        }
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
