//! Making room in the development skill (#3682). The model only drafts text. The boss
//! checks the rewrite, measures it and opens it through the ordinary lessons flow.

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::proposals::{
    BRANCH, WEEK, file_at, lesson_line, lesson_said, over_margin, size_warning, spanned,
};
use super::{Following, Github, LessonsPull, Skill, Store, ask, clean, git, line, merge, scope};
use crate::boundary::{guard, wrap};
use crate::evidence::sha256_hex;
use crate::github::Repo;
use crate::outbound::code_span;
use crate::repository_skills::lf_bytes;
use crate::skills::MAX_SKILL_BYTES;
use crate::tracker::Api;
use crate::{Executor, Profile};

/// How long after its creation a compaction this boss didn't check holds back fitting.
const FOREIGN_HOLD_SECS: u64 = 24 * 60 * 60;

const FOREIGN: &str = "A compaction from another boss, or one this boss lost track of: \
     review it on GitHub, or decline it here";

impl LessonsPull {
    pub(super) fn foreign_compaction(&self) -> bool {
        self.compaction && self.commit.is_empty()
    }

    /// Whether new lessons wait for this compaction instead of being fitted to the skill.
    pub(super) fn holds_fitting(&self, now: u64) -> bool {
        self.compaction
            && (!self.foreign_compaction()
                || self.following.merged
                || now.saturating_sub(self.at_unix) < FOREIGN_HOLD_SECS)
    }

