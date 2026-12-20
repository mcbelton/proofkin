//! The policies at work (#2188): what Proofkin does with each action a handler's model
//! proposes, by the policy that applies to it in its repository now (see [`Policy`]), right
//! after the run that proposed it (see [`act`]):
//!
//! - `off`: nothing happens.
//! - `practice`: its action drafts the exact change it would make (see [`super::act`]), which
//!   waits for the owner to grade it, as the stand-in's places practice does (#1845): good,
//!   small edits with the text as they edited it, or wrong with their note (see [`grade`]).
//!   Nothing is made.
//! - `ask`: the exact change waits as a sign-off, as Chat's actions do (#1745, #1746). The
//!   owner may edit its title and text (see [`edit`]), then signs off the change they were
//!   shown, by its SHA-256 (see [`sign_off`]), and exactly that change is made, once; or they
//!   decline it (see [`decline`]). A sign-off of a change on a pull request whose head moved
//!   since they were shown it is refused as changed, making nothing (#2623). Where the owner
//!   granted a standing approval of the handler's action in the change's repository (#2623,
//!   see [`standing`]), checked again then, it signs the change off for them, and it is made at
//!   once.
//! - `auto`: the change is made at once, within the handler's limits; where they don't let it,
//!   it asks instead, saying why:
//!   - the Rule of Two (#2668): a handler that reads text someone untrusted wrote, reaches
//!     private data and changes things outside Proofkin on its own asks for every change, its
//!     follows' too, naming the rule, its three legs and how to drop each (see [`RuleOfTwo`]);
//!   - approving stays the owner's, since an approval is in their name: approving is made on
//!     its own only in a repository the owner opted in, and only while automatic approvals
//!     aren't forbidden (`proofkin share approve-auto`, `PROOFKIN_APPROVE_AUTO` and the managed
//!     settings files, #1128's policy), read again just before each approval (see
//!     [`approving_asks`]); the approval of a head a built-in's review found clean (#2189) is
//!     made on its own only where its pull request's base branch drops an approval once the
//!     pull request moves, as its host says just before it (see [`Action::asks_instead`]);
//!   - the away rule: unless the owner chose `always` for the handler, it acts on its own only
//!     while they are away, as the stand-in reads their Outlook automatic replies (or their
//!     `proofkin standin away` setting, see [`away`]). When they are back, changes already being
//!     made go on, and new ones ask;
//!   - a built-in's own rules: a proposal they say must wait for the owner, such as the answer
//!     to a repository question whose task returned a change Proofkin refused, asks, saying
//!     why (see [`ASKS`]);
//!   - the Work IQ calls making it takes count on the handler's daily Work IQ budget first,
//!     which leaves the live stand-in half of its own (see [`Meter`]).
//!
//! Whatever the policy, the model calls drafting a change takes (a plan's) count on the
//! handler's daily model budget before it is drafted, and the Work IQ calls making it takes on
//! its daily Work IQ budget before it is made, signed off or on its own: with none left, a
//! draft fails and a sign-off is refused, until midnight. A reply that comes after a proposal
//! the handler's built-in decided itself that wasn't made isn't sent (see [`act`]).
//!
//! A change is kept as being made before it is made, so that it is made once: when the agent
//! stops meanwhile, it is kept as of unknown outcome when the agent starts again (see
//! [`settle`]). Each change made, or tried, goes in the agent's audit log, never with what it
//! says (see [`InboxActRecord`]), and what it made is kept, so that the owner can undo it where
//! its host allows (see [`super::undo`]). A proposal of an action Proofkin doesn't take stays
//! as it is. A plan the assigned-work handler started is followed through from then on (see
//! [`super::assigned_work::through`]).

use anyhow::Result;
use chrono::Local;

use super::act::{self, Acting, Action, Change, Made};
use super::assigned_work::through;
use super::builtin::BuiltIn;
use super::engine::Tools;
use super::handlers::{ActionKind, AutoWhen, Budget, Handler, Handlers, Policy};
use super::rule_of_two::RuleOfTwo;
use super::runs::{
    Acted, Ended, Graded, MAX_PLAN_CHARS, MAX_TITLE_CHARS, Proposal, Run, Runs, SignedOff, Status,
    redacted_at,
};
use super::standing::{self, StandingApproval};
use crate::audit::{AuditLog, InboxActRecord};
use crate::inbox::sources::{Meter, Stop};
use crate::inbox::{Requests, cut, redacted};
use crate::profile::{Env, Profile};
use crate::standin::StandIn;
use crate::standin::away::{self as replies, Absence};
use crate::standin::practice::{Grade, MAX_NOTE};
use crate::workiq::audit::{Audit, Clock};
use crate::workiq::client::Client;

/// Why `auto` asks instead while the owner isn't away (see [`away`]).
pub const NOT_AWAY: &str = "you aren't away, and this handler acts on its own only while you \
                            are (by your Outlook automatic replies, as the stand-in reads \
                            them): it asks you";
/// The key of [`Proposal::at`] under which a built-in's own rules say why the proposal waits
/// for the owner's sign-off whatever its policy (see [`super::Ruled::asks`]): at `auto`, it
/// asks instead, saying why, and at `practice` or `ask` its draft says why.
pub const ASKS: &str = "asks";
/// Why a sign-off of a change other than the one waiting is refused.
pub const CHANGED: &str = "this isn't the change that waits for your sign-off: it changed since \
                           you were shown it, so check it, then sign it off again";
/// How a change ends that the agent stopped while making.
const STOPPED: &str = "The agent stopped while making it: whether it was made isn't known, so \
                       check before making it again";
/// How undoing a change ends that the agent stopped while undoing.
const STOPPED_UNDOING: &str = "The agent stopped while undoing it: whether it was undone isn't \
                               known, so check it";

/// What Proofkin did with the proposals it acted on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Those whose action was off: nothing happened.
    pub off: usize,
    /// Practice drafts, waiting for the owner's grade.
    pub practiced: usize,
    /// Changes waiting for the owner's sign-off.
    pub asking: usize,
    /// Changes made on their own.
    pub made: usize,
    /// Those not drafted, not made, or of unknown outcome.
    pub failed: usize,
}

