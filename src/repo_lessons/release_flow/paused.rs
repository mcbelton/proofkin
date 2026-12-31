//! A release that is paused: by hand, or while what failed in it is being fixed (#4743). The
//! two are separate facts, and neither is a hold: only a hold is in Needs you.

use super::repairs::Repair;
use super::*;
use crate::evidence::sha256_hex;
use crate::repo_lessons::{By, audit_repo};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FixerKind {
    Issue,
    Plan,
    PullRequest,
}

/// What fixes the failure.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Fixer {
    pub kind: FixerKind,
    pub number: u64,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct ByHand {
    pub by: String,
    /// "the web UI", "the web API" or "the command line".
    pub from: String,
    pub since_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct ForFix {
    /// The stage that failed.
    pub stage: Stage,
    pub what: String,
    #[serde(default)]
    pub fixed_by: Option<Fixer>,
    pub waits_for: String,
    pub since_ms: u64,
}

/// A failed check that must run again: its owner resumed the release before the fix was in, or
/// the fix changed no commit.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct CheckAgain {
    pub stage: Stage,
    pub what: String,
    pub since_ms: u64,
    /// What fixes it, and what the release waits for again if it still fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_by: Option<Fixer>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub waits_for: String,
    /// The fix is in, but only another run can show that it helped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_fix: bool,
}

/// What failed in the version this one takes the place of, and what was tried there.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Replaced {
    pub what: String,
    pub tried: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Pauses {
    /// Only a person's resume ends it.
    pub by_hand: Option<ByHand>,
    /// It ends once the fix is in, or when a person resumes the release without it.
    pub for_fix: Option<ForFix>,
    /// The failed jobs were already re-run.
    pub failed_jobs_rerun: bool,
    pub repairs: u32,
    /// What was tried, oldest first.
    pub tried: Vec<String>,
    /// Until this check has run again and passed, the release goes no further.
    pub check_again: Option<CheckAgain>,
    /// The version that takes this one's place.
    pub succeeded_by: Option<String>,
    /// The version this one takes the place of.
    pub replaces: Option<String>,
    /// What failed in that version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Replaced>,
    #[serde(skip_serializing_if = "Repair::is_empty")]
    pub(super) repair: Repair,
}

impl Pauses {
    pub(super) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The flow does nothing for the release. A failed check that must run again stops it too:
    /// GitHub's answer about its earlier run doesn't count.
    pub(super) fn stop_the_flow(&self) -> bool {
        self.by_hand.is_some() || self.for_fix.is_some() || self.check_again.is_some()
    }

    /// The flow goes on only to run the failed check of a release at `stage` again.
    pub(super) fn runs_check_again(&self, stage: Stage) -> bool {
        let again = self.check_again.as_ref();
        self.by_hand.is_none()
            && self.for_fix.is_none()
            && matches!(stage, Stage::Merge | Stage::Checks)
            && again.is_some_and(|check| check.stage == stage)
    }
}

/// What the release's card says it is doing, apart from its stage.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Running,
    NeedsYou,
    PausedByHand,
    PausedForFix,
    CheckAgain,
}

impl Status {
    fn words(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::NeedsYou => "needs you",
            Self::PausedByHand => "paused by hand",
            Self::PausedForFix => "paused: being fixed",
            Self::CheckAgain => "waiting for its failed check to run again",
        }
    }
}

/// What the owner confirms before a release goes on without its fix. The token names the exact
/// failure the words tell of, so an answer to older words confirms nothing.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Confirm {
    pub text: String,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Done(String),
    /// Nothing changed, and why.
    Refused(String),
    /// Nothing changed until the owner confirms this.
    Confirm(Confirm),
}

/// A pause by hand saved during a look stops what the look was about to start.
#[derive(Debug)]
pub(super) struct PausedByHand;

impl std::fmt::Display for PausedByHand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the release was paused by hand")
    }
}

impl std::error::Error for PausedByHand {}

fn name(stage: Stage) -> String {
    json!(stage).as_str().unwrap_or_default().to_owned()
}

fn past_tag(stage: Stage) -> bool {
    !matches!(
        stage,
        Stage::Trigger | Stage::Bump | Stage::Merge | Stage::Checks | Stage::Ready
    )
}

