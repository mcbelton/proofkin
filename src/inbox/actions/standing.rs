//! Narrow standing approvals (#2623, docs/ux-guidelines.md 8.4): `inbox/standing.json` in the
//! owner's profile, owner-only. Where a change waits for the owner's sign-off, its card may
//! offer "Approve and always allow <action> in <repo> for 30 days". Signed off so, the owner
//! grants a standing approval: of one handler's one action in one repository, which ends 30
//! days after it was granted ([`LASTS_SECS`]). Until then, a change of that handler's action in
//! that repository that would wait for the owner's sign-off at `ask` is made at once instead,
//! as one signed off by that standing approval (see [`super::policies`]).
//!
//! The server alone decides (see [`never`]), and decides again each time:
//!
//! - **It never stands for a merge to the default branch:** an approval lets its pull request
//!   merge, and a plan may ship one.
//! - **It never stands for a new audience:** a reply speaks to the people of a chat or a mail;
//!   a change that acts in another repository than its own, goes to people by name, files or
//!   comments on an Azure Boards work item (its project's) or mentions someone reaches people
//!   its repository's readers aren't.
//! - **It never stands for wider access:** it holds one repository, never none or a pattern,
//!   and stands in only for a sign-off at `ask` of a live handler, never for a practice draft
//!   or a handler that practices, an action that is
//!   off, an `auto` that asks instead, a handler that reads untrusted text and reaches private
//!   data (by the Rule of Two, it would then act alone with all three legs) or a proposal its
//!   built-in says waits for the owner.
//!
//! A card offers one only where none of these holds (see [`offer`]); granting one checks them
//! again (see [`grant`]), and so does each use, with the action, the repository and the expiry
//! (see [`find`]), and once more, with the handler as it is then and the clock, under the
//! file's lock while the change is kept as made by it (see [`use_with`]). Nothing is cached, so
//! a standing approval revoked (see [`revoke`]) is refused on its very next use. Settings lists
//! them (see [`list`]), each with **Revoke**.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::act::Change;
use super::handlers::{ActionKind, Handler, Handlers, Mode, Policy};
use super::policies::{ASKS, CHANGED, Refusal, numbered};
use super::rule_of_two::RuleOfTwo;
use super::runs::{Proposal, Runs, Status};
use crate::profile::Profile;

/// The standing approvals' file in the Inbox's folder.
pub const FILE: &str = "standing.json";
/// How many days a standing approval lasts.
pub const DAYS: u64 = 30;
/// How long a standing approval lasts, in seconds.
pub const LASTS_SECS: u64 = DAYS * 24 * 60 * 60;

/// Why a change can never have a standing approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Never {
    /// It could merge into the default branch.
    Merge,
    /// It reaches a new audience.
    NewAudience,
    /// It would widen what Proofkin may do without the owner.
    WiderAccess,
}

impl Never {
    /// Its name, as the API says it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::NewAudience => "new-audience",
            Self::WiderAccess => "wider-access",
        }
    }
}

/// A standing approval: of the handler `handler`'s action `action` in the repository `repo`,
/// from `granted` until `expires`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingApproval {
    /// Its ID: 8 hexadecimal digits.
    pub id: String,
    /// The handler, by the kind it handles.
    pub handler: String,
    pub action: ActionKind,
    /// The repository (`host/slug`).
    pub repo: String,
    /// When the owner granted it, in seconds since the Unix epoch.
    pub granted: u64,
    /// When it ends, in seconds since the Unix epoch: [`LASTS_SECS`] after it was granted.
    pub expires: u64,
    /// The run and the proposal (from 1) whose sign-off granted it.
    pub run: String,
    pub proposal: usize,
    /// How many times it signed a change off.
    #[serde(default)]
    pub used: u32,
    /// When it last made one, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
}

impl StandingApproval {
    /// Whether it still stands at `now`.
    pub fn live(&self, now: u64) -> bool {
        now < self.expires
    }

