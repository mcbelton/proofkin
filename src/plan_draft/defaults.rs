//! The model and reasoning effort plans are drafted at when a request names none (#4403), kept
//! in the profile apart from the defaults its tasks run at ([`crate::models`]), whose policy
//! (the allowed models and efforts) still applies.
//!
//! Also what a draft says when a project or a repository keeps its merges or its sign-offs with
//! its owner (#4620): [`with_owner_keeps`] writes it, whatever the model wrote, and
//! [`owner_keeps_section`] tells the model.
//!
//! And that a step which changes the web UI or its browser tests is checked with `e2e`, where a
//! peer it can go to offers that check (#5195): [`with_e2e`] writes it, [`without_costly_e2e`]
//! takes out one the model wrote that would leave a step's squad, or its fallback squad, unable
//! to take it, and [`e2e_section`] tells the model.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Available, TRY_LIMIT, provider_for, tidy};
use crate::agent::PeerInfo;
use crate::e2e::CHECK as E2E;
use crate::llm::{Access, Provider};
use crate::models::{ModelChoice, check_effort, check_name, choice, fit_effort};
use crate::owner_keeps::Settings;
use crate::plan::conventions::without_check;
use crate::plan::{Plan, Step, Target, browser_files_changed, preflight_placed, step_text_at};
use crate::profile::Profile;
use crate::project::StepRepo;

/// The reasoning effort plans are drafted at until the owner saves another.
pub const EFFORT: &str = "high";

/// What the owner saved, in `profile.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftDefaults {
    /// The provider `model` was saved for: a draft on another provider doesn't take it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// None: the profile's default for the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// None: [`EFFORT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// How many seconds each try of a draft may take, set by hand: it can only shorten
    /// [`TRY_LIMIT`]. None: [`TRY_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub try_secs: Option<NonZeroU64>,
}

