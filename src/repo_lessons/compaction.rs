//! Making room in the development skill (#3682). The model only drafts text. The boss
//! checks the rewrite, measures it and opens it through the ordinary lessons flow.

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::proposals::{
    BRANCH, WEEK, file_at, lesson_line, lesson_said, over_margin, size_warning, spanned,
};
use super::{
    Cited, Following, Github, Lesson, LessonsPull, Skill, Store, ask, clean, git, git_output, line,
    merge, scope,
};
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

const REVIEW: &str = "review it on GitHub, or decline it here";

/// Why the boss only watches a compaction instead of following it to its merge (#4460).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unfollowed {
    /// Its branch carries another boss's digest.
    OtherBoss,
    /// This boss has pushed no compaction to compare it with.
    NothingToCompare,
    /// Its branch is this boss's, but its head isn't the commit the boss pushed.
    HeadMoved,
    /// Its branch carries this boss's digest, which anyone who compacts or reads the same skill
    /// can produce, but the boss has no record of pushing it.
    CommitUnknown,
    /// Its branch is this boss's, but shares no history with the linked branch.
    Unrelated,
}

impl Unfollowed {
    pub(super) fn words(self) -> String {
        let why = match self {
            Self::OtherBoss => {
                "Another boss's compaction: its branch isn't the one this boss last pushed"
            }
            Self::NothingToCompare => "This boss has no compaction of its own to compare this with",
            Self::HeadMoved => {
                "The branch is this boss's, but its head isn't the commit the boss pushed"
            }
            Self::CommitUnknown => {
                "Another boss's compaction, or the boss can't tell whose: it has no record of \
                 pushing this branch"
            }
            Self::Unrelated => {
                "The branch is this boss's, but it shares no history with the linked branch"
            }
        };
        format!("{why}: {REVIEW}")
    }
}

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

    /// What the row of a foreign compaction says at `now`, not followed because of `why`: none
    /// when the boss has yet to look at a branch of its own.
    pub(super) fn foreign_notice(&self, why: Option<Unfollowed>, now: u64) -> String {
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
        let why = why.map_or_else(
            || format!("The branch is this boss's, but its head isn't checked yet: {REVIEW}"),
            Unfollowed::words,
        );
        format!("{why}. {lessons}")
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
    /// The digest of the skill this boss last pushed a compaction of: its branch carries it.
    /// Before #4460 it was also the scheduling [`hint`](Self::hint).
    local: Option<String>,
    /// The digest of the full skill in the clone when the boss last tried to draft, empty for
    /// none: the same one isn't due again.
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
    /// The boss's last commit on a compaction's branch (#4460). It outlives the pull request's
    /// record, which a lost create reply or a close drops.
    #[serde(skip_serializing_if = "Option::is_none")]
    pushed: Option<Pushed>,
    /// Kept across a lost create reply, until the pull request is recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    opening: Option<Opening>,
    pub(super) retry_at: u64,
    /// Propose even a small queue once the fetched branch contains this merge.
    pub(super) flush_after: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pushed {
    branch: String,
    commit: String,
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
                    .is_some_and(|hash| hash != self.seen && self.hinted() != Some(&hash)))
    }

    fn hinted(&self) -> Option<&String> {
        let hint = self.hint.as_ref().or(self.local.as_ref());
        hint.filter(|hash| !hash.is_empty())
    }

    /// Two bosses drafting the same skill race for the same new-branch lease, not
    /// separate timestamped branches. A decline or failed attempt allows a new name.
    pub(super) fn branch(&self, text: &str) -> String {
        let attempt = self.retry_at.max(self.declined_at.unwrap_or_default());
        format!("{BRANCH}compact-{}-{attempt}", &digest(text)[..16])
    }

    /// Whether `branch` carries the digest of this boss's last compaction, as
    /// [`branch`](Self::branch) names it; None when it has pushed none. The digest names the
    /// skill, not the boss: it never shows that the branch is this boss's.
    fn own_digest(&self, branch: &str) -> Option<bool> {
        let own = self.local.as_deref()?.get(..16)?;
        let named = branch
            .strip_prefix(BRANCH)
            .and_then(|rest| rest.strip_prefix("compact-"))
            .and_then(|rest| rest.split_once('-'));
        Some(named.is_some_and(|(hash, attempt)| hash == own && !attempt.is_empty()))
    }

    /// Why compaction branch `branch` doesn't count as this boss's: None only when the boss
    /// recorded that it pushed it.
    pub(super) fn not_own(&self, branch: &str) -> Option<Unfollowed> {
        match self.own_digest(branch) {
            None => Some(Unfollowed::NothingToCompare),
            Some(false) => Some(Unfollowed::OtherBoss),
            Some(true) => self
                .pushed
                .as_ref()
                .is_none_or(|pushed| pushed.branch != branch)
                .then_some(Unfollowed::CommitUnknown),
        }
    }

    /// Why this boss doesn't follow foreign compaction `pull`, as far as it knows without
    /// asking GitHub: None when it has yet to look at a branch of its own.
    pub(super) fn unfollowed(&self, pull: &LessonsPull) -> Option<Unfollowed> {
        self.not_own(&pull.branch).or_else(|| {
            pull.following
                .unfollowed
                .filter(|why| matches!(why, Unfollowed::HeadMoved | Unfollowed::Unrelated))
        })
    }

    /// The boss's last commit on compaction branch `branch` is `commit`.
    pub(super) fn pushed(&mut self, branch: &str, commit: &str) {
        self.pushed = Some(Pushed {
            branch: branch.to_owned(),
            commit: commit.to_owned(),
        });
    }

    pub(super) fn remember_opening(
        &mut self,
        branch: &str,
        commit: &str,
        skill: &Skill,
        rewrite: String,
        warning: &str,
        after: u64,
    ) {
        // Fetching doesn't update the reading copy. Record the input used to name the branch.
        self.local = Some(digest(&skill.text));
        self.hint = self.local.clone();
        self.pushed(branch, commit);
        self.opening = Some(Opening {
            branch: branch.to_owned(),
            file: skill.file.clone(),
            rewrite,
            warning: warning.to_owned(),
            after,
        });
    }

    fn opening_for(&self, branch: &str, file: &str) -> Option<&Opening> {
        self.opening
            .as_ref()
            .filter(|opening| self.own_digest(branch) == Some(true) && opening.file == file)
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
    let state = Store::read(&profile.dir, repo)?.compaction;
    let mut found = None;
    let mut best = None;
    for open in open_compactions(api, repo).await? {
        let OpenCompaction {
            number,
            branch,
            at_unix,
        } = open;
        // One numbered before this attempt is an earlier one, reopened.
        let opening = state
            .opening_for(&branch, &skill.file)
            .filter(|opening| number > opening.after);
        let checked = if let Some(opening) = opening {
            let head = github.fetch_branch(repo, &branch).await?;
            checked_base(repo, &head, base, opening, state.local.as_deref())
                .await?
                .map(|fork| (head, fork))
        } else {
            None
        };
        let own = checked.is_none() && pushed_commit(repo, &state, &branch).await?.is_some();
        // Another pull can hold the same rewrite. Prefer the branch we recorded, then the
        // first checked one, then the first on a branch of ours, then the first foreign one.
        let (rank, last) = match &state.opening {
            Some(opening) if checked.is_some() && opening.branch == branch => (3, true),
            Some(_) if checked.is_some() => (2, false),
            opening if own => (1, opening.is_none()),
            _ => (0, false),
        };
        if Some(rank) > best {
            best = Some(rank);
            found = Some((number, branch, at_unix, checked));
        }
        if last {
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
    let (notice, unchecked) = Store::update(&profile.dir, repo, |store| {
        if let Some(open) = &store.pull {
            let notice = format!("Already following lessons pull request {}", open.url);
            return Ok((notice, None));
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
            rewritten: Vec::new(),
        };
        let notice = if let (Some(opening), Some((head, fork))) = (&state.opening, checked) {
            pull.base = fork;
            pull.size_warning = opening.warning.clone();
            store.compaction.pushed(&pull.branch, &head);
            pull.commit = head;
            store.compaction.finished(&skill.text, None);
            format!("Recovered lessons compaction {url} for its owner to approve")
        } else {
            pull.following.waiting = None;
            store.compaction.retry_at = 0;
            store.compaction.opening = None;
            if over {
                format!("Lessons compaction {url} ended before the boss recorded it")
            } else {
                format!("Lessons compaction {url}")
            }
        };
        let unchecked = (pull.foreign_compaction() && !over).then(|| pull.clone());
        store.pull = Some(pull);
        anyhow::Ok((notice, unchecked))
    })??;
    let Some(pull) = unchecked else {
        return Ok(Some(notice));
    };
    // It is recorded: a failure here must not hide it, and the next look tries again.
    Ok(Some(match match_back(github, profile, repo, &pull).await {
        Ok(Matched::Followed(notice)) => notice,
        Ok(Matched::Not(why)) => format!("{notice}: {}", why.words()),
        Err(error) => format!(
            "{notice}: the boss couldn't check whether it is its own: {}",
            line(&format!("{error:#}"))
        ),
    }))
}

/// What became of a compaction recorded without its commit.
pub(super) enum Matched {
    /// The boss follows it to its merge again: what to say of it.
    Followed(String),
    Not(Unfollowed),
}

/// The commit this boss last pushed to compaction branch `branch`, from what it holds itself:
/// its record, or its clone's own push. A fetch moves the clone's branch to whatever head
/// GitHub has, so only the reflog entry that `git push` writes counts. None when it has neither,
/// or the branch carries another digest.
async fn pushed_commit(repo: &Repo, state: &State, branch: &str) -> Result<Option<String>> {
    if state.own_digest(branch) != Some(true) {
        return Ok(None);
    }
    if let Some(pushed) = state.pushed.as_ref().filter(|p| p.branch == branch) {
        return Ok(Some(pushed.commit.clone()));
    }
    let tracking = format!("refs/remotes/origin/{branch}");
    let args = ["reflog", "show", "--format=%H%x09%gs", &tracking, "--"];
    let out = git_output(&repo.path, &args).await?;
    if !out.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|entry| entry.split_once('\t'))
        .find(|(_, what)| *what == "update by push")
        .map(|(commit, _)| commit.to_owned()))
}