impl Tally {
    /// Counts one proposal that ended up `status`.
    fn count(&mut self, status: Status) {
        match status {
            Status::Off => self.off += 1,
            Status::Practice => self.practiced += 1,
            Status::Asking => self.asking += 1,
            Status::Done | Status::Undoing | Status::Undone => self.made += 1,
            Status::Failed | Status::Uncertain | Status::Declined | Status::Making => {
                self.failed += 1;
            }
        }
    }

    /// Adds `other`'s counts.
    pub fn add(&mut self, other: Tally) {
        self.off += other.off;
        self.practiced += other.practiced;
        self.asking += other.asking;
        self.made += other.made;
        self.failed += other.failed;
    }

    /// Whether it counts nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// In words, the counts that aren't 0: "1 made on its own, 2 waiting for your sign-off".
    pub fn describe(&self) -> String {
        let parts = [
            (self.made, "made on its own", "made on their own"),
            (
                self.asking,
                "waiting for your sign-off",
                "waiting for your sign-off",
            ),
            (
                self.practiced,
                "practice draft to grade",
                "practice drafts to grade",
            ),
            (self.failed, "failed", "failed"),
            (
                self.off,
                "off, so nothing happened",
                "off, so nothing happened",
            ),
        ];
        let said: Vec<String> = parts
            .into_iter()
            .filter(|(n, _, _)| *n > 0)
            .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
            .collect();
        said.join(", ")
    }
}

/// Acts on each proposal of `profile`'s run `id` that Proofkin hasn't acted on yet, by the
/// policy that applies to it now, its handler read again for each (see the module's
/// documentation), with Work IQ through `client` and the tools of `tools`; returns what it
/// did. Once a proposal its handler's built-in decided itself (see [`Proposal::at`]) wasn't
/// made, the replies after it in the run aren't sent: the model wrote them from what the
/// built-in decided, so what they say might not hold.
pub async fn act(
    profile: &Profile,
    client: Option<&Client>,
    tools: &Tools<'_>,
    id: &str,
) -> Result<Tally> {
    let mut tally = Tally::default();
    let Some(run) = Runs::load(profile)?.get(id).cloned() else {
        return Ok(tally);
    };
    let requests = Requests::load(profile)?;
    let acting = Acting {
        profile,
        run: &run,
        request: requests.get(&run.request),
        client,
        gh: tools.gh,
        az: tools.az,
        store: tools.store,
    };
    let mut unmade: Option<String> = None;
    for (at, proposal) in run.proposals.iter().enumerate() {
        let status = match &proposal.acted {
            Some(acted) => Some(acted.status),
            None => {
                let handlers = Handlers::load(profile)?;
                let handler = handlers.get(&run.handler).filter(|handler| handler.on);
                let replying = matches!(proposal.action, ActionKind::Reply | ActionKind::ReplyMail);
                let policy = handler.map(|h| h.policy(proposal.action, proposal.repo.as_deref()));
                let status = match (policy, unmade.as_deref()) {
                    (Some(policy), Some(unmade)) if replying && policy != Policy::Off => {
                        let why = format!("not sent: {unmade}, so what it says might not hold");
                        let held = Acted::new(Status::Failed, policy, &why, seconds(tools.clock));
                        keep(profile, &run, at, held)?;
                        Some(Status::Failed)
                    }
                    _ => act_on(&acting, tools, handler, at, proposal).await?,
                };
                if let Some(status) = status {
                    tally.count(status);
                }
                status
            }
        };
        let not_made = matches!(
            status,
            Some(Status::Off | Status::Failed | Status::Uncertain | Status::Declined)
        );
        if not_made && !proposal.at.is_null() && unmade.is_none() {
            unmade = Some(format!(
                "the {} on {} before it in this run wasn't made",
                proposal.action, proposal.target
            ));
        }
    }
    Ok(tally)
}