impl DraftDefaults {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `model` (none or blank: the profile's default) and `effort` as `profile` can save them:
    /// refused if the effort isn't one, or the profile doesn't allow either on the provider
    /// that drafts its plans.
    pub fn checked(profile: &Profile, model: Option<&str>, effort: &str) -> Result<Self> {
        check_effort(effort)?;
        let effort = effort.trim().to_ascii_lowercase();
        let model = model.map(str::trim).filter(|m| !m.is_empty());
        let provider = match provider_for(profile, None) {
            Ok(provider) => Some(provider),
            // Only a model needs a provider to be checked against.
            Err(e) if model.is_some() => return Err(e),
            Err(_) => None,
        };
        if let Some(provider) = provider {
            let choice = choice(&profile.models(), provider);
            choice.pick_effort(Some(&effort))?;
            if let Some(model) = model {
                check_name(model)?;
                choice.pick(Some(model))?;
            }
        }
        Ok(Self {
            provider: provider.filter(|_| model.is_some()),
            model: model.map(str::to_owned),
            effort: Some(effort),
            try_secs: profile.config.plan_drafting.try_secs,
        })
    }

    /// How long each try of a draft may take.
    pub(super) fn try_limit(&self) -> Duration {
        self.try_secs.map_or(TRY_LIMIT, |secs| {
            Duration::from_secs(secs.get()).min(TRY_LIMIT)
        })
    }

    /// The model a draft on `provider` that names none takes (none: the default of `choice`,
    /// the profile's settings for it). A saved one the owner no longer allows isn't used.
    pub(super) fn model_on(&self, provider: Provider, choice: &ModelChoice) -> Option<&str> {
        self.model
            .as_deref()
            .filter(|model| self.provider == Some(provider) && choice.allows(model))
    }

    /// The effort a draft that names none takes, as near as `choice` allows (none: it allows
    /// no effort known here).
    pub(super) fn effort_on(&self, choice: &ModelChoice) -> Option<String> {
        let effort = self.saved_effort();
        if choice.efforts.is_empty() {
            Some(effort.to_owned())
        } else {
            fit_effort(effort, &choice.efforts)
        }
    }

    fn saved_effort(&self) -> &str {
        self.effort
            .as_deref()
            .filter(|effort| check_effort(effort).is_ok())
            .unwrap_or(EFFORT)
    }

    /// The model (none: the profile's default) and effort that a draft of `profile` naming
    /// neither takes now; as saved while it is signed in to no provider.
    pub fn in_use(profile: &Profile) -> (Option<String>, String) {
        if let Ok(provider) = provider_for(profile, None) {
            return Self::in_use_on(profile, provider);
        }
        let saved = &profile.config.plan_drafting;
        (saved.model.clone(), saved.saved_effort().to_owned())
    }

    /// [`Self::in_use`] for a draft on `provider`.
    pub fn in_use_on(profile: &Profile, provider: Provider) -> (Option<String>, String) {
        let saved = &profile.config.plan_drafting;
        let choice = choice(&profile.models(), provider);
        (
            saved.model_on(provider, &choice).map(str::to_owned),
            saved
                .effort_on(&choice)
                .unwrap_or_else(|| saved.saved_effort().to_owned()),
        )
    }
}

/// Drafted plan `text` with `merge=owner` on each pull request step whose merge a project's or
/// a repository's setting keeps with the owner, in place of a `merge=hold`, and `delegate: off`
/// when one keeps its sign-offs. A setting that can't be read keeps both, as the rule says
/// ([`crate::owner_keeps`]). A repository that isn't known now adds neither, which would stay
/// once its peer is back: the boss reads the settings again before it merges or signs.
pub(super) fn with_owner_keeps(text: &str, available: &Available) -> String {
    let Some(profile) = &available.profile else {
        return text.to_owned();
    };
    let (peers, squads) = (&available.peers, &available.squads);
    let plan = Plan::parse_lines(text).0;
    let kept: BTreeSet<&str> = plan
        .steps
        .iter()
        .filter(|step| step.pr && !step.merge_owner)
        .filter(|step| {
            Settings::of_merge(profile, &plan, step, peers, squads)
                .of_known()
                .merges_kept()
                .is_some()
        })
        .map(|step| step.id.as_str())
        .collect();
    let sign_offs = !plan.steps.is_empty()
        && !plan.delegate_off
        && Settings::of_sign_offs(profile, &plan, &[], peers, Some(squads))
            .of_known()
            .sign_offs_kept()
            .is_some();
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    for (at, _) in tidy::blocks(&lines) {
        let line = lines[at];
        if kept.contains(line.split_whitespace().next().unwrap_or_default()) {
            out[at] = with_merge_owner(line);
        }
    }
    if sign_offs {
        let first = lines
            .iter()
            .take_while(|line| {
                let line = line.trim_start();
                line.starts_with("//") || line.starts_with("project:")
            })
            .count();
        out.insert(first, "delegate: off".to_owned());
    }
    tidy::rejoined(out.into_iter().map(Some), text)
}

/// Pull request step line `line`, which has no `merge=owner`, with it.
fn with_merge_owner(line: &str) -> String {
    let text_at = step_text_at(line);
    let (options, text) = line.split_at(text_at.unwrap_or(line.len()));
    let mut held = false;
    let words = options.split_inclusive(char::is_whitespace).map(|word| {
        if word.trim_end() == "merge=hold" {
            held = true;
            word.replace("hold", "owner")
        } else {
            word.to_owned()
        }
    });
    let options: String = words.collect();
    match (held, text_at) {
        (true, _) => format!("{options}{text}"),
        (false, Some(_)) => format!("{options}merge=owner {text}"),
        (false, None) => format!("{} merge=owner", options.trim_end()),
    }
}

/// Drafted plan `text` with check `e2e` after the other checks of each model step whose text
/// says it changes files in `ui/` or `e2e/` (#5195, [`browser_files_changed`]), where the plan
/// check still finds a connected peer for the step with it: one that shares the step's folder
/// with that check and full access there, and can run the rest of the step, on a machine and a
/// model the step may have ([`preflight_placed`]). A step keeps its fallback squad: one that
/// could take the step now without the step's own peer, but not with `e2e`
/// ([`fallback_takes`]), leaves the step as it is.
pub(super) fn with_e2e(text: &str, available: &Available) -> String {
    let plan = Plan::parse_lines(text).0;
    let changing: BTreeSet<&str> = plan
        .steps
        .iter()
        .filter(|step| browser_files_changed(step).is_some())
        .map(|step| step.id.as_str())
        .collect();
    if changing.is_empty() {
        return text.to_owned();
    }
    let add = |step: &mut Step| step.checks.push(E2E.to_owned());
    let there = takes(&plan, &changing, available, &available.peers, &add);
    let fallback_now = fallback_takes(&plan, &changing, available, &|_| {});
    let fallback_with = fallback_takes(&plan, &changing, available, &add);
    let taken: BTreeSet<&str> = plan
        .steps
        .iter()
        .filter(|step| {
            let id = step.id.as_str();
            // The plan check only warns of some peers that aren't connected, whose checks
            // aren't known.
            let connected = match &step.target {
                Target::Peer(name) => available.peers.iter().any(|peer| &peer.name == name),
                Target::Squad(_) => true,
                Target::Workiq => false,
            };
            if connected {
                let loses = fallback_now.contains(id) && !fallback_with.contains(id);
                there.contains(id) && (step.fallback.is_none() || !loses)
            } else {
                step.fallback.is_some() && fallback_with.contains(id)
            }
        })
        .map(|step| step.id.as_str())
        .collect();
    with_lines(text, &taken, |line| with_check(line, E2E))
}

/// Drafted plan `text` as `conventions` makes it, without the `e2e` the model wrote on a step
/// that could be taken without that check, but not with it (#5195): by its fallback squad
/// ([`fallback_takes`]), or by its own squad where it has no fallback. What the step needs is
/// known only once the conventions are applied, which can add checks and move it to a squad, and
/// an `e2e` they ask for stays. They apply only to a plan that parses: a step left without
/// checks loses its `attempts=` too, and has it again once they give it others.
pub(super) fn without_costly_e2e(
    text: &str,
    available: &Available,
    conventions: &dyn Fn(&str) -> String,
) -> String {
    let plan = Plan::parse_lines(text).0;
    let has_e2e = |step: &&Step| step.checks.iter().any(|check| check == E2E);
    let checked: BTreeSet<&str> = plan
        .steps
        .iter()
        .filter(has_e2e)
        .map(|step| step.id.as_str())
        .collect();
    let written = conventions(text);
    if checked.is_empty() {
        return written;
    }
    let only: BTreeSet<&str> = plan
        .steps
        .iter()
        .filter(|step| step.checks.iter().all(|check| check == E2E))
        .map(|step| step.id.as_str())
        .collect();
    let without = |ids: &BTreeSet<&str>| {
        let written = conventions(&with_lines(text, ids, |line| {
            let id = line.split_whitespace().next().unwrap_or_default();
            without_check(line, E2E, only.contains(id))
        }));
        with_attempts_of(&plan, &written)
    };
    let taken = |plan: &Plan| {
        let in_squad = |id: &&str| {
            plan.steps.iter().any(|step| {
                step.id == *id && step.fallback.is_none() && matches!(step.target, Target::Squad(_))
            })
        };
        let squads: BTreeSet<&str> = checked.iter().copied().filter(in_squad).collect();
        let mut taken = takes(plan, &squads, available, &available.peers, &|_| {});
        taken.extend(fallback_takes(plan, &checked, available, &|_| {}));
        taken
    };
    let plain = Plan::parse_lines(&without(&checked)).0;
    let with = taken(&Plan::parse_lines(&written).0);
    let mut costly = taken(&plain);
    costly.retain(|id| {
        let asked = plain
            .steps
            .iter()
            .filter(has_e2e)
            .any(|step| step.id == *id);
        !asked && !with.contains(id)
    });
    if costly.is_empty() {
        written
    } else {
        without(&costly)
    }
}

/// Plan `text` with the `attempts=` of `plan` on its steps that have checks but lost it.
fn with_attempts_of(plan: &Plan, text: &str) -> String {
    let had: BTreeMap<&str, u32> = plan
        .steps
        .iter()
        .filter_map(|step| Some((step.id.as_str(), step.attempts?)))
        .collect();
    let now = Plan::parse_lines(text).0;
    let lost: BTreeSet<&str> = now
        .steps
        .iter()
        .filter(|step| !step.checks.is_empty() && step.attempts.is_none())
        .map(|step| step.id.as_str())
        .filter(|id| had.contains_key(id))
        .collect();
    with_lines(text, &lost, |line| {
        let id = line.split_whitespace().next().unwrap_or_default();
        with_option(line, &format!("attempts={}", had[id]))
    })
}

/// The steps `ids` of `plan` that the plan check finds no error in, and one of `peers` that can
/// take, once each is as `edit` makes it.
fn takes<'a>(
    plan: &Plan,
    ids: &BTreeSet<&'a str>,
    available: &Available,
    peers: &[PeerInfo],
    edit: &dyn Fn(&mut Step),
) -> BTreeSet<&'a str> {
    let mut tried = plan.clone();
    let edited = tried.steps.iter_mut();
    edited
        .filter(|step| ids.contains(step.id.as_str()))
        .for_each(edit);
    let (problems, placed) = preflight_placed(
        &tried,
        peers,
        &available.squads,
        &available.knowledge,
        &available.skills,
        &available.recipients,
    );
    let refused: BTreeSet<String> = problems
        .into_iter()
        .filter(|problem| problem.error)
        .filter_map(|problem| problem.step)
        .collect();
    let kept = ids.iter().copied();
    kept.filter(|id| placed.contains(*id) && !refused.contains(*id))
        .collect()
}