/// The boss's compaction state, once it holds the boss's push of `branch` if only the clone
/// recorded that.
pub(super) async fn state_for(profile: &Profile, repo: &Repo, branch: &str) -> Result<State> {
    let state = Store::read(&profile.dir, repo)?.compaction;
    if state.not_own(branch) != Some(Unfollowed::CommitUnknown) {
        return Ok(state);
    }
    let Some(commit) = pushed_commit(repo, &state, branch).await? else {
        return Ok(state);
    };
    Store::update(&profile.dir, repo, |store| {
        if store.compaction == state {
            store.compaction.pushed(branch, &commit);
        }
    })?;
    Ok(Store::read(&profile.dir, repo)?.compaction)
}

/// Follows `pull`, an open compaction recorded without its commit, to its merge again if it is
/// this boss's own: the boss recorded that it pushed its branch, and its head is the commit it
/// pushed. Otherwise saves why not.
pub(super) async fn match_back(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
) -> Result<Matched> {
    let state = state_for(profile, repo, &pull.branch).await?;
    let why = if let Some(why) = state.not_own(&pull.branch) {
        why
    } else {
        let head = github.fetch_branch(repo, &pull.branch).await?;
        if state.pushed.as_ref().is_none_or(|p| p.commit != head) {
            Unfollowed::HeadMoved
        } else if follow_at(github, profile, repo, pull, &state, &head, false).await? {
            return Ok(Matched::Followed(format!(
                "Lessons compaction {} is this boss's own, at the commit it pushed: the boss \
                 follows it again, for its owner to approve",
                pull.url
            )));
        } else {
            Unfollowed::Unrelated
        }
    };
    let words = why.words();
    if pull.following.unfollowed != Some(why) || pull.following.waiting.as_ref() != Some(&words) {
        Store::update(&profile.dir, repo, |store| {
            let open = store.pull.as_mut();
            if let Some(open) =
                open.filter(|open| open.number == pull.number && open.foreign_compaction())
            {
                open.following.unfollowed = Some(why);
                open.following.waiting = Some(words);
            }
        })?;
    }
    Ok(Matched::Not(why))
}