    /// Whether it is of `handler`'s `action` in `repo`.
    fn of(&self, handler: &str, action: ActionKind, repo: &str) -> bool {
        self.handler.eq_ignore_ascii_case(handler)
            && self.action == action
            && self.repo.eq_ignore_ascii_case(repo)
    }

    /// What it allows, in words: "review in github.com/contoso-labs/widgets".
    pub fn describe(&self) -> String {
        format!("{} in {}", self.action, self.repo)
    }

    /// As the API answers it: with `granted_ms`, `expires_ms` and `last_used_ms` for the page.
    pub fn to_json(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        value["granted_ms"] = json!(self.granted.saturating_mul(1000));
        value["expires_ms"] = json!(self.expires.saturating_mul(1000));
        if let Some(used) = self.last_used {
            value["last_used_ms"] = json!(used.saturating_mul(1000));
        }
        value
    }
}

/// The standing approvals, as their file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingApprovals {
    #[serde(default)]
    pub approvals: Vec<StandingApproval>,
}

impl StandingApprovals {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s standing approvals, as the file has them now: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        crate::inbox::read(&Self::path(profile))
    }

    /// Changes `profile`'s standing approvals with `change` under their lock, and writes them,
    /// owner-only, when it succeeds and changed them. Those that ended by `now` are dropped.
    fn update<T>(
        profile: &Profile,
        now: u64,
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let path = Self::path(profile);
        let _lock = crate::inbox::lock(&path)?;
        let mut kept: Self = crate::inbox::read(&path)?;
        let before = kept.clone();
        kept.approvals.retain(|approval| approval.live(now));
        let result = change(&mut kept)?;
        if kept != before {
            crate::inbox::write(&path, &kept)?;
        }
        Ok(result)
    }

    /// A new ID: 8 hexadecimal digits that none has.
    fn new_id(&self) -> String {
        loop {
            let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_owned();
            if !self.approvals.iter().any(|approval| approval.id == id) {
                return id;
            }
        }
    }
}

/// Why `change`, of `proposal` by `handler`, can never have a standing approval, if it can't
/// (see the module's documentation): a merge to the default branch, a new audience or wider
/// access, each saying why. None when `handler` may have one of `change`'s action in its
/// repository.
pub fn never(
    handler: Option<&Handler>,
    proposal: &Proposal,
    change: &Change,
) -> Option<(Never, String)> {
    let merge = |why: &str| Some((Never::Merge, why.to_owned()));
    match change.action {
        ActionKind::Approve => {
            return merge(
                "an approval lets its pull request merge, maybe into the default branch: each \
                 one waits for you",
            );
        }
        ActionKind::Plan => {
            return merge(
                "a plan may ship a pull request and merge it into the default branch: each one \
                 waits for you",
            );
        }
        ActionKind::Reply | ActionKind::ReplyMail => {
            let why = "a reply speaks to the people of a chat or a mail, a new audience each \
                       time: each one waits for you";
            return Some((Never::NewAudience, why.to_owned()));
        }
        ActionKind::Comment | ActionKind::Review | ActionKind::File => {}
    }
    let wider = |why: String| Some((Never::WiderAccess, why));
    let Some(repo) = change.repo.as_deref().map(str::trim) else {
        return wider("it acts in no repository, and a standing approval holds one".to_owned());
    };
    if !one_repository(repo) {
        return wider(format!(
            "a standing approval holds one repository, not {repo:?}"
        ));
    }
    if let Some(why) = new_audience(repo, change) {
        return Some((Never::NewAudience, why));
    }
    let Some(handler) = handler.filter(|handler| handler.on) else {
        return wider("its handler is off, or was removed".to_owned());
    };
    if handler.mode == Mode::Practice {
        return wider(
            "its handler practices, so nothing of it is sent: a standing approval only stands \
             in for your sign-off of a live handler's change"
                .to_owned(),
        );
    }
    let policy = handler.policy(change.action, Some(repo));
    if policy != Policy::Ask {
        return wider(format!(
            "its {} is at {} in {repo}: a standing approval only stands in for your sign-off \
             at ask, never for more",
            change.action,
            policy.name()
        ));
    }
    let legs = RuleOfTwo::of(handler);
    if legs.untrusted && legs.private {
        return wider(
            "by the Rule of Two: this handler reads untrusted text and reaches private data, so \
             a standing approval would let it change things outside Proofkin on its own too"
                .to_owned(),
        );
    }
    if let Some(why) = proposal.at.get(ASKS).and_then(Value::as_str) {
        return wider(format!("its built-in says it waits for you: {why}"));
    }
    None
}

