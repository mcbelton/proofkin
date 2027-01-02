//! A repository's own skills: Markdown files with front matter in `.proofkin/skills/` at the
//! top of a folder, tracked by git and versioned with the code. The worker that runs a model
//! task in the folder reads them from the task's workspace, as the commit it works on has
//! them, so they go with every step there whichever peer runs it.
//!
//! The requester has already put the skills its step names in the prompt (built in, profile
//! or plugin; see [`crate::skills::Skills::sections`]), all but those only the folder's
//! repository keeps, which it names with no text ([`crate::skills::Skills::sections_in`]). A
//! repository skill of the same name as one in the prompt takes the place of the requester's,
//! unless the requester's is a profile skill whose front matter says `overrides: repository`:
//! then the repository's is left out. The other repository skills go first among the task's
//! instructions. The worker's signed output names each one by its hash, and says which it
//! left out and why.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::boundary::{DIRECTIVE, guard};
use crate::evidence::sha256_hex;
use crate::llm::{LlmTask, thousands};
use crate::profile::validate_name;
use crate::repo_lessons::{git_output, git_stdout};
use crate::repo_skill::INSTRUCTIONS;
use crate::skills::{MAX_SKILL_BYTES, SkillSection, front_matter_name, parse};

/// Where a repository keeps its skills, from its top.
pub const DIR: &str = ".proofkin/skills";
/// The first release whose workers read a repository's skills: an older one runs a step
/// without a skill that only its folder's repository keeps (the plan check warns of it).
pub const SINCE: &str = "0.56.1";
/// The most of all of a repository's skills that goes into a prompt, in bytes.
const MAX_TOTAL_BYTES: usize = 128 * 1024;
/// Why a skill that would go over [`MAX_TOTAL_BYTES`] is left out.
const TOO_MUCH: &str = "the repository's skills would be over 128 KB in all";
/// What the signed output says of a repository skill the requester's skill overrides,
const OVERRIDDEN: &str = ", not used: the requester's skill of that name overrides it";
/// of one that took the place of the requester's skill,
const REPLACED: &str = ", instead of the requester's skill of that name";
/// of one that goes next to the requester's skill of its name (not found to replace),
const NEXT_TO: &str = ", next to the requester's skill of that name";
/// and of one the step names that the requester sent no text for: only the repository has it.
const NAMED: &str = ", which the step names (the requester has no skill of that name)";

/// A skill of the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoSkill {
    pub name: String,
    /// Its file, from the repository's top (`.proofkin/skills/<file>.md`).
    pub file: String,
    /// Its instructions, without the front matter.
    pub body: String,
}

/// A repository's skills, and the files left out with why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    pub skills: Vec<RepoSkill>,
    pub left_out: Vec<String>,
}

/// The repository's skills put in a task's prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub prompt: String,
    /// What the worker's signed output says of them: a line each.
    pub summary: String,
}

/// Whether a repository's skills go with `task`: a model task, not a chat question or a lead
/// turn (as the folder's saved skill, see [`crate::repo_skill::for_task`]).
pub fn goes_with(task: &LlmTask) -> bool {
    task.runs_model() && !task.question_only && task.lead.is_none()
}

/// The skills of the repository checked out at `root`, sorted by file. Links aren't followed
/// (one could point anywhere on this machine); a file that isn't a usable skill is left out,
/// and so is what goes over [`MAX_TOTAL_BYTES`] in all.
pub fn load(root: &Path) -> Loaded {
    let mut skills: Vec<RepoSkill> = Vec::new();
    let mut left_out = Vec::new();
    let files = match skill_files(root) {
        Ok(files) => files,
        Err(why) => {
            left_out.push(why);
            return Loaded { skills, left_out };
        }
    };
    let mut total = 0;
    for path in files {
        let base = path.file_name().unwrap_or_default().to_string_lossy();
        let file = format!("{DIR}/{base}");
        let (name, body) = match read(&path) {
            Ok(read) => read,
            Err(e) => {
                left_out.push(format!("{file}: {e:#}"));
                continue;
            }
        };
        if skills.iter().any(|s| s.name == name) {
            left_out.push(format!("{file}: another file is skill '{name}' already"));
        } else if total + body.len() > MAX_TOTAL_BYTES {
            left_out.push(format!("{file}: {TOO_MUCH}"));
        } else {
            total += body.len();
            skills.push(RepoSkill { name, file, body });
        }
    }
    Loaded { skills, left_out }
}