/// The steps `ids` of `plan` that their fallback squad can take once each is as `edit` makes it.
/// A step goes there when its own peer can't run it, so that peer doesn't count, though it may
/// be in the squad too.
fn fallback_takes<'a>(
    plan: &Plan,
    ids: &BTreeSet<&'a str>,
    available: &Available,
    edit: &dyn Fn(&mut Step),
) -> BTreeSet<&'a str> {
    let mut pinned: BTreeMap<&str, BTreeSet<&'a str>> = BTreeMap::new();
    for step in &plan.steps {
        if let Target::Peer(peer) = &step.target
            && step.fallback.is_some()
            && let Some(id) = ids.get(step.id.as_str())
        {
            pinned.entry(peer).or_default().insert(*id);
        }
    }
    let mut taken = BTreeSet::new();
    for (own, ids) in pinned {
        let peers = available.peers.iter().filter(|peer| peer.name != own);
        let others: Vec<PeerInfo> = peers.cloned().collect();
        taken.extend(takes(plan, &ids, available, &others, &|step| {
            if let Some(fallback) = step.fallback.take() {
                step.target = Target::Squad(fallback.squad);
            }
            edit(step);
        }));
    }
    taken
}

/// Plan `text` with the lines of its steps `ids` as `edit` makes them.
fn with_lines(text: &str, ids: &BTreeSet<&str>, edit: impl Fn(&str) -> String) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    for (at, _) in tidy::blocks(&lines) {
        let line = lines[at];
        if ids.contains(line.split_whitespace().next().unwrap_or_default()) {
            out[at] = edit(line);
        }
    }
    tidy::rejoined(out.into_iter().map(Some), text)
}