/// Whether `repo` names one repository, `host/owner/name` or deeper: not empty, and no pattern.
/// One on Azure Repos (`dev.azure.com/<org>/<project>/<repo>`) goes by the names Azure DevOps
/// allows, which may have spaces and letters outside ASCII (see
/// [`AzureRepo::of_linked`](crate::repo_account::AzureRepo::of_linked)).
fn one_repository(repo: &str) -> bool {
    use crate::repo_account::{AzureRepo, RepoHost};
    if let Some((host, slug)) = repo.split_once('/')
        && RepoHost::of_host(host) == RepoHost::AzureRepos
    {
        return AzureRepo::of_linked(host, slug).is_ok();
    }
    let parts: Vec<&str> = repo.split('/').collect();
    parts.len() >= 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                && *part != "."
                && *part != ".."
        })
}

/// Why `change`, in `repo`, reaches people its repository's readers aren't, if it does: it
/// acts in another repository, goes to people by name, is on an Azure Boards work item (its
/// project's), or mentions someone, who would be notified.
fn new_audience(repo: &str, change: &Change) -> Option<String> {
    if let Some(other) = change.at_str("repo")
        && !other.trim().eq_ignore_ascii_case(repo)
    {
        return Some(format!(
            "it acts in {other}, not {repo}: that repository's readers are a new audience"
        ));
    }
    for key in ["to", "chat", "channel", "mail"] {
        if change.at.get(key).is_some_and(|value| !value.is_null()) {
            return Some(format!(
                "it goes to people by name ({key}): a new audience each time"
            ));
        }
    }
    if change.at_str("file") == Some("work-item")
        || change
            .at
            .get("work_item")
            .is_some_and(|value| !value.is_null())
    {
        return Some(format!(
            "an Azure Boards work item is its project's, whose readers may be more than \
             {repo}'s: a new audience"
        ));
    }
    let mut texts = vec![change.text.as_str()];
    texts.extend(change.title.as_deref());
    for key in ["threads", "answer", "resolve"] {
        let listed = change.at.get(key).and_then(Value::as_array);
        texts.extend(
            listed
                .into_iter()
                .flatten()
                .filter_map(|thread| thread.get("text").and_then(Value::as_str)),
        );
    }
    let named = texts.into_iter().find_map(mention)?;
    Some(format!(
        "it mentions @{named}, who would be notified: a new audience"
    ))
}

/// The first name `text` mentions as `@name` (GitHub's and Azure DevOps' mentions), if any: an
/// `@` not inside a word, such as an email address, followed by a name, or by `<` and an ID or
/// a name, as Azure DevOps keeps a mention in Markdown (`@<6a1e8d1a-…>`). An `@` right after
/// punctuation (`done.@ada`, `/@ada`, `` `@ada` ``) is taken as a mention, as a host may
/// notify it.
fn mention(text: &str) -> Option<String> {
    let mut before: Option<char> = None;
    for (at, c) in text.char_indices() {
        let inside_word = before.is_some_and(|b| b.is_alphanumeric() || b == '_');
        before = Some(c);
        if c != '@' || inside_word {
            continue;
        }
        let rest = &text[at + 1..];
        let name: String = rest
            .strip_prefix('<')
            .unwrap_or(rest)
            .chars()
            .take_while(|c| c.is_alphanumeric() || "-_/".contains(*c))
            .collect();
        if name.chars().next().is_some_and(char::is_alphanumeric) {
            return Some(name);
        }
    }
    None
}