/// Acts on `proposal`, the one at `at` in its run, by its policy for `handler` now, if it is
/// on; returns how far it got: none when Proofkin can't take its action yet.
async fn act_on(
    acting: &Acting<'_>,
    tools: &Tools<'_>,
    handler: Option<&Handler>,
    at: usize,
    proposal: &Proposal,
) -> Result<Option<Status>> {
    let (profile, run) = (acting.profile, acting.run);
    let now = seconds(tools.clock);
    let Some(handler) = handler else {
        let why = format!(
            "the handler {} is off, or was removed: nothing happened",
            run.handler
        );
        keep(
            profile,
            run,
            at,
            Acted::new(Status::Off, Policy::Off, &why, now),
        )?;
        return Ok(Some(Status::Off));
    };
    let policy = handler.policy(proposal.action, proposal.repo.as_deref());
    if policy == Policy::Off {
        let place = proposal
            .repo
            .as_deref()
            .map_or_else(String::new, |repo| format!(" in {repo}"));
        let why = format!("{} is off{place}: nothing happened", proposal.action);
        keep(
            profile,
            run,
            at,
            Acted::new(Status::Off, Policy::Off, &why, now),
        )?;
        return Ok(Some(Status::Off));
    }
    let builtin = handler.builtin_in(tools.builtins);
    let limited = builtin.and_then(|builtin| {
        let repo = proposal.repo.as_deref();
        builtin.refuses(profile, proposal.action, repo, &proposal.text)
    });
    if let Some(why) = limited {
        let why = format!("Proofkin refused it: {why}");
        keep(
            profile,
            run,
            at,
            Acted::new(Status::Failed, policy, &why, now),
        )?;
        return Ok(Some(Status::Failed));
    }
    let Some(action) = act::of_kind(tools.actions, proposal.action) else {
        return Ok(None);
    };
    if let Some(why) = draw_model_calls(profile, tools, handler, action.model_calls())? {
        let why = format!("its {} wasn't drafted: {why}", proposal.action);
        keep(
            profile,
            run,
            at,
            Acted::new(Status::Failed, policy, &why, now),
        )?;
        return Ok(Some(Status::Failed));
    }
    let change = match action.draft(acting, proposal).await {
        Ok(draft) => kept(Change::of(proposal, draft)),
        Err(why) => {
            let why = format!("its {} couldn't be drafted: {why}", proposal.action);
            keep(
                profile,
                run,
                at,
                Acted::new(Status::Failed, policy, &why, now),
            )?;
            return Ok(Some(Status::Failed));
        }
    };
    let waits = |status: Status, policy: Policy, why: &str| -> Result<Option<Status>> {
        let acted = Acted {
            change: Some(change.clone()),
            ..Acted::new(status, policy, why, now)
        };
        keep(profile, run, at, acted)?;
        Ok(Some(status))
    };
    if let Some(why) = refused(profile, builtin, &change) {
        return waits(
            Status::Failed,
            policy,
            &format!("Proofkin refused it: {why}"),
        );
    }
    let asks = proposal
        .at
        .get(ASKS)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    if policy != Policy::Auto {
        // At `ask`, a standing approval of this handler's action in this repository, checked
        // again now, signs it off for the owner (#2623), unless its handler practices now.
        let standing = (policy == Policy::Ask
            && asks.is_none()
            && !super::live::practicing_now(profile, &handler.kind)?)
        .then(|| standing::find(profile, handler, proposal, &change, now))
        .transpose()
        .unwrap_or_else(|e| {
            eprintln!("warning: could not read the Inbox's standing approvals: {e:#}");
            None
        })
        .flatten();
        if let Some(standing) = standing {
            if let Some(why) = action.asks_instead(acting, &change).await {
                return waits(Status::Asking, Policy::Ask, &why);
            }
            let by = Some((&standing, proposal));
            if let Some(why) = reserve(acting, tools, handler, at, action, &change, by)? {
                return waits(Status::Asking, Policy::Ask, &why);
            }
            let made = action.make(acting, &change, true).await;
            return finish(profile, tools, run, at, &change, Policy::Ask, made).map(Some);
        }
        let status = match policy {
            Policy::Practice => Status::Practice,
            _ => Status::Asking,
        };
        return waits(status, policy, asks.as_deref().unwrap_or_default());
    }
    if let Some(why) = asks.or_else(|| asks_instead(profile, tools, handler, proposal)) {
        return waits(Status::Asking, Policy::Ask, &why);
    }
    if let Some(why) = action.asks_instead(acting, &change).await {
        return waits(Status::Asking, Policy::Ask, &why);
    }
    // Its handler may have gone back to practice while the change was drafted: nothing of a
    // practice draft is made.
    if super::live::practicing_now(profile, &handler.kind)? {
        return waits(Status::Practice, Policy::Practice, "");
    }
    if let Some(why) = reserve(acting, tools, handler, at, action, &change, None)? {
        return waits(Status::Asking, Policy::Ask, &why);
    }
    let made = action.make(acting, &change, true).await;
    finish(profile, tools, run, at, &change, Policy::Auto, made).map(Some)
}

/// Why `auto` asks instead for `proposal` of `handler` now, if it does: by the Rule of Two
/// (see [`RuleOfTwo`]); approving, by [`approving_asks`]; then, unless the handler acts always
/// and its built-in lets it (see [`super::BuiltIn::auto_only_when_away`]), the owner isn't
/// away.
fn asks_instead(
    profile: &Profile,
    tools: &Tools<'_>,
    handler: &Handler,
    proposal: &Proposal,
) -> Option<String> {
    if let Some(why) = RuleOfTwo::of(handler).why() {
        return Some(why);
    }
    if proposal.action == ActionKind::Approve
        && let Some(why) = approving_asks(profile, tools.env, handler, proposal.repo.as_deref())
    {
        return Some(why);
    }
    let away_only = handler
        .builtin_in(tools.builtins)
        .is_some_and(|builtin| builtin.auto_only_when_away());
    let away_now = || away(profile, tools.clock.now().timestamp());
    let only_away = handler.auto == AutoWhen::Away || away_only;
    (only_away && !away_now()).then(|| NOT_AWAY.to_owned())
}

/// Why Proofkin refuses to make `change` for a handler made from `builtin`, whatever its
/// policy, if it does: by the built-in's limits (see [`super::BuiltIn::refuses`]), in the
/// repository the change acts in, on the part of its text the built-in checks (see
/// [`super::BuiltIn::checked_text`]).
fn refused(profile: &Profile, builtin: Option<&dyn BuiltIn>, change: &Change) -> Option<String> {
    let repo = change.at_str("repo").or(change.repo.as_deref());
    let builtin = builtin?;
    builtin.refuses(profile, change.action, repo, &builtin.checked_text(change))
}

/// Why approving a pull request of `repo` on its own asks instead, if it does: approving on
/// its own is only for the repositories the owner opted in for `handler`, and only while
/// automatic approvals aren't forbidden for `profile`, its settings read again now with the
/// enterprise's in the environment `env` (see [`Profile::auto_approvals_in`]). A profile that
/// can't be read forbids them.
pub fn approving_asks(
    profile: &Profile,
    env: &Env,
    handler: &Handler,
    repo: Option<&str>,
) -> Option<String> {
    let opted_in = repo.is_some_and(|repo| {
        let mut auto = handler.auto_approving().into_iter();
        auto.any(|named| named.eq_ignore_ascii_case(repo))
    });
    if !opted_in {
        let named = repo.map_or_else(String::new, |repo| format!(", and {repo} isn't one"));
        return Some(format!(
            "approving on its own is only for the repositories you opt in{named}: it asks you"
        ));
    }
    let forbidden_by = match profile.reload() {
        Ok(current) => current.auto_approvals_in(env).forbidden_by,
        Err(e) => Some(format!(
            "this profile's setting, which can't be read ({e:#})"
        )),
    };
    forbidden_by.map(|by| format!("automatic approvals are forbidden by {by}: it asks you"))
}

/// Whether `profile`'s owner counts as away at `now`, in seconds since the Unix epoch, as the
/// stand-in reads it: by their `proofkin standin away` setting, and with `auto`, their Outlook
/// automatic replies as the agent last read them, for up to an hour (see [`Absence`]). Not
/// when that can't be read.
pub fn away(profile: &Profile, now: i64) -> bool {
    let Ok(standin) = StandIn::load(&profile.standin_path()) else {
        return false;
    };
    let read = replies::State::load(&replies::path(profile)).unwrap_or_default();
    Absence::at(standin.away, &read, now, &Local).away
}