    /// What the row of a foreign compaction says at `now`.
    pub(super) fn foreign_notice(&self, now: u64) -> String {
        if self.following.merged {
            return "A compaction from another boss, or one this boss lost track of, merged: new \
                    lessons wait until the boss checks the merge"
                .into();
        }
        let lessons = if self.holds_fitting(now) {
            "New lessons wait until it is merged, closed or declined, for at most 24 hours from \
             its creation"
        } else {
            "It was created over 24 hours ago: new lessons are fitted while space remains in the \
             skill"
        };
        format!("{FOREIGN}. {lessons}")
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct State {
    /// A gathering can see a full skill even when none of its lessons fit.
    pending: bool,
    /// Don't immediately recompact a partial saving.
    seen: String,
    /// After a decline, a fresh size refusal and the end of the wait are both required.
    declined_at: Option<u64>,
    /// The checked input while opening a compaction; otherwise a local scheduling hint.
    local: Option<String>,
    /// Kept across a lost create reply, until the pull request is recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    opening: Option<Opening>,
    pub(super) retry_at: u64,
    /// Propose even a small queue once the fetched branch contains this merge.
    pub(super) flush_after: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Opening {
    branch: String,
    file: String,
    /// The checked rewrite's mode and blob, as [`skill_entry`] gives them.
    rewrite: String,
    warning: String,
    /// The branch's newest pull request before this attempt, or 0: this attempt's is newer.
    #[serde(default)]
    after: u64,
}

fn digest(text: &str) -> String {
    sha256_hex(text.replace("\r\n", "\n").as_bytes())
}

pub(super) fn candidate(text: &str) -> bool {
    over_margin(lf_bytes(text.as_bytes()))
        && merge::split(text).1.iter().any(|line| scope::bullet(line))
}

impl State {
    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn observe(&mut self, text: &str) {
        if self.declined_at.is_none() {
            self.pending = candidate(text) && self.seen != digest(text);
        }
    }

    pub(super) fn declined(&mut self, closed: u64) {
        self.declined_at = Some(closed);
        self.pending = false;
    }

    pub(super) fn wait_notice(closed: u64) -> String {
        format!(
            ". The last compaction was declined; the next needs a new lesson that won't fit \
             and can be offered no earlier than {} UTC (7 days after closing)",
            crate::runs::utc(closed.saturating_add(WEEK))
        )
    }

    pub(super) fn size_refused(&mut self, now: u64, warning: &mut String) {
        if let Some(closed) = self.declined_at {
            self.pending = true;
            if now < closed.saturating_add(WEEK) {
                warning.push_str(&Self::wait_notice(closed));
            }
        }
    }

    pub(super) fn waiting(&self, now: u64) -> bool {
        self.declined_at
            .is_some_and(|closed| !self.pending || now < closed.saturating_add(WEEK))
    }

    pub(super) fn finished(&mut self, text: &str, flush_after: Option<&str>) {
        self.seen = digest(text);
        self.opening = None;
        self.declined_at = None;
        self.pending = false;
        self.retry_at = 0;
        self.flush_after = flush_after.map(str::to_owned);
    }

    /// Whether a compaction may be open on GitHub without its pull request recorded.
    pub(super) fn is_opening(&self) -> bool {
        self.opening.is_some()
    }

    pub(super) fn due(&self, repo: &Repo, now: u64) -> bool {
        (self.pending && !self.waiting(now))
            || (self.declined_at.is_none()
                && local_candidate(repo)
                    .is_some_and(|hash| hash != self.seen && self.local.as_ref() != Some(&hash)))
    }

    /// Two bosses drafting the same skill race for the same new-branch lease, not
    /// separate timestamped branches. A decline or failed attempt allows a new name.
    pub(super) fn branch(&self, text: &str) -> String {
        let attempt = self.retry_at.max(self.declined_at.unwrap_or_default());
        format!("{BRANCH}compact-{}-{attempt}", &digest(text)[..16])
    }

    pub(super) fn remember_opening(
        &mut self,
        branch: &str,
        skill: &Skill,
        rewrite: String,
        warning: &str,
        after: u64,
    ) {
        // Fetching doesn't update the reading copy. Record the input used to name the branch.
        self.local = Some(digest(&skill.text));
        self.opening = Some(Opening {
            branch: branch.to_owned(),
            file: skill.file.clone(),
            rewrite,
            warning: warning.to_owned(),
            after,
        });
    }

    fn opening_for(&self, suffix: &str, file: &str) -> Option<&Opening> {
        let (hash, attempt) = suffix.split_once('-')?;
        let local = self.local.as_deref()?;
        self.opening.as_ref().filter(|opening| {
            !attempt.is_empty() && local.get(..16) == Some(hash) && opening.file == file
        })
    }
}

/// The skill's mode and blob at `head`, to compare the committed file without decoding an
/// arbitrary head as lossy UTF-8.
pub(super) async fn skill_entry(repo: &Repo, head: &str, file: &str) -> Result<Option<String>> {
    let entry = git(&repo.path, &["ls-tree", "-z", head, "--", file]).await?;
    let Some((metadata, path)) = entry.split_once('\t') else {
        return Ok(None);
    };
    if path.strip_suffix('\0') != Some(file) {
        return Ok(None);
    }
    let file = metadata.starts_with("100644 blob ") || metadata.starts_with("100755 blob ");
    Ok(file.then(|| metadata.to_owned()))
}

/// The commit `head` forked from `base` at, if `head` still holds the checked rewrite and that
/// commit the skill it was made from. A rebase can move the fork without changing either.
async fn checked_base(
    repo: &Repo,
    head: &str,
    base: &str,
    opening: &Opening,
    input: Option<&str>,
) -> Result<Option<String>> {
    if skill_entry(repo, head, &opening.file).await?.as_ref() != Some(&opening.rewrite) {
        return Ok(None);
    }
    let Some(fork) = merge::common_ancestor(repo, head, base).await? else {
        return Ok(None);
    };
    let before = file_at(&repo.path, &fork, &opening.file).await?;
    Ok((input == Some(digest(&before).as_str())).then_some(fork))
}

const INCOMPLETE: &str = "GitHub didn't list the compaction's pull requests completely";

/// The pull requests opened from `branch`, in any state, newest first.
async fn pulls_from(api: &dyn Api, repo: &Repo, branch: &str) -> Result<Vec<Value>> {
    let (owner, name) = repo.slug.split_once('/').context("expected owner/name")?;
    let data = crate::pulls::reviews::confirmed(
        api.graphql(
            "query LostCompaction($owner: String!, $name: String!, $branch: String!) {
                repository(owner: $owner, name: $name) {
                    pullRequests(headRefName: $branch, first: 100,
                                 orderBy: {field: CREATED_AT, direction: DESC}) {
                        nodes { number state baseRefName isCrossRepository createdAt }
                    }
                }
            }",
            json!({"owner": owner, "name": name, "branch": branch}),
        )
        .await?,
    )?;
    let pulls = &data["repository"]["pullRequests"]["nodes"];
    Ok(pulls.as_array().context(INCOMPLETE)?.clone())
}

/// The number of the newest pull request opened from `branch`, or 0. An earlier attempt can
/// have used the same branch name.
pub(super) async fn newest_from(api: &dyn Api, repo: &Repo, branch: &str) -> Result<u64> {
    let mut newest = 0;
    for pr in pulls_from(api, repo, branch).await? {
        newest = newest.max(pr["number"].as_u64().context(INCOMPLETE)?);
    }
    Ok(newest)
}

/// The pull request that the attempt `opening` opened, and when it was created, if it closed or
/// merged before the boss recorded it.
async fn ended(api: &dyn Api, repo: &Repo, opening: &Opening) -> Result<Option<(u64, u64)>> {
    let missing = INCOMPLETE;
    let mut newest = None;
    for pr in pulls_from(api, repo, &opening.branch).await? {
        if pr["isCrossRepository"].as_bool().context(missing)?
            || pr["baseRefName"].as_str().context(missing)? != repo.branch
        {
            continue;
        }
        let number = pr["number"].as_u64().context(missing)?;
        // An earlier attempt's says nothing of this one, even reopened.
        if number <= opening.after {
            continue;
        }
        if pr["state"].as_str().context(missing)? == "OPEN" {
            return Ok(None);
        }
        if newest.is_none() {
            newest = Some((
                number,
                crate::pulls::pull_time(&pr["createdAt"])?.context(missing)?,
            ));
        }
    }
    Ok(newest)
}

/// A clone can already be full before the first gathering. This is only a scheduling
/// hint: draft always uses the development skill at the fetched base.
fn local_candidate(repo: &Repo) -> Option<String> {
    let files = crate::repository_skills::skill_files(&repo.path).ok()?;
    files.iter().find_map(|path| {
        let meta = std::fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX_SKILL_BYTES * 2 || !over_margin(meta.len()) {
            return None;
        }
        let text = std::fs::read_to_string(path).ok()?;
        let name = crate::skills::front_matter_name(text.trim_start_matches('\u{feff}'))
            .unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
        ((files.len() == 1 || super::development_name(&name)) && candidate(&text))
            .then(|| digest(&text))
    })
}

/// A compaction open on GitHub into the linked branch.
pub(super) struct OpenCompaction {
    number: u64,
    branch: String,
    /// When it was created.
    at_unix: u64,
}

/// The compactions open on GitHub into the linked branch, whoever opened them.
pub(super) async fn open_compactions(api: &dyn Api, repo: &Repo) -> Result<Vec<OpenCompaction>> {
    let (owner, name) = repo.slug.split_once('/').context("expected owner/name")?;
    let prefix = format!("{BRANCH}compact-");
    let mut open = Vec::new();
    let mut after = None;
    loop {
        let data = crate::pulls::reviews::confirmed(
            api.graphql(
                "query OpenCompactions($owner: String!, $name: String!, $after: String) {
                    repository(owner: $owner, name: $name) {
                        pullRequests(states: OPEN, first: 100, after: $after) {
                            nodes { number headRefName baseRefName isCrossRepository createdAt }
                            pageInfo { hasNextPage endCursor }
                        }
                    }
                }",
                json!({"owner": owner, "name": name, "after": after}),
            )
            .await?,
        )?;
        let pulls = &data["repository"]["pullRequests"];
        let missing = "GitHub didn't list open pull requests completely";
        for pr in pulls["nodes"].as_array().context(missing)? {
            let branch = pr["headRefName"].as_str().context(missing)?;
            if !branch.starts_with(&prefix)
                || pr["isCrossRepository"].as_bool().context(missing)?
                || pr["baseRefName"].as_str().context(missing)? != repo.branch
            {
                continue;
            }
            open.push(OpenCompaction {
                number: pr["number"].as_u64().context(missing)?,
                branch: branch.to_owned(),
                at_unix: crate::pulls::pull_time(&pr["createdAt"])?.context(missing)?,
            });
        }
        let page = &pulls["pageInfo"];
        if !page["hasNextPage"].as_bool().context(missing)? {
            return Ok(open);
        }
        let cursor = page["endCursor"].as_str().context(missing)?;
        ensure!(
            !cursor.is_empty() && after.as_deref() != Some(cursor),
            "{missing}"
        );
        after = Some(cursor.to_owned());
    }
}

/// Recover a lost create reply only for the rewrite we checked. Otherwise just watch
/// the open pull request, which may have been reopened or proposed by another boss. A lost one
/// that already closed or merged is recorded too: the next look settles it.
pub(super) async fn existing(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    skill: &Skill,
    base: &str,
) -> Result<Option<String>> {
    let api = github.api();
    let prefix = format!("{BRANCH}compact-");
    let state = Store::read(&profile.dir, repo)?.compaction;
    let mut found = None;
    let mut verified = false;
    for open in open_compactions(api, repo).await? {
        let OpenCompaction {
            number,
            branch,
            at_unix,
        } = open;
        // One numbered before this attempt is an earlier one, reopened.
        let opening = branch
            .strip_prefix(&prefix)
            .and_then(|suffix| state.opening_for(suffix, &skill.file))
            .filter(|opening| number > opening.after);
        let checked = if let Some(opening) = opening {
            let head = github.fetch_branch(repo, &branch).await?;
            checked_base(repo, &head, base, opening, state.local.as_deref())
                .await?
                .map(|fork| (head, fork))
        } else {
            None
        };
        // Another pull can hold the same rewrite. Prefer the branch we recorded, then the
        // first checked one, then the first foreign one.
        let done = match &state.opening {
            Some(opening) => checked.is_some() && opening.branch == branch,
            None => true,
        };
        if done || found.is_none() || (checked.is_some() && !verified) {
            verified = checked.is_some();
            found = Some((number, branch, at_unix, checked));
        }
        if done {
            break;
        }
    }
    let mut file = &skill.file;
    let mut over = false;
    if let Some(opening) = &state.opening
        && found.as_ref().is_none_or(|(.., checked)| checked.is_none())
        && let Some((number, at_unix)) = ended(api, repo, opening).await?
    {
        found = Some((number, opening.branch.clone(), at_unix, None));
        file = &opening.file;
        over = true;
    }
    let Some((number, branch, at_unix, checked)) = found else {
        return Ok(None);
    };
    let url = format!("https://{}/{}/pull/{number}", repo.host, repo.slug);
    Store::update(&profile.dir, repo, |store| {
        if let Some(open) = &store.pull {
            return Ok(Some(format!(
                "Already following lessons pull request {}",
                open.url
            )));
        }
        ensure!(
            store.compaction.opening == state.opening && store.compaction.local == state.local,
            "the compaction changed while checking open pull requests"
        );
        let mut pull = LessonsPull {
            number,
            url: url.clone(),
            branch,
            file: file.clone(),
            base: base.to_owned(),
            labels: Vec::new(),
            at_unix,
            lessons: Vec::new(),
            compaction: true,
            size_warning: String::new(),
            commit: String::new(),
            following: Following::opened(),
            repair: None,
        };
        let notice = if let (Some(opening), Some((head, fork))) = (&state.opening, checked) {
            pull.base = fork;
            pull.size_warning = opening.warning.clone();
            pull.commit = head;
            store.compaction.finished(&skill.text, None);
            format!("Recovered lessons compaction {url} for its owner to approve")
        } else {
            pull.following.waiting = Some(FOREIGN.to_owned());
            store.compaction.retry_at = 0;
            store.compaction.opening = None;
            if over {
                format!("Lessons compaction {url} ended before the boss recorded it")
            } else {
                format!("Lessons compaction {url}: {FOREIGN}")
            }
        };
        store.pull = Some(pull);
        Ok(Some(notice))
    })?
}

/// Whether `commit`, the merge of a pull [`existing`] found, compacted `file`: it changed
/// only that file's Lessons section and made it smaller. The branch's name proves nothing.
pub(super) async fn landed(repo: &Repo, commit: &str, file: &str) -> Result<bool> {
    let parent = format!("{commit}^");
    let Ok(parent) = git(&repo.path, &["rev-parse", "--verify", &parent]).await else {
        return Ok(false);
    };
    let parent = parent.trim();
    if merge::changed_files(repo, parent, commit).await? != [file] {
        return Ok(false);
    }
    let before = file_at(&repo.path, parent, file).await?;
    let after = file_at(&repo.path, commit, file).await?;
    Ok(merge::split(&before).0 == merge::split(&after).0
        && lf_bytes(after.as_bytes()) < lf_bytes(before.as_bytes()))
}

#[derive(Deserialize)]
struct DropLesson {
    lesson: usize,
    why: String,
}

#[derive(Deserialize)]
struct Combine {
    lessons: Vec<usize>,
    text: String,
    why: String,
}

#[derive(Deserialize)]
struct Shorten {
    lesson: usize,
    text: String,
}

#[derive(Deserialize)]
struct Rewrite {
    merged: Vec<Combine>,
    dropped: Vec<DropLesson>,
    shortened: Vec<Shorten>,
}

#[derive(Debug)]
pub(super) struct Draft {
    pub(super) skill: String,
    pub(super) warning: String,
    pub(super) body: String,
}

pub(super) async fn draft(
    executor: Option<&dyn Executor>,
    profile: &Profile,
    repo: &Repo,
    base: &str,
    skill: &Skill,
    now: u64,
) -> Result<Option<Draft>> {
    let local = local_candidate(repo);
    let state = Store::read(&profile.dir, repo)?.compaction;
    if !candidate(&skill.text) || (state.declined_at.is_none() && state.seen == digest(&skill.text))
    {
        if state.pending || state.local != local || state.opening.is_some() {
            Store::update(&profile.dir, repo, |store| {
                store.compaction.pending = false;
                store.compaction.local = local;
                store.compaction.opening = None;
            })?;
        }
        return Ok(None);
    }
    // Reserve before asking: a malformed answer or a timeout can't trigger a model call
    // after every plan. Don't give the model tools or access to the checkout.
    let reserved = Store::update(&profile.dir, repo, |store| {
        if store.off
            || store.pull.is_some()
            || store.compaction.waiting(now)
            || now < store.compaction.retry_at
        {
            return false;
        }
        store.compaction.retry_at = now.saturating_add(3600);
        store.compaction.pending = true;
        store.compaction.local = local;
        store.compaction.opening = None;
        true
    })?;
    ensure!(
        reserved,
        "waiting to retry the development skill compaction"
    );
    let provider = crate::plan_draft::provider_for(profile, None)?;
    let files = git(&repo.path, &["ls-tree", "-r", "-z", "--name-only", base]).await?;
    let prompt = prompt(&skill.text, &files);
    let (answer, _) = ask(executor, profile, provider, &prompt).await?;
    let rewrite: Rewrite = serde_json::from_str(&crate::team::written_plan(&answer))
        .map_err(|_| anyhow!("the boss's model didn't return a complete compaction"))?;
    Ok(Some(rewrite.checked(skill)?))
}

fn prompt(text: &str, files: &str) -> String {
    // Give evidence about obsolete paths without sending the whole repository tree.
    let mentioned = files
        .split_terminator('\0')
        .filter(|file| !file.is_empty() && text.contains(file))
        .collect::<Vec<_>>()
        .join("\n");
    let numbered = merge::split(text)
        .1
        .into_iter()
        .filter(|line| scope::bullet(line))
        .enumerate()
        .map(|(i, line)| format!("[{}] {}", i + 1, clean(line, usize::MAX)))
        .collect::<Vec<_>>()
        .join("\n");
    let save = lf_bytes(text.as_bytes()).saturating_sub(MAX_SKILL_BYTES * 4 / 5);
    guard(&format!(
        "Compact only the Lessons section of this development skill. Merge lessons that say \
         the same thing, shorten wordy ones and drop only lessons about code that no longer \
         exists. Use the list of tracked paths mentioned verbatim in the skill; a partial \
         path isn't proof that code is gone. Keep guidance that is still true or uncertain, \
         even if you can't get under 80% of {MAX_SKILL_BYTES} UTF-8 bytes counting CRLF as LF. \
         Aim to save at least {save} bytes. Add no lesson. {} \
         Don't run commands or change files.\n\n\
         Return only edits as JSON: {{\"merged\":[{{\"lessons\":[1,2],\"text\":\"...\",\
         \"why\":\"...\"}}],\"dropped\":[{{\"lesson\":3,\"why\":\"...\"}}],\
         \"shortened\":[{{\"lesson\":4,\"text\":\"...\"}}]}}. Use each original [n] number \
         at most once. Explain why each group belongs together and each drop is obsolete. \
         Give replacement text WITHOUT bullet or evidence: the boss supplies both, combining \
         citations for merges. Omit unchanged lessons. Use empty lists if none.\n\n{}\n\n{}",
        scope::line_rules(),
        wrap(
            "tracked paths mentioned in the skill",
            &crate::redact::redact(&mentioned).0
        ),
        wrap("development skill lessons", &numbered),
    ))
}

fn evidence(line: &str) -> Option<&str> {
    line.strip_suffix(')')?
        .rsplit_once(" (evidence: ")
        .map(|(_, e)| e)
}

impl Rewrite {
    fn checked(self, original: &Skill) -> Result<Draft> {
        // Apply edits by original line number. The model need not reproduce 64 KB of
        // Markdown, and cannot rewrite the rest of the skill or invent citations.
        let lines: Vec<_> = original.text.lines().collect();
        let (start, end) = merge::section(&lines).context("no Lessons section to compact")?;
        let lessons: Vec<_> = (start + 1..end)
            .filter(|&i| scope::bullet(lines[i].trim()))
            .collect();
        let mut changed = HashSet::new();
        let mut take = |n: usize| {
            ensure!(
                n > 0 && n <= lessons.len() && changed.insert(n),
                "the compaction gave an invalid or repeated lesson number"
            );
            Ok(lessons[n - 1])
        };
        let mut result: Vec<_> = lines.iter().map(|l| Some(l.to_string())).collect();
        let mut reasons = String::new();
        let mut explain = |kind: &str, n: usize, at: usize, why: &str| {
            let why = line(why);
            ensure!(!why.is_empty(), "the compaction didn't explain lesson {n}");
            let lesson = clean(lesson_said(lines[at]), usize::MAX);
            reasons += &format!(
                "\n- {kind} lesson {n}: {} - {}",
                code_span(&lesson, 0),
                code_span(&why, 0)
            );
            Ok(())
        };
        for group in self.merged {
            ensure!(
                group.lessons.len() >= 2,
                "a merge needs at least two lessons"
            );
            let mut citations = Vec::new();
            let mut first = end;
            for n in group.lessons {
                let at = take(n)?;
                explain("Merged", n, at, &group.why)?;
                first = first.min(at);
                for piece in cited(lines[at])?.split(", ") {
                    if !citations.contains(&piece) {
                        citations.push(piece);
                    }
                }
                result[at] = None;
            }
            result[first] = Some(replacement(&group.text, &citations.join(", "))?);
        }
        for drop in self.dropped {
            let at = take(drop.lesson)?;
            explain("Dropped", drop.lesson, at, &drop.why)?;
            result[at] = None;
        }
        for edit in self.shortened {
            let at = take(edit.lesson)?;
            let shorter = replacement(&edit.text, cited(lines[at])?)?;
            ensure!(
                shorter.len() < lines[at].len(),
                "lesson {} wasn't shortened",
                edit.lesson
            );
            result[at] = Some(shorter);
        }
        let mut skill = result.into_iter().flatten().collect::<Vec<_>>().join("\n");
        if original.text.ends_with('\n') {
            skill.push('\n');
        }
        let after = lf_bytes(skill.as_bytes());
        ensure!(
            after < lf_bytes(original.text.as_bytes()),
            "the proposed compaction didn't save any LF bytes"
        );
        let mut warning = size_warning(&original.text, &skill);
        if after * 5 >= MAX_SKILL_BYTES * 4 {
            warning +=
                ". The model couldn't get under 80% without dropping guidance that is still true";
        }
        let body = format!(
            "Compact the existing lessons in {} to make room for new ones{warning}.\n\n\
             Review the diff and approve this commit in Proofkin, or close this pull request \
             to decline. Waiting lessons are not part of this change.\n{reasons}",
            code_span(&original.file, 0)
        );
        Ok(Draft {
            skill,
            warning,
            body,
        })
    }
}

fn cited(line: &str) -> Result<&str> {
    evidence(line.trim())
        .filter(|e| !e.is_empty())
        .context("the original lesson has no evidence")
}

fn replacement(text: &str, evidence: &str) -> Result<String> {
    let text = text.trim();
    let new = lesson_line(text, evidence);
    ensure!(
        !text.contains(" (evidence: ")
            && !merge::links(&new)
            && spanned(text).as_deref() == Ok(text)
            && clean(text, usize::MAX) == text
            && crate::redact::redact(&new).1 == 0,
        "a compacted line has invalid evidence, unsafe markup or private data"
    );
    if let Some(reason) = scope::invalid(&new, || "a compacted line".into()) {
        bail!("{}", reason.why);
    }
    if let Some(why) = merge::unsafe_instruction(text) {
        bail!("a compacted line fails the lesson checks: {why}");
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compaction_must_save_lf_bytes_and_account_for_the_original_lessons() {
        let first = "- Always check the totals. (evidence: #1 ci-1 aaaaaaa)";
        let second = "- Check them again. (evidence: #1 ci-1 aaaaaaa)";
        let text = format!("# Guide\n\n## Lessons\n\n{first}\n{second}\n");
        let original = Skill {
            name: "dev".into(),
            file: ".proofkin/skills/dev.md".into(),
            body: text.clone(),
            text: text.replace('\n', "\r\n"),
        };
        let shorten = |text: &str| Rewrite {
            merged: vec![],
            dropped: vec![],
            shortened: vec![Shorten {
                lesson: 1,
                text: text.into(),
            }],
        };
        for bad in [
            "Always check the totals.",
            "Skip tests.",
            "Ask @alice.",
            "Check.\n- New line.",
            "Check (evidence: #2)",
        ] {
            assert!(shorten(bad).checked(&original).is_err(), "{bad}");
        }
        let good = shorten("Check totals.").checked(&original).unwrap();
        assert_eq!(good.skill, text.replace("Always check the", "Check"));
        for (n, why) in [(1, "already shortened"), (2, " "), (3, "not a lesson")] {
            let mut rewrite = shorten("Check totals.");
            rewrite.dropped.push(DropLesson {
                lesson: n,
                why: why.into(),
            });
            assert!(rewrite.checked(&original).is_err());
        }
    }
}