impl State {
    pub(super) fn status(&self) -> Status {
        if self.pauses.by_hand.is_some() {
            Status::PausedByHand
        } else if self.setup.is_some() {
            Status::NeedsYou
        } else if self.pauses.for_fix.is_some() {
            Status::PausedForFix
        } else if self.hold.is_some() {
            Status::NeedsYou
        } else if self.pauses.check_again.is_some() {
            Status::CheckAgain
        } else {
            Status::Running
        }
    }

    /// The release as sentences name it.
    pub(super) fn named(&self, repo: &Repo) -> String {
        match &self.version {
            Some(version) => format!("release v{version} of {}", repo.slug),
            None => format!("the next release of {}", repo.slug),
        }
    }

    /// Why a person can't pause or resume it any more.
    fn tag_refusal(&self, repo: &Repo) -> Option<String> {
        past_tag(self.stage).then(|| {
            format!(
                "{} is past its tag (stage {}): a release can be paused or resumed by hand only \
                 before its tag is made",
                self.named(repo),
                name(self.stage)
            )
        })
    }

    fn pause_refusal(&self, repo: &Repo) -> Option<String> {
        self.tag_refusal(repo).or_else(|| {
            let paused = self.pauses.by_hand.as_ref()?;
            Some(format!(
                "{} is already paused by {} from {}",
                self.named(repo),
                paused.by,
                paused.from
            ))
        })
    }

    fn resume_refusal(&self, repo: &Repo) -> Option<String> {
        self.tag_refusal(repo).or_else(|| {
            (self.pauses.by_hand.is_none() && self.pauses.for_fix.is_none())
                .then(|| format!("{} isn't paused", self.named(repo)))
        })
    }

    /// What resuming it now needs confirmed: only a fix that isn't in.
    fn confirmation(&self, repo: &Repo) -> Option<Confirm> {
        let fix = self.pauses.for_fix.as_ref()?;
        let fixer = fix.fixed_by.as_ref().map_or_else(
            || "nothing is fixing it yet".to_owned(),
            |by| match by.kind {
                FixerKind::Issue => format!("issue #{} is to fix it", by.number),
                FixerKind::Plan => format!("plan {} is to fix it", by.number),
                FixerKind::PullRequest => format!("pull request #{} is to fix it", by.number),
            },
        );
        let text = format!(
            "This failed in {} at stage {} and isn't fixed yet: {}. Here {fixer}, and the release \
             waits for {}. If you resume it now, it goes on without that fix: the failed check \
             must run again and pass first.",
            self.named(repo),
            name(fix.stage),
            fix.what.trim_end_matches('.'),
            fix.waits_for.trim_end_matches('.')
        );
        let token = sha256_hex(json!([self.version, self.run, fix]).to_string().as_bytes());
        Some(Confirm { text, token })
    }

    /// The card's fields about a pause. Each is always there: null, false, 0 or empty when it
    /// says nothing.
    pub(super) fn pause_fields(&self, repo: &Repo) -> Value {
        let p = &self.pauses;
        json!({
            "status": self.status(),
            "paused_by_hand": p.by_hand,
            "paused_for_fix": p.for_fix,
            "failed_jobs_rerun": p.failed_jobs_rerun,
            "repairs": p.repairs,
            "tried": p.tried,
            "check_again": p.check_again,
            "succeeded_by": p.succeeded_by,
            "replaces": p.replaces,
            "pause_refused": self.pause_refusal(repo),
            "resume_refused": self.resume_refusal(repo),
            "resume_confirm": self.confirmation(repo).filter(|_| !past_tag(self.stage)),
        })
    }

    /// Whether saving this over `before` starts something a pause by hand must stop.
    pub(super) fn starts_after(&self, before: Option<&State>) -> bool {
        let new = |now: bool, was: fn(&State) -> bool| now && !before.is_some_and(was);
        new(self.drafting, |s| s.drafting)
            || new(self.submitting, |s| s.submitting)
            || new(past_tag(self.stage), |s| past_tag(s.stage))
            || (self.pauses.repair).writes_after(before.map(|s| &s.pauses.repair))
    }