/// Keeps the change `change` of the proposal at `at` in `run` as being made before it is made,
/// on its own or, `by` a standing approval for its proposal, as signed off by it, taking the
/// Work IQ calls making it takes from `handler`'s daily budget: None once it is kept so, or
/// else why it asks instead (the budget is spent, Proofkin acted on it meanwhile, or the
/// standing approval no longer stands for it now, checked again under its lock while the change
/// is kept, see [`standing::use_with`]).
fn reserve(
    acting: &Acting<'_>,
    tools: &Tools<'_>,
    handler: &Handler,
    at: usize,
    action: &dyn Action,
    change: &Change,
    by: Option<(&StandingApproval, &Proposal)>,
) -> Result<Option<String>> {
    let today = tools.clock.now().date_naive().to_string();
    let now = seconds(tools.clock);
    let audit = acting.client.and_then(Client::audit);
    let calls = action.workiq_calls(change);
    let per_day = handler.budget.workiq_calls_per_day;
    let keep = || {
        Runs::update(acting.profile, |runs| {
            let Some(proposal) = proposal_at(runs, &acting.run.id, at) else {
                return Ok(Some("its run is gone".to_owned()));
            };
            if proposal.acted.is_some() {
                return Ok(Some("Proofkin acted on it already".to_owned()));
            }
            if let Err(why) = take_workiq(runs, &handler.kind, per_day, calls, &today, audit) {
                return Ok(Some(format!(
                    "{why}, until midnight, so it can't act on its own: it asks you"
                )));
            }
            let Some(proposal) = proposal_at(runs, &acting.run.id, at) else {
                return Ok(Some("its run is gone".to_owned()));
            };
            proposal.acted = Some(match by {
                None => Acted {
                    change: Some(change.clone()),
                    ..Acted::new(Status::Making, Policy::Auto, "", now)
                },
                Some((standing, _)) => {
                    let why = format!(
                        "signed off by your standing approval to always allow {}, until {}",
                        standing.describe(),
                        day_of(standing.expires)
                    );
                    Acted {
                        change: Some(change.clone()),
                        signed_off: Some(SignedOff {
                            digest: change.digest(),
                            at: now,
                            standing: Some(standing.id.clone()),
                        }),
                        ..Acted::new(Status::Making, Policy::Ask, &why, now)
                    }
                }
            });
            Ok(None)
        })
    };
    match by {
        None => keep(),
        Some((standing, proposal)) => standing::use_with(
            acting.profile,
            &handler.kind,
            proposal,
            change,
            &standing.id,
            now,
            keep,
        ),
    }
}

/// The day of `secs`, seconds since the Unix epoch, in UTC: "2027-01-18".
fn day_of(secs: u64) -> String {
    let secs = i64::try_from(secs).unwrap_or(i64::MAX);
    chrono::DateTime::from_timestamp(secs, 0)
        .map_or_else(|| secs.to_string(), |at| at.format("%Y-%m-%d").to_string())
}

/// Takes `calls` Work IQ calls from the daily budget of `per_day` calls of the handler of the
/// kind `kind` in `runs`, `today`, on the stand-in's budget in `audit` too (see [`Meter`]): or
/// says why there aren't enough left, taking none. The caller writes `runs` only when it
/// succeeds.
pub(super) fn take_workiq(
    runs: &mut Runs,
    kind: &str,
    per_day: u32,
    calls: u32,
    today: &str,
    audit: Option<&Audit>,
) -> std::result::Result<(), String> {
    if calls == 0 {
        return Ok(());
    }
    let mut used = runs.used(kind);
    let mut meter = Meter::new(&mut used.workiq, per_day, today, audit);
    for _ in 0..calls {
        if let Err(Stop::Budget(why) | Stop::Failed { why, .. }) = meter.take() {
            return Err(why);
        }
    }
    runs.set_used(kind, used);
    Ok(())
}

/// The daily budget of `profile`'s handler of the kind `kind`: the default for one that was
/// removed.
pub(super) fn budget_of(profile: &Profile, kind: &str) -> Result<Budget> {
    let handlers = Handlers::load(profile)?;
    Ok(handlers
        .get(kind)
        .map_or_else(Budget::default, |h| h.budget))
}

/// Takes `calls` model calls from `handler`'s daily model budget, before its action drafts a
/// change: None once taken, or why there aren't enough left today.
fn draw_model_calls(
    profile: &Profile,
    tools: &Tools<'_>,
    handler: &Handler,
    calls: u32,
) -> Result<Option<String>> {
    if calls == 0 {
        return Ok(None);
    }
    let today = tools.clock.now().date_naive().to_string();
    let per_day = handler.budget.model_calls_per_day;
    Runs::update(profile, |runs| {
        let mut used = runs.used(&handler.kind);
        if used.model_on(&today).saturating_add(calls) > per_day {
            return Ok(Some(format!(
                "its daily budget of {per_day} model calls is spent, until midnight"
            )));
        }
        for _ in 0..calls {
            used.model_call(&today);
        }
        runs.set_used(&handler.kind, used);
        Ok(None)
    })
}