/// What a sign-off card of `proposal`, by `handler`, offers: `{"offer": true, "action",
/// "repo", "days", "label"}` when a standing approval may be granted with its sign-off, the
/// label "Approve and always allow <action> in <repo> for 30 days"; or else `{"offer": false,
/// "never", "why"}` (see [`never`]). Null for a proposal that doesn't wait for a sign-off.
pub fn offer(handler: Option<&Handler>, proposal: &Proposal) -> Value {
    let Some(acted) = &proposal.acted else {
        return Value::Null;
    };
    let (Status::Asking, Some(change)) = (acted.status, &acted.change) else {
        return Value::Null;
    };
    if let Some((never, why)) = never(handler, proposal, change) {
        return json!({ "offer": false, "never": never.name(), "why": why });
    }
    let repo = change.repo.as_deref().unwrap_or_default().trim();
    json!({
        "offer": true,
        "action": change.action.name(),
        "repo": repo,
        "days": DAYS,
        "label": format!(
            "Approve and always allow {} in {repo} for {DAYS} days",
            change.action
        ),
    })
}

/// Refuses, changing nothing, unless the change of proposal `n` (from 1) of `profile`'s run
/// `run` waits for the owner's sign-off, is the one whose SHA-256 is `digest`, as they were
/// shown it (else [`Refusal::Changed`], as its sign-off would be), and may have a standing
/// approval granted with it (see [`never`]): a [`Refusal`], saying why not.
pub fn grantable(profile: &Profile, run: &str, n: usize, digest: &str) -> Result<()> {
    let mut runs = Runs::load(profile)?;
    let (found, at) = numbered(&mut runs, run, n)?;
    let handler = found.handler.clone();
    let proposal = &found.proposals[at];
    let waits = proposal
        .acted
        .as_ref()
        .filter(|a| a.status == Status::Asking);
    let Some(change) = waits.and_then(|acted| acted.change.as_ref()) else {
        let why = "it doesn't wait for your sign-off, so nothing can be always allowed with it";
        return Err(Refusal::Conflict(why.to_owned()).into());
    };
    if change.digest() != digest.trim() {
        return Err(Refusal::Changed(CHANGED.to_owned()).into());
    }
    let handlers = Handlers::load(profile)?;
    match never(handlers.get(&handler), proposal, change) {
        Some((_, why)) => Err(Refusal::Conflict(no_standing(&why)).into()),
        None => Ok(()),
    }
}

/// Why a standing approval is refused, in words.
fn no_standing(why: &str) -> String {
    format!("no standing approval: {why}")
}

/// Grants for `profile`'s owner, at `now`, the standing approval the sign-off of proposal `n`
/// (from 1) of run `run` asked for: of its handler's action in its repository, for
/// [`LASTS_SECS`]. One already standing for them is replaced, so it ends 30 days from now.
/// Refused with a [`Refusal`], changing nothing, unless the owner signed that change off
/// themselves and it may have one (see [`never`], checked again now).
pub fn grant(profile: &Profile, run: &str, n: usize, now: u64) -> Result<StandingApproval> {
    let mut runs = Runs::load(profile)?;
    let (found, at) = numbered(&mut runs, run, n)?;
    let (run_id, kind) = (found.id.clone(), found.handler.clone());
    let proposal = &found.proposals[at];
    let signed = proposal.acted.as_ref().filter(|acted| {
        acted
            .signed_off
            .as_ref()
            .is_some_and(|signed| signed.standing.is_none())
    });
    let Some(change) = signed.and_then(|acted| acted.change.as_ref()) else {
        let why = "you didn't sign it off yourself, so nothing can be always allowed with it";
        return Err(Refusal::Conflict(why.to_owned()).into());
    };
    let handlers = Handlers::load(profile)?;
    if let Some((_, why)) = never(handlers.get(&kind), proposal, change) {
        return Err(Refusal::Conflict(no_standing(&why)).into());
    }
    let repo = change.repo.as_deref().unwrap_or_default().trim().to_owned();
    let action = change.action;
    StandingApprovals::update(profile, now, |kept| {
        kept.approvals
            .retain(|approval| !approval.of(&kind, action, &repo));
        let granted = StandingApproval {
            id: kept.new_id(),
            handler: kind.clone(),
            action,
            repo: repo.clone(),
            granted: now,
            expires: now.saturating_add(LASTS_SECS),
            run: run_id.clone(),
            proposal: n,
            used: 0,
            last_used: None,
        };
        kept.approvals.push(granted.clone());
        Ok(granted)
    })
}