/// Model step line `line` with `check` after the checks of its last `verify=`, or in one of its
/// own before its text.
fn with_check(line: &str, check: &str) -> String {
    let text_at = step_text_at(line);
    let (options, text) = line.split_at(text_at.unwrap_or(line.len()));
    let words: Vec<&str> = options.split_inclusive(char::is_whitespace).collect();
    if let Some(last) = words.iter().rposition(|word| word.starts_with("verify=")) {
        let checks = words[last].trim_end();
        let space = &words[last][checks.len()..];
        return format!(
            "{}{},{check}{space}{}{text}",
            words[..last].concat(),
            checks.trim_end_matches(','),
            words[last + 1..].concat()
        );
    }
    with_option(line, &format!("verify={check}"))
}

/// Step line `line` with `option` after its others.
fn with_option(line: &str, option: &str) -> String {
    match step_text_at(line) {
        Some(at) => format!("{}{option} {}", &line[..at], &line[at..]),
        None => format!("{} {option}", line.trim_end()),
    }
}

/// What the drafting model is told of check `e2e` (#5195), naming the connected peers' folders
/// that offer it and let their checks run. Empty when none does.
pub(super) fn e2e_section(available: &Available) -> String {
    let mut folders: Vec<String> = Vec::new();
    for peer in available.peers.iter() {
        for share in &peer.shares {
            let offers = share.access >= Access::Full && share.checks.iter().any(|c| c == E2E);
            let named = crate::profile::name_ok(&peer.name) && crate::profile::name_ok(&share.name);
            if offers && named {
                folders.push(format!("`@{}:{}`", peer.name, share.name));
            }
        }
    }
    if folders.is_empty() {
        return String::new();
    }
    format!(
        "## Browser tests\n\nCheck `e2e` runs a folder's browser tests on the worker, outside \
         the sandbox of the step's model, where no browser test can run. These offer it: {}. \
         Leave `e2e` out of `verify=`: Proofkin adds it after the other checks of each model \
         step whose text says it changes files in `ui/` or `e2e/`, where a peer the step can go \
         to offers it and the step's fallback squad can still take the step. So name the files \
         there that a step changes. The step's model can run the check with its `run_check` tool \
         before it finishes, and a single spec \
         where that tool takes one, so name the spec file a step adds or edits \
         (`e2e/tests/NAME.spec.mjs`), and never tell a step to run Playwright in its shell.\n\n",
        folders.join(", ")
    )
}