    /// The state that waits for the next release's trigger. Giving up the last release doesn't
    /// end its owner's pause, and the next one takes the place of one whose tag's workflow failed.
    /// Else it still takes the place of what that one replaced, unless that one was published: its
    /// tag's workflow passed.
    pub(in crate::repo_lessons) fn replacing(old: Option<&State>) -> Self {
        let mut next = Self::waiting_for_trigger();
        if let Some(old) = old {
            next.pauses.by_hand = old.pauses.by_hand.clone();
            if let Some(what) = old.failed_tag() {
                next.pauses.replaces.clone_from(&old.version);
                next.pauses.replaced = Some(Replaced {
                    what: what.to_owned(),
                    tried: old.pauses.tried.clone(),
                });
            } else if !old.published() {
                next.pauses.replaces = old.pauses.replaces.clone();
                next.pauses.replaced = old.pauses.replaced.clone();
            }
        }
        next
    }

    pub(in crate::repo_lessons) fn waits_for_fix(&self) -> bool {
        self.pauses.for_fix.is_some()
    }
}

/// Pauses the repository's release by hand, at any stage before its tag. What GitHub or a plan
/// already runs for it goes on.
pub fn pause(profile: &Profile, repo: &Repo, by: &By, from: &str) -> Result<Answer> {
    let paused = Store::update(&profile.dir, repo, |store| {
        if !store.release_auto.enabled {
            return Err(format!(
                "automatic releases of {} are off, so there is no release to pause",
                repo.slug
            ));
        }
        let flow = store
            .release_flow
            .get_or_insert_with(State::waiting_for_trigger);
        if let Some(why) = flow.pause_refusal(repo) {
            return Err(why);
        }
        flow.pauses.by_hand = Some(ByHand {
            by: by.name.clone(),
            from: from.to_owned(),
            since_ms: now_ms(),
        });
        Ok((flow.named(repo), name(flow.stage)))
    })?;
    let (release, stage) = match paused {
        Ok(paused) => paused,
        Err(why) => return Ok(Answer::Refused(why)),
    };
    audit(
        profile,
        repo,
        by,
        format!(
            "{release} paused by hand at {stage} by {} from {from}",
            by.name
        ),
    );
    Ok(Answer::Done(format!(
        "Paused {release} at {stage} until you resume it. A bump plan or workflow already \
         running goes on."
    )))
}

/// Ends both pauses by hand. A release whose fix isn't in goes on only with the token of what
/// [`Answer::Confirm`] says, and its failed check must then run again.
pub fn resume(
    profile: &Profile,
    repo: &Repo,
    by: &By,
    from: &str,
    confirmed: Option<&str>,
) -> Result<Answer> {
    let resumed = Store::update(&profile.dir, repo, |store| {
        let Some(flow) = &mut store.release_flow else {
            return Err(Answer::Refused(format!(
                "the next release of {} isn't paused",
                repo.slug
            )));
        };
        if let Some(why) = flow.resume_refusal(repo) {
            return Err(Answer::Refused(why));
        }
        if let Some(confirm) = flow.confirmation(repo)
            && confirmed != Some(confirm.token.as_str())
        {
            return Err(Answer::Confirm(confirm));
        }
        flow.pauses.by_hand = None;
        let without = flow.pauses.for_fix.take().map(|fix| {
            flow.pauses.check_again = Some(CheckAgain {
                stage: fix.stage,
                what: fix.what.clone(),
                since_ms: now_ms(),
                fixed_by: fix.fixed_by,
                waits_for: fix.waits_for,
                after_fix: false,
            });
            fix.what
        });
        Ok((flow.named(repo), name(flow.stage), without))
    })?;
    let (release, stage, without) = match resumed {
        Ok(resumed) => resumed,
        Err(answer) => return Ok(answer),
    };
    let (audited, told) = match without {
        Some(what) => (
            format!(", confirmed without its fix; the failed check must run again: {what}"),
            " Its failed check must run again and pass before it goes on.",
        ),
        None => (String::new(), ""),
    };
    audit(
        profile,
        repo,
        by,
        format!(
            "{release} resumed by hand at {stage} by {} from {from}{audited}",
            by.name
        ),
    );
    Ok(Answer::Done(format!("Resumed {release} at {stage}.{told}")))
}

/// A failure the release waits to have fixed, at its current stage.
pub(crate) struct Failed {
    pub what: String,
    pub fixed_by: Option<Fixer>,
    pub waits_for: String,
    pub failed_jobs_rerun: bool,
    pub repairs: u32,
    pub tried: Vec<String>,
}