/// The standing approval that would make `change`, of `proposal` by `handler`, at `now`,
/// without the owner's sign-off, if one would: read from the file as it is, with its handler,
/// action, repository and expiry, and that `change` may have one at all (see [`never`]). Its
/// use isn't counted: [`use_with`] checks it all again when the change is kept as made by it.
pub fn find(
    profile: &Profile,
    handler: &Handler,
    proposal: &Proposal,
    change: &Change,
    now: u64,
) -> Result<Option<StandingApproval>> {
    if never(Some(handler), proposal, change).is_some() {
        return Ok(None);
    }
    let Some(repo) = change.repo.as_deref().map(str::trim) else {
        return Ok(None);
    };
    let kept = StandingApprovals::load(profile)?;
    Ok(kept
        .approvals
        .into_iter()
        .find(|approval| approval.live(now) && approval.of(&handler.kind, change.action, repo)))
}

/// Uses the standing approval `id` for `change`, of `proposal` by the handler of the kind
/// `kind`, at `now`: under the standing approvals' lock, so that a revocation waits for it or
/// wins, it checks again that the approval still stands for that handler's action in that
/// repository, and that the handler as it is now may have one (see [`never`]), then runs
/// `reserve`, which keeps the change as being made by it: None once it did, or else why the
/// change asks instead. The use is counted only once `reserve` kept it. Why it asks instead
/// when the approval no longer stands.
pub fn use_with(
    profile: &Profile,
    kind: &str,
    proposal: &Proposal,
    change: &Change,
    id: &str,
    now: u64,
    reserve: impl FnOnce() -> Result<Option<String>>,
) -> Result<Option<String>> {
    let Some(repo) = change.repo.as_deref().map(str::trim) else {
        return Ok(Some(no_standing("it acts in no repository")));
    };
    StandingApprovals::update(profile, now, |kept| {
        let handlers = Handlers::load(profile)?;
        if let Some((_, why)) = never(handlers.get(kind), proposal, change) {
            return Ok(Some(no_standing(&why)));
        }
        let Some(approval) = kept.approvals.iter_mut().find(|approval| {
            approval.id == id && approval.live(now) && approval.of(kind, change.action, repo)
        }) else {
            let why = "your standing approval was revoked, or ended, meanwhile: it asks you";
            return Ok(Some(why.to_owned()));
        };
        let asks = reserve()?;
        if asks.is_none() {
            approval.used = approval.used.saturating_add(1);
            approval.last_used = Some(now);
        }
        Ok(asks)
    })
}

/// `profile`'s standing approvals that still stand at `now`, those that end first first.
pub fn list(profile: &Profile, now: u64) -> Result<Vec<StandingApproval>> {
    let mut live: Vec<StandingApproval> = StandingApprovals::load(profile)?
        .approvals
        .into_iter()
        .filter(|approval| approval.live(now))
        .collect();
    live.sort_by(|a, b| a.expires.cmp(&b.expires).then_with(|| a.id.cmp(&b.id)));
    Ok(live)
}

/// Revokes `profile`'s standing approval `id` at `now`: from now on, it makes nothing. Refused
/// with a [`Refusal`] when there is no such standing approval, or it ended. Returns it.
pub fn revoke(profile: &Profile, id: &str, now: u64) -> Result<StandingApproval> {
    let id = id.trim();
    StandingApprovals::update(profile, now, |kept| {
        let Some(at) = kept.approvals.iter().position(|approval| approval.id == id) else {
            let why = format!("there is no standing approval {id:?}: it was revoked, or ended");
            return Err(Refusal::Unknown(why).into());
        };
        Ok(kept.approvals.remove(at))
    })
}