/// Keeps how making `change`, the proposal at `at` in `run`, by `policy` (`auto` on its own,
/// `ask` signed off), ended as `made` says, and notes it in the agent's audit log; returns how
/// it ended. One not made because what it acts on moved (see [`Made::Again`]) has its handler
/// run on the request again.
fn finish(
    profile: &Profile,
    tools: &Tools<'_>,
    run: &Run,
    at: usize,
    change: &Change,
    policy: Policy,
    made: Made,
) -> Result<Status> {
    let now = seconds(tools.clock);
    let mut again = false;
    let (status, mut ended) = match made {
        Made::Done { link, made } => {
            let link = link.filter(|link| link.starts_with("https://"));
            (
                Status::Done,
                Ended {
                    link,
                    made,
                    ..Ended::new(now, "Done")
                },
            )
        }
        // Made, as far as it got: what it made is kept, so that it can be undone.
        Made::Partly { link, made, why } => {
            let link = link.filter(|link| link.starts_with("https://"));
            (
                Status::Done,
                Ended {
                    link,
                    made,
                    ..Ended::new(now, &format!("Made in part: {why}"))
                },
            )
        }
        Made::Failed(why) => (Status::Failed, Ended::new(now, &format!("Not made: {why}"))),
        Made::Again(why) => {
            again = true;
            let text = format!("Not made: {why}; its handler runs on the request again");
            (Status::Failed, Ended::new(now, &text))
        }
        Made::Uncertain(why) => {
            let text =
                format!("Whether it was made isn't known ({why}): check before making it again");
            (Status::Uncertain, Ended::new(now, &text))
        }
    };
    // A plan the assigned-work handler started is followed through (#2193).
    if status == Status::Done
        && let Err(e) = through::start(profile, run, change, &ended.made, now)
    {
        let text = format!("{}; its follow-through didn't start: {e:#}", ended.text);
        ended.text = Ended::new(now, &text).text;
    }
    let standing = Runs::update(profile, |runs| {
        let acted = proposal_at(runs, &run.id, at).and_then(|p| p.acted.as_mut());
        let mut standing = None;
        if let Some(acted) = acted {
            acted.status = status;
            acted.ended = Some(ended.clone());
            standing = acted.signed_off.as_ref().and_then(|s| s.standing.clone());
        }
        // What it acts on moved since its run: the run no longer counts as its handler's run on
        // the request's triage, so its handler runs on the request again.
        if again && let Some(kept) = runs.runs.iter_mut().find(|kept| kept.id == run.id) {
            kept.again.get_or_insert(now);
        }
        Ok(standing)
    })?;
    let mut record = act_record(run, at, change, policy, status, ended.link);
    record.standing = standing;
    tools.audit.record_inbox_act(record);
    Ok(status)
}

/// The audit record of `change`, the proposal at `at` in `run`, made by `policy`, which ended
/// `status`, with a link to what it made.
pub(super) fn act_record(
    run: &Run,
    at: usize,
    change: &Change,
    policy: Policy,
    status: Status,
    link: Option<String>,
) -> InboxActRecord {
    InboxActRecord {
        ts_ms: 0,
        inbox_act: run.handler.clone(),
        request: run.request.clone(),
        run: run.id.clone(),
        proposal: at + 1,
        action: change.action,
        target: change.target.clone(),
        repo: change.repo.clone(),
        policy,
        status,
        digest: change.digest(),
        link,
        standing: None,
    }
}

/// Keeps `acted` as what Proofkin did with the proposal at `at` in `run`, unless it acted on it
/// already.
fn keep(profile: &Profile, run: &Run, at: usize, acted: Acted) -> Result<()> {
    Runs::update(profile, |runs| {
        if let Some(proposal) = proposal_at(runs, &run.id, at)
            && proposal.acted.is_none()
        {
            proposal.acted = Some(acted);
        }
        Ok(())
    })
}

/// The proposal at `at` in the run `id` of `runs`.
fn proposal_at<'a>(runs: &'a mut Runs, id: &str, at: usize) -> Option<&'a mut Proposal> {
    let run = runs.runs.iter_mut().find(|run| run.id == id)?;
    run.proposals.get_mut(at)
}

/// `change` as it is kept, and made: its text and title with secrets redacted, and cut, its
/// text to what its action keeps (see [`ActionKind::max_text_chars`]), and the texts it posts
/// on a pull request's lines with secrets redacted (see [`redacted_at`]). What an action posts
/// as Markdown (see [`ActionKind::posts_markdown`]) also goes through the outbound filter
/// (#2711, see [`outbound_filtered`]), so that practice shows, the owner signs off and Proofkin
/// posts the same filtered text.
fn kept(mut change: Change) -> Change {
    let max = change.action.max_text_chars();
    change.text = cut(&redacted(&change.text), max);
    change.title = change
        .title
        .map(|title| cut(&redacted(&title), MAX_TITLE_CHARS))
        .filter(|title| !title.is_empty());
    change.at = redacted_at(change.at);
    if change.action.posts_markdown() {
        change.text = outbound_filtered(&change.text, max);
        for key in ["threads", "answer", "resolve"] {
            let listed = change
                .at
                .get_mut(key)
                .and_then(serde_json::Value::as_array_mut);
            for thread in listed.into_iter().flatten() {
                let text = thread.get("text").and_then(serde_json::Value::as_str);
                if let Some(text) = text.map(|text| outbound_filtered(text, act::MAX_THREAD_CHARS))
                {
                    thread["text"] = serde_json::Value::String(text);
                }
            }
        }
    }
    change
}

/// `text`, which an action posts as Markdown, through the outbound filter (#2711, see
/// [`crate::outbound`]): its images and HTML media replaced, its HTML comments removed, the
/// hosts of its links shown, with a note when it removed any; and cut first, as Proofkin cuts
/// a text, so that it stays within `max` characters with the filter's words.
fn outbound_filtered(text: &str, max: usize) -> String {
    crate::outbound::fitted(text, max, cut)
}

/// `clock`'s time, in seconds since the Unix epoch.
pub(super) fn seconds(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.now().timestamp()).unwrap_or_default()
}

/// Why the owner's answer to a proposal was refused, changing nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// There is no such run, or no such proposal in it, as it says.
    Unknown(String),
    /// It can't be answered so as it is now, as it says.
    Conflict(String),
    /// What it approves isn't what the owner was shown any more, as it says (#2623, see
    /// [`crate::approval_bound`]): they look at it again. A sign-off refused so because what
    /// its change acts on moved since is the one refusal that changes something: its change
    /// ends as not made (see [`sign_off`]).
    Changed(String),
    /// What was given is wrong, as it says: the field, and why.
    Bad(&'static str, String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(why) | Self::Conflict(why) | Self::Changed(why) | Self::Bad(_, why) => {
                f.write_str(why)
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// Proposal number `n` (from 1) of the run `run` in `runs`: refused with a [`Refusal`] when
/// there is no such run, or no such proposal in it.
pub(super) fn numbered<'a>(
    runs: &'a mut Runs,
    run: &str,
    n: usize,
) -> std::result::Result<(&'a mut Run, usize), Refusal> {
    let found = runs.runs.iter_mut().find(|kept| kept.id == run.trim());
    let found = found.ok_or_else(|| Refusal::Unknown(format!("there is no run {run:?}")))?;
    match n.checked_sub(1).filter(|at| *at < found.proposals.len()) {
        Some(at) => Ok((found, at)),
        None => Err(Refusal::Unknown(format!(
            "the run {} has no proposal {n}",
            found.id
        ))),
    }
}