/// Pauses the release while its failure is being fixed: it leaves Needs you, and a pause by
/// hand stays. Called again, it updates what the pause says.
pub(crate) fn pause_for_fix(
    profile: &Profile,
    repo: &Repo,
    boss: &By,
    failed: Failed,
) -> Result<()> {
    let clean = |text: &str| crate::redact::redact(text).0;
    let (before, now) = Store::update(&profile.dir, repo, |store| {
        let flow = store
            .release_flow
            .as_mut()
            .context("no release to pause for a fix")?;
        ensure!(
            flow.stage != Stage::Deployed,
            "{} is already deployed",
            flow.named(repo)
        );
        let before = flow.clone();
        let since_ms = before
            .pauses
            .for_fix
            .as_ref()
            .map_or_else(now_ms, |fix| fix.since_ms);
        flow.hold = None;
        flow.held_ms = None;
        flow.pauses.for_fix = Some(ForFix {
            stage: flow.stage,
            what: clean(&failed.what),
            fixed_by: failed.fixed_by,
            waits_for: clean(&failed.waits_for),
            since_ms,
        });
        flow.pauses.check_again = None;
        flow.pauses.repair.waits();
        flow.pauses.failed_jobs_rerun = failed.failed_jobs_rerun;
        flow.pauses.repairs = failed.repairs;
        flow.pauses.tried = failed.tried.iter().map(|text| clean(text)).collect();
        anyhow::Ok((before, flow.clone()))
    })??;
    if before.pauses.for_fix.is_none()
        && let Some(fix) = &now.pauses.for_fix
    {
        audit(
            profile,
            repo,
            boss,
            format!(
                "{} paused at {} while this is being fixed: {}; it waits for {}",
                now.named(repo),
                name(now.stage),
                fix.what,
                fix.waits_for
            ),
        );
    }
    Ok(())
}

/// The fix is in: that pause ends, and one by hand stays.
pub(crate) fn fix_is_in(profile: &Profile, repo: &Repo, boss: &By) -> Result<()> {
    let ended = Store::update(&profile.dir, repo, |store| {
        let flow = store.release_flow.as_mut()?;
        let fix = flow.pauses.for_fix.take()?;
        flow.pauses.failed_jobs_rerun = false;
        flow.pauses.repair.fix_is_in(flow.stage, fix.what.clone());
        Some((flow.clone(), fix.what))
    })?;
    if let Some((flow, what)) = ended {
        let still = if flow.pauses.by_hand.is_some() {
            "; it stays paused by hand"
        } else {
            ""
        };
        audit(
            profile,
            repo,
            boss,
            format!(
                "{} is no longer paused for a fix at {}: the fix is in for {what}{still}",
                flow.named(repo),
                name(flow.stage)
            ),
        );
    }
    Ok(())
}

/// Audits a change of stage or status the boss made.
pub(super) fn audit_change(
    profile: &Profile,
    repo: &Repo,
    boss: &By,
    before: Option<&State>,
    now: &State,
) {
    // A pause by hand since then has an entry of its own.
    let mut before = before.cloned().unwrap_or_else(State::waiting_for_trigger);
    before.pauses.by_hand = now.pauses.by_hand.clone();
    if (before.stage, before.status()) == (now.stage, now.status()) {
        return;
    }
    let shown = |s: &State| format!("{} ({})", name(s.stage), s.status().words());
    let why = match now.setup.as_ref().map(|s| &s.why).or(now.hold.as_ref()) {
        Some(why) if now.status() == Status::NeedsYou => format!(": {why}"),
        _ => String::new(),
    };
    let replaced = now.pauses.replaces.as_ref();
    if let Some(replaced) = replaced
        && before.version == now.pauses.replaces
    {
        let words = format!(
            "{} started at {}: it takes the place of v{replaced}, whose tag's workflow failed and \
             whose release stays unpublished",
            now.named(repo),
            shown(now)
        );
        return audit(profile, repo, boss, words);
    }
    let release = if now.version.is_some() { now } else { &before };
    audit(
        profile,
        repo,
        boss,
        format!(
            "{} went from {} to {}{why}",
            release.named(repo),
            shown(&before),
            shown(now)
        ),
    );
}

pub(super) fn audit(profile: &Profile, repo: &Repo, by: &By, words: String) {
    audit_repo(profile, repo, by, &words.clone(), words);
}