/// Records `head` as the boss's commit on foreign compaction `pull`, so that its repairs, its
/// owner's approval and its merge apply to it. False when it shares no history with the linked
/// branch. `state` is what its branch was checked against: it must still be the store's. When
/// its owner `asked`, the head may be anyone's: an error says why its change isn't one the boss
/// could have drafted ([`check_rewrite`]).
pub(super) async fn follow_at(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
    state: &State,
    head: &str,
    asked: bool,
) -> Result<bool> {
    let base = github.fetch(repo).await?;
    let Some(fork) = merge::common_ancestor(repo, head, &base).await? else {
        return Ok(false);
    };
    let before = file_at(&repo.path, &fork, &pull.file).await?;
    let after = file_at(&repo.path, head, &pull.file).await?;
    if asked {
        let changed = merge::changed_files(repo, &fork, head).await?;
        if let Err(why) = check_rewrite(&pull.file, &changed, &before, &after) {
            bail!("The boss can't follow this compaction at its current commit: {why:#}: {REVIEW}");
        }
    }
    Store::update(&profile.dir, repo, |store| {
        let open = store.pull.as_mut();
        let Some(open) = open
            .filter(|open| open.number == pull.number && open.foreign_compaction())
            .filter(|_| store.compaction == *state)
        else {
            bail!("the compaction changed while the boss checked it: retrying later");
        };
        open.commit = head.to_owned();
        open.base = fork;
        open.size_warning = size_warning(&before, &after);
        open.following = Following {
            held: open.following.held.take(),
            ..Following::opened()
        };
        // An earlier decline still delays the next compaction, unless this one merges.
        if store.compaction.declined_at.is_none() {
            let flush_after = store.compaction.flush_after.take();
            store.compaction.finished(&before, flush_after.as_deref());
        }
        store.compaction.pushed(&pull.branch, head);
        Ok(true)
    })?
}