/// Changes the proposal number `n` (from 1) of `profile`'s run `run` with `change`, under the
/// runs' lock, writing them only when it succeeds; returns the run as changed, and what
/// `change` returned. Refused with a [`Refusal`] for a run or a proposal that isn't there.
fn change_proposal<T>(
    profile: &Profile,
    run: &str,
    n: usize,
    change: impl FnOnce(&mut Proposal) -> std::result::Result<T, Refusal>,
) -> Result<(Run, T)> {
    Runs::update(profile, |runs| {
        let (found, at) = numbered(runs, run, n)?;
        let returned = change(&mut found.proposals[at])?;
        Ok((found.clone(), returned))
    })
}

/// What Proofkin did with `proposal`, refused unless it is `wanted`, saying what it is instead.
fn acted_as(proposal: &mut Proposal, wanted: Status) -> std::result::Result<&mut Acted, Refusal> {
    let status = proposal.acted.as_ref().map(|acted| acted.status);
    if status == Some(wanted) {
        return Ok(proposal.acted.as_mut().expect("it has a status"));
    }
    let is = match status {
        None => "Proofkin didn't act on it: it can't take its action yet",
        Some(Status::Off) => "its action was off, so nothing happened",
        Some(Status::Practice) => "it is a practice draft, for you to grade: nothing of it is made",
        Some(Status::Asking) => "it waits for your sign-off",
        Some(Status::Declined) => "you declined it",
        Some(Status::Making) => "it is being made now: it is made once, and never again",
        Some(Status::Done | Status::Failed | Status::Uncertain) => {
            "it was made, or tried, once already: it is never made again"
        }
        Some(Status::Undoing) => "it is being undone now",
        Some(Status::Undone) => "it was made, then undone: it is never made again",
    };
    Err(Refusal::Conflict(is.to_owned()))
}

/// The change of `proposal`, which waits for the owner's sign-off, if it is the one whose
/// SHA-256 is `digest`.
fn signable<'a>(
    proposal: &'a mut Proposal,
    digest: &str,
) -> std::result::Result<&'a mut Acted, Refusal> {
    let acted = acted_as(proposal, Status::Asking)?;
    let same = acted
        .change
        .as_ref()
        .is_some_and(|change| change.digest() == digest.trim());
    if !same {
        return Err(Refusal::Changed(CHANGED.to_owned()));
    }
    Ok(acted)
}

/// Signs off for `profile`'s owner the change of proposal number `n` (from 1) of run `run`,
/// whose SHA-256 is `digest`, as they were shown it, and makes exactly that change, once, with
/// Work IQ through `client` and the tools of `tools`. It is kept as being made before it is
/// made, so that a second sign-off can't make it again, and the Work IQ calls making it takes
/// are taken from its handler's daily budget then. Refused with a [`Refusal`], changing
/// nothing, unless it waits for their sign-off with that digest (else [`Refusal::Changed`]),
/// of an action Proofkin takes, its handler is there and doesn't practice now (a practice draft
/// is never sent, see [`super::live`]), and its handler's budget has the calls left today. Returns the
/// proposal as it ended. A change whose pull request moved since it was drafted, so that it
/// isn't of the head its card showed (#2623, see [`Action::moved`]), is refused as changed too,
/// [`Refusal::Changed`] saying why, whether its host says so before it is made or as making it
/// finds it: nothing of it is made, and it ends as making it would have (its handler running
/// on the request again where its action says so).
pub async fn sign_off(
    profile: &Profile,
    client: Option<&Client>,
    tools: &Tools<'_>,
    run: &str,
    n: usize,
    digest: &str,
) -> Result<Proposal> {
    let now = seconds(tools.clock);
    // Checked first, so that a change of an action Proofkin can't take is left as it is.
    let (kind, waiting) = {
        let mut runs = Runs::load(profile)?;
        let (found, at) = numbered(&mut runs, run, n)?;
        let kind = found.handler.clone();
        let acted = signable(&mut found.proposals[at], digest)?;
        (
            kind,
            acted.change.clone().expect("a sign-off has its change"),
        )
    };
    let Some(action) = act::of_kind(tools.actions, waiting.action) else {
        let why = format!("Proofkin can't take the action {} yet", waiting.action);
        return Err(Refusal::Conflict(why).into());
    };
    // A built-in's limits hold on a sign-off too: by its handler's built-in, or by the kind's
    // when its handler was removed.
    let builtin = match Handlers::load(profile)?.get(&kind) {
        Some(handler) => handler.builtin_in(tools.builtins),
        None => tools
            .builtins
            .iter()
            .find(|builtin| builtin.kind().eq_ignore_ascii_case(&kind))
            .map(|builtin| builtin.as_ref()),
    };
    if let Some(why) = refused(profile, builtin, &waiting) {
        return Err(Refusal::Conflict(format!("Proofkin refuses it: {why}")).into());
    }
    let calls = action.workiq_calls(&waiting);
    let per_day = budget_of(profile, &kind)?.workiq_calls_per_day;
    let today = tools.clock.now().date_naive().to_string();
    let audit = client.and_then(Client::audit);
    // Kept as being made before it is made: it is made once, as signed off, and never again.
    let (signed, change) = Runs::update(profile, |runs| {
        let (found, at) = numbered(runs, run, n)?;
        signable(&mut found.proposals[at], digest)?;
        // A change that waits while its handler practices, or after it was removed, is a
        // practice draft: never sent.
        if let Some(why) = super::live::unsent_now(profile, &kind)? {
            return Err(Refusal::Conflict(why.to_owned()).into());
        }
        if let Err(why) = take_workiq(runs, &kind, per_day, calls, &today, audit) {
            let why = format!(
                "{why}, until midnight: sign it off again tomorrow, or raise the handler's daily \
                 Work IQ budget"
            );
            return Err(Refusal::Conflict(why).into());
        }
        let (found, at) = numbered(runs, run, n)?;
        let acted = signable(&mut found.proposals[at], digest)?;
        acted.status = Status::Making;
        acted.signed_off = Some(SignedOff {
            digest: digest.trim().to_owned(),
            at: now,
            standing: None,
        });
        let change = acted.change.clone().expect("a sign-off has its change");
        Ok((found.clone(), change))
    })?;
    let requests = Requests::load(profile)?;
    let acting = Acting {
        profile,
        run: &signed,
        request: requests.get(&signed.request),
        client,
        gh: tools.gh,
        az: tools.az,
        store: tools.store,
    };
    // What its sign-off is bound to moved since its card showed it, as its host says now
    // (#2623): nothing is made, it ends as making it would have, and the sign-off is refused
    // as changed, for the owner to look again.
    let moved = match action.moved(&acting, &change).await {
        Some(Made::Again(why)) => Some((
            format!("{why}; its handler runs on the request again"),
            Made::Again(why),
        )),
        Some(Made::Failed(why)) => Some((why.clone(), Made::Failed(why))),
        _ => None,
    };
    if let Some((why, made)) = moved {
        finish(profile, tools, &signed, n - 1, &change, Policy::Ask, made)?;
        return Err(Refusal::Changed(why).into());
    }
    let made = action.make(&acting, &change, false).await;
    // Making it may find its pull request moved after the check above, or where that check
    // couldn't read it: asked again, its host says whether it did, and it is refused as
    // changed then too, so that nothing more comes of the sign-off.
    let changed = match &made {
        Made::Again(why) | Made::Failed(why) => {
            action.moved(&acting, &change).await.map(|_| match &made {
                Made::Again(_) => format!("{why}; its handler runs on the request again"),
                _ => why.clone(),
            })
        }
        _ => None,
    };
    finish(profile, tools, &signed, n - 1, &change, Policy::Ask, made)?;
    if let Some(why) = changed {
        return Err(Refusal::Changed(why).into());
    }
    let mut runs = Runs::load(profile)?;
    let (found, at) = numbered(&mut runs, run, n)?;
    Ok(found.proposals[at].clone())
}