/// What the drafting model is told of the settings that keep merges and sign-offs with the
/// owner: that of `project`, the plan's, and those of the repositories its steps can work in,
/// which are the project's only when it is in one. Empty when none keeps anything.
pub(super) fn owner_keeps_section(project: Option<&str>, available: &Available) -> String {
    let Some(profile) = &available.profile else {
        return String::new();
    };
    let everywhere = Settings::read(profile, project, &[]);
    let (merges, sign_offs) = (everywhere.merges_kept(), everywhere.sign_offs_kept());
    let mut said = Vec::new();
    if let Some(kept) = &merges {
        said.push(format!(
            "- Put `merge=owner` on every `pr` step. {}",
            kept.why
        ));
    }
    if let Some(kept) = &sign_offs {
        said.push(format!("- Write the line `delegate: off`. {}", kept.why));
    }
    let within = project.and_then(|name| available.projects.get(name));
    let mut repos: Vec<StepRepo> = Vec::new();
    for share in available.peers.iter().flat_map(|peer| &peer.shares) {
        let Some((host, slug)) = share.repo_parts() else {
            continue;
        };
        let repo = StepRepo {
            host: Some(host.to_owned()),
            slug: slug.to_owned(),
        };
        if !repos.contains(&repo) && within.is_none_or(|project| project.rank(&repo).is_some()) {
            repos.push(repo);
        }
    }
    for repo in repos {
        let settings = Settings::read(profile, project, &[Some(repo)]);
        if merges.is_none()
            && let Some(kept) = settings.merges_kept()
        {
            said.push(format!(
                "- Put `merge=owner` on each `pr` step in this repository. {}",
                kept.why
            ));
        }
        if sign_offs.is_none()
            && let Some(kept) = settings.sign_offs_kept()
        {
            said.push(format!(
                "- Write the line `delegate: off` if a step works in this repository. {}",
                kept.why
            ));
        }
    }
    if said.is_empty() {
        return String::new();
    }
    format!(
        "## Who merges and who signs off\n\nThese settings hold even when the goal doesn't \
         mention them:\n\n{}\n\n`merge=owner` takes the place of `merge=hold`: a step has one \
         `merge=`.\n\n",
        said.join("\n")
    )
}