/// The skill files of the repository at `root`, sorted; none if it has no skills folder.
pub(crate) fn skill_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    for folder in [".proofkin", DIR] {
        match std::fs::symlink_metadata(root.join(folder)) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(format!("{folder} isn't a folder (links aren't followed)")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("{folder}: {e}")),
        }
    }
    let why = |e: std::io::Error| format!("{DIR}: {e}");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root.join(DIR)).map_err(why)? {
        let path = entry.map_err(why)?.path();
        if path.extension().is_some_and(|e| e == "md") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The file's size counting each CRLF as one LF.
pub(crate) fn lf_bytes(bytes: &[u8]) -> u64 {
    let crlf = bytes.windows(2).filter(|pair| *pair == b"\r\n").count() as u64;
    bytes.len() as u64 - crlf
}

/// The size, as [`lf_bytes`] counts it, that skill `file` has once commit `head` merges into
/// commit `base`, both in the clone at `clone`, whose checkout, index and branches stay as they
/// are: 0 when the merge has no such file. None when the two conflict, anywhere in the
/// repository: no size is known then, and `head`'s own says nothing of the merge's. Compare it
/// with [`MAX_SKILL_BYTES`].
pub(crate) async fn merged_skill_bytes(
    clone: &Path,
    base: &str,
    head: &str,
    file: &str,
) -> Result<Option<u64>> {
    let merge = ["merge-tree", "--write-tree", "--no-messages", base, head];
    let out = git_output(clone, &merge).await?;
    // Exit 1 with a tree means conflicts. Without a tree, keep Git's diagnostic.
    if out.status.code() == Some(1) && out.stdout.first().is_some_and(u8::is_ascii_hexdigit) {
        return Ok(None);
    }
    let tree = git_stdout(out, &merge)?;
    let listing = ["ls-tree", "-z", "--full-tree", tree.trim(), "--", file];
    let entry = git_stdout(git_output(clone, &listing).await?, &listing)?;
    // `<mode> <type> <object>\t<path>`, or nothing.
    let Some((about, _)) = entry.split_once('\t') else {
        return Ok(Some(0));
    };
    let object = about.rsplit(' ').next().unwrap_or_default();
    let blob = ["cat-file", "blob", object];
    let out = git_output(clone, &blob).await?;
    // Its bytes, not text: replacing any that aren't UTF-8 would change their number.
    let size = lf_bytes(&out.stdout);
    git_stdout(out, &blob)?;
    Ok(Some(size))
}

/// A skill file's name (its front matter's, else its file's) and instructions.
fn read(path: &Path) -> Result<(String, String)> {
    let meta = std::fs::symlink_metadata(path).context("reading it")?;
    if !meta.is_file() {
        bail!("it isn't a file (links aren't followed)");
    }
    // CRLF can at most double a file's size, so a larger one can't fit: refuse it unread.
    if meta.len() > 2 * MAX_SKILL_BYTES {
        bail!(
            "it is {} bytes, over {} KB; skills go into prompts, keep them short",
            thousands(meta.len()),
            MAX_SKILL_BYTES / 1024,
        );
    }
    // Keep only what could fit, but count to EOF for the exact overage. Overlap chunks
    // by one byte so lf_bytes sees even a CRLF split between reads.
    let mut file = std::fs::File::open(path).context("reading it")?;
    let mut bytes = Vec::new();
    let mut size = 0;
    let mut buf = [0; 8192 + 1];
    loop {
        let n = file.read(&mut buf[1..]).context("reading it")?;
        if n == 0 {
            break;
        }
        size += lf_bytes(&buf[..=n]) - 1;
        if size <= MAX_SKILL_BYTES {
            bytes.extend_from_slice(&buf[1..=n]);
        }
        buf[0] = buf[n];
    }
    if size > MAX_SKILL_BYTES {
        let over = size - MAX_SKILL_BYTES;
        let unit = if over == 1 { "byte" } else { "bytes" };
        bail!(
            "it is {} {unit} over {} KB ({} of {} bytes, counted with LF line ends); \
             skills go into prompts, keep them short",
            thousands(over),
            MAX_SKILL_BYTES / 1024,
            thousands(size),
            thousands(MAX_SKILL_BYTES),
        );
    }
    let text = String::from_utf8(bytes).context("reading it")?;
    let text = text.trim_start_matches('\u{feff}');
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_owned();
    let name = front_matter_name(text).unwrap_or(stem);
    validate_name(&name).with_context(|| format!("its name {name:?} isn't usable"))?;
    let body = parse(text).1.trim();
    if body.is_empty() {
        bail!("it has no instructions after its front matter");
    }
    Ok((name, body.to_owned()))
}

impl Loaded {
    /// `prompt` with the repository's skills: each takes the place of the requester's skill
    /// of its name (found by `sent`), unless the requester's overrides it; the others go
    /// first among the instructions. `named` are the skills the task's step follows, as its
    /// requester resolved them.
    pub fn apply(&self, prompt: &str, named: &[String], sent: &[SkillSection]) -> Applied {
        let mut text = prompt.to_owned();
        let mut first = String::new();
        let mut summary = String::new();
        for skill in &self.skills {
            let (name, file, body) = (&skill.name, &skill.file, &skill.body);
            let hash = sha256_hex(body.as_bytes());
            let short = &hash[..12];
            let line = format!("**Repository skill** `{name}` (`{file}`): SHA-256 `{short}…`");
            let section = format!("\n### Skill: {name} (from the repository, {file})\n{body}\n");
            let theirs = sent.iter().find(|s| &s.name == name);
            let note = if theirs.is_some_and(|s| s.overrides_repository) {
                OVERRIDDEN
            } else if theirs.is_some_and(|s| replace(&mut text, s, &section)) {
                REPLACED
            } else if named.contains(name) {
                first += &section;
                if text.contains(&format!("\n### Skill: {name}\n")) {
                    NEXT_TO
                } else {
                    NAMED
                }
            } else {
                first += &section;
                ""
            };
            summary += &format!("{line}{note}\n");
        }
        for why in &self.left_out {
            summary += &format!("**Repository skill** left out: {why}\n");
        }
        if !first.is_empty() {
            let rest = text.strip_prefix(DIRECTIVE).unwrap_or(&text);
            text = guard(&match rest.strip_prefix(INSTRUCTIONS) {
                Some(after) => format!("{INSTRUCTIONS}{first}{after}"),
                None => format!("{INSTRUCTIONS}{first}\n---\n{rest}"),
            });
        }
        Applied {
            prompt: text,
            summary,
        }
    }
}

/// Replaces the section `sent` describes in `prompt` with `with`; false if it isn't there as
/// sent.
fn replace(prompt: &mut String, sent: &SkillSection, with: &str) -> bool {
    let header = format!("\n### Skill: {}\n", sent.name);
    let same = |body: &str| sha256_hex(body.as_bytes()) == sent.sha256;
    let mut from = 0;
    while let Some(at) = prompt[from..].find(&header).map(|i| from + i) {
        let start = at + header.len();
        let end = start + sent.len;
        if prompt.get(start..end).is_some_and(same) && prompt[end..].starts_with('\n') {
            prompt.replace_range(at..=end, with);
            return true;
        }
        // The header starts with a newline: the next character starts on a boundary.
        from = at + 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, file: &str, text: &str) {
        let path = root.join(DIR).join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn repository_skill_limit_counts_crlf_as_lf_without_changing_the_body() {
        let dir = tempfile::tempdir().unwrap();
        let header = "---\nname: style\n---\n";
        let first = "Keep this\rreturn.\n";
        let rest = "x".repeat(MAX_SKILL_BYTES as usize - header.len() - first.len());
        for newline in ["\n", "\r\n"] {
            let body = first.replace('\n', newline) + &rest;
            let text = header.replace('\n', newline) + &body;
            put(dir.path(), "style.md", &text);
            let loaded = load(dir.path());
            assert!(loaded.left_out.is_empty(), "{:?}", loaded.left_out);
            assert_eq!(loaded.skills[0].name, "style");
            assert_eq!(loaded.skills[0].body, body);

            put(dir.path(), "style.md", &(text + "x"));
            let loaded = load(dir.path());
            assert!(loaded.skills.is_empty());
            assert!(loaded.left_out[0].contains("style.md: it is 1 byte over 64 KB"));
        }
    }

    #[test]
    fn unusable_repository_skill_files_are_left_out_and_said_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "a-style.md", "---\nname: style\n---\nUse tabs.");
        put(root, "b-style.md", "---\nname: style\n---\nUse spaces.");
        put(root, "big.md", &"x".repeat(MAX_SKILL_BYTES as usize + 1));
        put(root, "empty.md", "---\nname: empty\n---\n");
        put(root, "notes.txt", "Not a skill.");
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("secret"), root.join(DIR).join("link.md")).unwrap();

        let loaded = load(root);
        assert_eq!(
            loaded.skills,
            [RepoSkill {
                name: "style".into(),
                file: ".proofkin/skills/a-style.md".into(),
                body: "Use tabs.".into(),
            }]
        );
        let said = loaded.left_out.join("\n");
        for why in [
            ".proofkin/skills/b-style.md: another file is skill 'style' already",
            ".proofkin/skills/big.md: it is 1 byte over 64 KB",
            ".proofkin/skills/empty.md: it has no instructions",
        ] {
            assert!(said.contains(why), "{said}");
        }
        #[cfg(unix)]
        assert!(
            said.contains(".proofkin/skills/link.md: it isn't a file (links aren't followed)"),
            "{said}"
        );
        assert!(!said.contains("notes.txt"), "{said}");
        let applied = loaded.apply("Do it", &[], &[]);
        assert!(
            applied
                .summary
                .contains("**Repository skill** left out: .proofkin/skills/big.md"),
            "{}",
            applied.summary
        );
        assert!(load(&root.join("nowhere")).skills.is_empty());
    }

    /// Issue #5014: as #4948 was, 65,333 bytes at its head, while its base grew.
    #[tokio::test]
    async fn a_skill_is_measured_as_its_merge_into_the_base_makes_it_without_a_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = async |args: &[&str]| {
            let name = ["-c", "user.name=t"];
            let email = ["-c", "user.email=t@example.invalid"];
            let args = [&name[..], &email, &["-c", "core.autocrlf=false"], args].concat();
            let out = git_output(root, &args).await.unwrap();
            git_stdout(out, &args).unwrap().trim().to_owned()
        };
        // Commits `text` as the skill on the fork.
        let commit = async |fork: &str, text: &str| {
            if !fork.is_empty() {
                git(&["checkout", "-q", "--detach", fork]).await;
            }
            put(root, "dev.md", text);
            git(&["add", "-A"]).await;
            git(&["commit", "-q", "-m", "Change the skill"]).await;
            git(&["rev-parse", "HEAD"]).await
        };
        let middle = "Rule.\n".repeat(20);
        let text = |top: usize, end: &str| format!("{}\n{middle}{end}\n", "x".repeat(top));
        let top = 65_333 - text(0, "New.").len();
        git(&["init", "-q"]).await;
        let fork = commit("", &text(top, "Old.")).await;
        let head = commit(&fork, &text(top, "New.")).await;
        let file = format!("{DIR}/dev.md");
        let measured = async |base: &str| merged_skill_bytes(root, base, &head, &file).await;
        assert_eq!(measured(&fork).await.unwrap(), Some(65_333));

        for (grown, merged) in [(441, 65_774), (203, MAX_SKILL_BYTES)] {
            let base = commit(&fork, &text(top + grown, "Old.")).await;
            put(root, "dev.md", "Not committed.\n");
            assert_eq!(measured(&base).await.unwrap(), Some(merged));
            assert_eq!(git(&["rev-parse", "HEAD"]).await, base);
            let left = std::fs::read_to_string(root.join(&file)).unwrap();
            assert_eq!(left, "Not committed.\n");
            git(&["checkout", "-q", "--", "."]).await;
        }

        // No size stands in for a merge that conflicts or can't be made.
        let base = commit(&fork, &text(top, "Other.")).await;
        assert_eq!(measured(&base).await.unwrap(), None);
        let failed = measured(&"d4".repeat(20)).await.unwrap_err();
        assert!(
            format!("{failed:#}").contains("merge-tree failed"),
            "{failed:#}"
        );
    }

    #[test]
    fn a_skill_checked_out_with_crlf_line_endings_is_measured_as_stored() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!("{}\n", "x".repeat(217)).repeat(200)
            + &format!("{}\n", "x".repeat(216)).repeat(100);
        assert_eq!(text.len(), 65_300);
        assert_eq!(text.lines().count(), 300);
        let crlf = text.replace('\n', "\r\n");
        assert!(crlf.len() as u64 > MAX_SKILL_BYTES);
        put(dir.path(), "lessons.md", &crlf);

        let loaded = load(dir.path());
        assert!(loaded.left_out.is_empty(), "{:?}", loaded.left_out);
        assert_eq!(loaded.skills[0].name, "lessons");
        assert_eq!(loaded.skills[0].body, crlf.trim());
    }

    #[test]
    fn left_out_note_says_how_many_bytes_over_the_limit_with_lf_line_ends() {
        let dir = tempfile::tempdir().unwrap();
        // With CRLF the file is just within twice the limit and pairs straddle read buffers.
        for newline in ["\n", "\r\n"] {
            let text = "x".repeat(505) + &newline.repeat(65_283);
            put(dir.path(), "over.md", &text);
            let loaded = load(dir.path());
            assert!(loaded.skills.is_empty());
            assert_eq!(
                loaded.apply("Do it", &[], &[]).summary,
                "**Repository skill** left out: .proofkin/skills/over.md: it is 252 bytes over \
                 64 KB (65,788 of 65,536 bytes, counted with LF line ends); skills go into \
                 prompts, keep them short\n"
            );
        }
    }

    #[test]
    fn a_skill_file_over_twice_the_limit_is_refused_by_its_size_without_being_read() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "notes.md", "");
        let file = std::fs::File::options()
            .write(true)
            .open(dir.path().join(DIR).join("notes.md"))
            .unwrap();
        for (size, why) in [
            (
                2 * MAX_SKILL_BYTES,
                "it is 65,536 bytes over 64 KB (131,072 of 65,536 bytes, counted with LF line ends)",
            ),
            // Only the check before the read gives the size as checked out.
            (2 * MAX_SKILL_BYTES + 1, "it is 131,073 bytes, over 64 KB"),
        ] {
            file.set_len(size).unwrap();
            let loaded = load(dir.path());
            assert!(loaded.skills.is_empty());
            assert_eq!(
                loaded.left_out,
                [format!(
                    "{DIR}/notes.md: {why}; skills go into prompts, keep them short"
                )]
            );
        }
    }
}