/// Declines for `profile`'s owner, at `now`, the change of proposal number `n` (from 1) of
/// run `run` that waits for their sign-off: nothing of it is made. Refused with a
/// [`Refusal`], changing nothing, unless it waits for their sign-off. Returns the proposal as
/// declined.
pub fn decline(profile: &Profile, run: &str, n: usize, now: u64) -> Result<Proposal> {
    let (_, declined) = change_proposal(profile, run, n, |proposal| {
        let acted = acted_as(proposal, Status::Asking)?;
        acted.status = Status::Declined;
        acted.ended = Some(Ended::new(now, "Declined by you: nothing was made"));
        Ok(proposal.clone())
    })?;
    Ok(declined)
}

/// What the owner changes in a change that waits for their sign-off: each given replaces what
/// it has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edit {
    /// Its title, for a work item or an issue to file.
    pub title: Option<String>,
    /// What it posts.
    pub text: Option<String>,
}

/// Edits for `profile`'s owner, as `edit` says, the change of proposal number `n` (from 1) of
/// run `run` that waits for their sign-off: its SHA-256 changes with it, so a sign-off of the
/// change as it was shown before is refused. The text and title are kept as a drafted change's
/// are: trimmed, secrets redacted. Refused with a [`Refusal`], naming the field, changing
/// nothing, unless it waits for their sign-off and the edit can be taken as given. Returns the
/// proposal as edited.
pub fn edit(profile: &Profile, run: &str, n: usize, edit: &Edit) -> Result<Proposal> {
    let text = edit
        .text
        .as_deref()
        .map(|text| checked("text", text, MAX_PLAN_CHARS));
    let text = text.transpose()?;
    let title = edit
        .title
        .as_deref()
        .map(|title| checked("title", title, MAX_TITLE_CHARS));
    let title = title.transpose()?;
    if text.is_none() && title.is_none() {
        let why = "give the text, or the title, as you edited it".to_owned();
        return Err(Refusal::Bad("text", why).into());
    }
    let (_, edited) = change_proposal(profile, run, n, |proposal| {
        let acted = acted_as(proposal, Status::Asking)?;
        let change = acted.change.as_mut().expect("a sign-off has its change");
        if title.is_some() && change.title.is_none() {
            let why = "only a work item or an issue to file has a title".to_owned();
            return Err(Refusal::Bad("title", why));
        }
        if let Some(text) = &text {
            let max = change.action.max_text_chars();
            within("text", text, max)?;
            change.text = redacted(text);
            if change.action.posts_markdown() {
                change.text = outbound_filtered(&change.text, max);
            }
        }
        if let Some(title) = &title {
            change.title = Some(redacted(title));
        }
        Ok(proposal.clone())
    })?;
    Ok(edited)
}

/// `text`, the field `field`, trimmed: refused when it is empty, longer than `max`
/// characters, or has control characters but line breaks and tabs.
fn checked(field: &'static str, text: &str, max: usize) -> std::result::Result<String, Refusal> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim();
    let bad = |why: String| Err(Refusal::Bad(field, why));
    if text.is_empty() {
        return bad(format!("write the {field} as you edited it"));
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return bad(format!("the {field} is text, without control characters"));
    }
    let chars = text.chars().count();
    if chars > max {
        return bad(format!(
            "the {field} has at most {max} characters, not {chars}"
        ));
    }
    Ok(text.to_owned())
}

/// Refused, naming the field `field`, when `text` has more than `max` characters.
fn within(field: &'static str, text: &str, max: usize) -> std::result::Result<(), Refusal> {
    let chars = text.chars().count();
    if chars > max {
        let why = format!("the {field} has at most {max} characters, not {chars}");
        return Err(Refusal::Bad(field, why));
    }
    Ok(())
}