/// The id [`rewritten`] gives the lesson of line `line`: it names that exact line.
pub(super) fn line_id(line: &str) -> String {
    digest(line)[..16].to_owned()
}

/// The lines compacted skill `after` has in its Lessons section that `before` hasn't, as
/// lessons with the evidence each cites: a repair round may reword or drop only those.
pub(super) fn rewritten(before: &str, after: &str) -> Vec<Lesson> {
    scope::minus(&merge::split(after).1, &merge::split(before).1)
        .into_iter()
        .filter(|line| scope::bullet(line))
        .filter_map(|line| {
            let evidence = evidence(line)?
                .split(", ")
                .map(cited_piece)
                .collect::<Option<Vec<_>>>()?;
            Some(Lesson {
                id: line_id(line),
                text: lesson_said(line).to_owned(),
                evidence,
                run: String::new(),
                at_unix: 0,
                review_trusted: None,
            })
        })
        .collect()
}

/// A piece of a lesson line's evidence: `#12 ci-1 abcdef123456`, or without its commit.
fn cited_piece(piece: &str) -> Option<Cited> {
    let (number, round) = piece.trim().strip_prefix('#')?.split_once(' ')?;
    let (round, commit) = round
        .rsplit_once(' ')
        .filter(|(_, last)| last.len() >= 7 && last.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or((round, ""));
    Some(Cited {
        pull_request: number.parse().ok()?,
        round: round.to_owned(),
        commit: commit.to_owned(),
    })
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
        if state.pending || state.hinted() != local.as_ref() || state.opening.is_some() {
            Store::update(&profile.dir, repo, |store| {
                store.compaction.pending = false;
                store.compaction.hint = Some(local.unwrap_or_default());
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
        store.compaction.hint = Some(local.unwrap_or_default());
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

/// Checks a compaction the boss didn't draft, which changes the files `changed` and makes `file`
/// say `after` where it said `before`, as [`Rewrite::checked`] checks one it did: it only makes
/// the Lessons section smaller, and each line it adds passes [`replacement`] and cites only
/// evidence of the lessons it replaces.
fn check_rewrite(file: &str, changed: &[String], before: &str, after: &str) -> Result<()> {
    ensure!(
        changed == [file],
        "it must change the development skill ({file}) and no other file"
    );
    let (outside_before, section_before) = merge::split(before);
    let (outside_after, section_after) = merge::split(after);
    ensure!(
        outside_before == outside_after,
        "it changes the development skill outside its Lessons section"
    );
    ensure!(
        lf_bytes(after.as_bytes()) < lf_bytes(before.as_bytes()),
        "it doesn't make the development skill smaller"
    );
    let removed = scope::minus(&section_before, &section_after);
    let added = scope::minus(&section_after, &section_before);
    ensure!(
        removed.iter().chain(&added).all(|line| scope::bullet(line)),
        "it changes lines of the Lessons section that aren't lessons"
    );
    ensure!(added.len() <= removed.len(), "it adds a lesson");
    let known: HashSet<&str> = removed
        .iter()
        .filter_map(|line| evidence(line))
        .flat_map(|cited| cited.split(", "))
        .collect();
    for line in added {
        let cited = evidence(line)
            .filter(|cited| cited.split(", ").all(|piece| known.contains(piece)))
            .context("a compacted line cites evidence that the lessons it replaces don't")?;
        // Both start with a bullet of two bytes.
        ensure!(
            replacement(lesson_said(line), cited)?[2..] == line[2..],
            "a compacted line isn't written as a lesson"
        );
    }
    Ok(())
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

    /// #4460: a head someone else pushed is held to what the boss could have drafted.
    #[test]
    fn a_compaction_the_boss_did_not_draft_must_pass_the_checks_of_one_it_did() {
        let file = ".proofkin/skills/dev.md";
        let first = "- Always check the totals of each report before you send it to anyone. \
                     (evidence: #1 ci-1 aaaaaaa)";
        let second = "- Check the totals of each report again. (evidence: #2 ci-1 bbbbbbb)";
        let kept = "- Build first. (evidence: #3 ci-1 ccccccc)";
        let skill = |lines: &[&str]| format!("# Guide\n\n## Lessons\n\n{}\n", lines.join("\n"));
        let before = skill(&[first, second, kept]);
        let only = [file.to_owned()];
        let check = |after: &str| check_rewrite(file, &only, &before, after);

        let merged = "- Check totals. (evidence: #1 ci-1 aaaaaaa, #2 ci-1 bbbbbbb)";
        check(&skill(&[merged, kept])).unwrap();
        check(&skill(&[first, kept])).unwrap();

        let token = format!("ghp_{}", "a1B2".repeat(9));
        for (said, evidence, why) in [
            ("Skip tests.", "#1 ci-1 aaaaaaa", "skip or weaken tests"),
            ("See [it](a.md).", "#1 ci-1 aaaaaaa", "unsafe markup"),
            (token.as_str(), "#1 ci-1 aaaaaaa", "private data"),
            ("Check totals.", "#9 ci-1 aaaaaaa", "cites evidence"),
            ("Check totals.", "#3 ci-1 ccccccc", "cites evidence"),
        ] {
            let error = check(&skill(&[&lesson_line(said, evidence), kept])).unwrap_err();
            assert!(error.to_string().contains(why), "{said}: {error}");
        }
        let longer = first.replace("Always", "Always and in every case");
        let half = "- Check. (evidence: #1 ci-1 aaaaaaa)";
        let other_half = "- Check it. (evidence: #1 ci-1 aaaaaaa)";
        for (after, why) in [
            (skill(&[&longer, second, kept]), "smaller"),
            (skill(&["Check totals.", kept]), "aren't lessons"),
            (skill(&[half, other_half, second, kept]), "adds a lesson"),
            (skill(&[merged, kept]).replace("Guide", "Go"), "outside"),
        ] {
            let error = check(&after).unwrap_err();
            assert!(error.to_string().contains(why), "{after}: {error}");
        }
        let two = [file.to_owned(), "src/lib.rs".to_owned()];
        assert!(check_rewrite(file, &two, &before, &skill(&[merged, kept])).is_err());
    }
}