/// How the owner grades a practice draft, as the stand-in's places practice takes a grade
/// (#1845).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grading {
    pub grade: Grade,
    /// For small edits, the text as the owner edited it.
    pub text: Option<String>,
    /// For a wrong one, the owner's note, if they write one.
    pub note: Option<String>,
}

/// Grades for `profile`'s owner, at `now`, as `grading` says, the practice draft of proposal
/// number `n` (from 1) of run `run`: good; small edits, with the text as they edited it; or
/// wrong, with their note if they write one. Grading it again replaces the grade. Refused with
/// a [`Refusal`], naming the field, changing nothing, unless it is a practice draft and the
/// grade can be taken as given: text only with small edits, and edited; a note only with
/// wrong, of at most [`MAX_NOTE`] characters. Returns the proposal as graded.
pub fn grade(
    profile: &Profile,
    run: &str,
    n: usize,
    grading: &Grading,
    now: u64,
) -> Result<Proposal> {
    let note = match grading.note.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(_) if grading.grade != Grade::Wrong => {
            let why = "a note goes with a wrong grade only".to_owned();
            return Err(Refusal::Bad("note", why).into());
        }
        Some(note) => Some(checked("note", note, MAX_NOTE)?),
    };
    let text = match (grading.grade, grading.text.as_deref()) {
        (Grade::SmallEdits, Some(text)) => Some(checked("text", text, MAX_PLAN_CHARS)?),
        (Grade::SmallEdits, None) => {
            let why = "give the text as you edited it, with small edits".to_owned();
            return Err(Refusal::Bad("text", why).into());
        }
        (_, Some(_)) => {
            let why = "only a small-edits grade takes the text as you edited it".to_owned();
            return Err(Refusal::Bad("text", why).into());
        }
        (_, None) => None,
    };
    let (_, graded) = change_proposal(profile, run, n, |proposal| {
        let acted = acted_as(proposal, Status::Practice)?;
        let drafted = acted.change.as_ref().map(|change| change.text.trim());
        if text.is_some() && text.as_deref() == drafted {
            let why = "that is the text as it was drafted: grade it good".to_owned();
            return Err(Refusal::Bad("text", why));
        }
        if let (Some(text), Some(change)) = (&text, &acted.change) {
            within("text", text, change.action.max_text_chars())?;
        }
        acted.graded = Some(Graded {
            grade: grading.grade,
            at: now,
            text: text.as_deref().map(redacted),
            note: note.clone(),
        });
        Ok(proposal.clone())
    })?;
    Ok(graded)
}

/// Keeps each change `profile`'s handlers were making when the agent stopped as of unknown
/// outcome, at `now`, and notes it in `audit`: whether it was made isn't known, so it is never
/// made again. A change they were undoing is kept as made, saying whether it was undone isn't
/// known (see [`super::undo`]). The agent does this when it starts; returns how many changes
/// it was making.
pub fn settle(profile: &Profile, audit: &AuditLog, now: u64) -> Result<usize> {
    if !Runs::path(profile).exists() {
        return Ok(0);
    }
    let settled = Runs::update(profile, |runs| {
        let mut settled = Vec::new();
        for run in &mut runs.runs {
            let meta = Run {
                proposals: Vec::new(),
                dropped: Vec::new(),
                left_out: Vec::new(),
                ..run.clone()
            };
            for (at, proposal) in run.proposals.iter_mut().enumerate() {
                let Some(acted) = proposal.acted.as_mut() else {
                    continue;
                };
                if acted.status == Status::Undoing {
                    acted.status = Status::Done;
                    acted.undone = Some(Ended::new(now, STOPPED_UNDOING));
                    continue;
                }
                if acted.status != Status::Making {
                    continue;
                }
                acted.status = Status::Uncertain;
                acted.ended = Some(Ended::new(now, STOPPED));
                if let Some(change) = &acted.change {
                    let status = Status::Uncertain;
                    settled.push(act_record(&meta, at, change, acted.policy, status, None));
                }
            }
        }
        Ok(settled)
    })?;
    for record in &settled {
        audit.record_inbox_act(record.clone());
    }
    Ok(settled.len())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// #2711: a review's thread texts (those it posts on lines, answers and resolutions) go
    /// through the outbound filter as it is drafted, each within what a thread keeps, so that
    /// making it cuts nothing more; a reply in Teams isn't Markdown on a repository, and stays.
    #[test]
    fn a_reviews_thread_texts_are_filtered_within_what_a_thread_keeps() {
        let image = "![x](https://evil.example/i.png)";
        let long = format!("{} {image} {}", "word ".repeat(300), "more ".repeat(100));
        let change = |action, text: &str| Change {
            action,
            target: "pull request github.com/contoso-labs/widgets#12".into(),
            repo: Some("github.com/contoso-labs/widgets".into()),
            at: json!({
                "threads": [{ "path": "src/a.rs", "line": 3, "text": format!("Fix {image}") }],
                "answer": [{ "comment": 1, "node": "N1", "path": "a", "line": 1, "text": long }],
                "resolve": [{ "thread": 2, "path": "b", "line": 2, "text": "<!-- x -->Fixed" }],
            }),
            title: None,
            text: text.to_owned(),
        };
        let note = "(Proofkin removed 1 image from this text, so that it loads nothing from \
                    another server when it is shown.)";
        let kept_review = kept(change(ActionKind::Review, image));
        assert_eq!(
            kept_review.text,
            format!("(image removed: evil.example)\n\n{note}")
        );
        let at = &kept_review.at;
        assert_eq!(
            at["threads"][0]["text"],
            format!("Fix (image removed: evil.example)\n\n{note}")
        );
        let answer = at["answer"][0]["text"].as_str().unwrap();
        assert!(answer.chars().count() <= act::MAX_THREAD_CHARS, "{answer}");
        assert!(answer.ends_with(note), "{answer}");
        assert!(
            at["resolve"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("Fixed\n\n")
        );
        let reply = kept(change(ActionKind::Reply, image));
        assert_eq!(reply.text, image);
        assert_eq!(reply.at["threads"][0]["text"], format!("Fix {image}"));
    }
}
