//! Where the steps of Fix main first's plans run while work is kept off the boss's machine
//! (`proofkin machine work off`, #3938). The drafter may name this machine's agents, and a step
//! that names a peer runs there whatever that setting says. So each step a model runs that names
//! one goes to its folder's squad instead, placed as squad steps are, never on this machine; its
//! pull request step goes with it, as it opens the branch that step made. Only a step that no
//! other member can run stays on this machine, on an agent named in the plan, as a squad step
//! would wait there for good; the plan's description then says why it runs here.
//!
//! And what its plans don't wait for (#4938): other plans, pull requests and overlapping work,
//! which main failing holds back anyway (see [`unheld`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::agent::PeerInfo;
use crate::check_history::CheckHistory;
use crate::plan::conventions::Linked;
use crate::plan::{
    MAX_ABOUT, NamedIssue, Pin, Plan, Recipients, SquadStore, Step, Target, Wait, ancestors,
    choose_peer, continuation_after, off_machine, pr_branch_sources, preflight,
    pull_request_refusal, squad_of, step_text_at, with_agent,
};
use crate::profile::Profile;
use crate::skills::Skills;
use crate::trust::TrustStore;

/// The most reasons the plan's description gives for the steps that run on this machine.
const MAX_REASONS: usize = 6;

/// Who may run the plans' steps, as the boss knows it now.
#[derive(Debug, Clone, Default)]
pub struct Members {
    /// Whether work is kept off the boss's machine (see [`crate::Agent::work_off`]).
    pub work_off: bool,
    /// The ID of the boss's machine, if it reports one.
    pub machine: Option<String>,
    /// The connected peers.
    pub peers: Vec<PeerInfo>,
    pub squads: SquadStore,
    /// The boss's allowlist.
    pub trust: TrustStore,
}

/// What a plan of Fix main first would have waited for (see [`unheld`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LeftOut {
    Plan(u64),
    Pull(NamedIssue),
    /// Whatever work changes the same files (`wait: overlapping`).
    Overlapping,
}

impl std::fmt::Display for LeftOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plan(plan) => write!(f, "plan {plan}"),
            Self::Pull(pull) => write!(f, "pull request {pull}"),
            Self::Overlapping => write!(f, "overlapping work"),
        }
    }
}

/// A drafted plan that waits for no plan, pull request or overlapping work, and what it no
/// longer waits for, each once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unheld {
    pub(crate) text: String,
    pub(crate) left_out: Vec<LeftOut>,
    /// Whose the bare numbers it still waits for are (see [`Unheld::name_in`]).
    bare: Option<String>,
}

/// Drafted plan `text` without what would hold the fix behind other work (#4938): its `wait:`
/// lines for another plan, a pull request (`is_pull` tells one from an issue) or overlapping
/// work, and the same named in a step's `after`, which takes only the plan's own steps. Its other
/// waits, such as one for a release's issue, its steps' own order and what its steps are told
/// stay. It reads the draft by line, as one with `wait: overlapping` or such an `after` doesn't
/// parse.
pub(crate) fn unheld(text: &str, mut is_pull: impl FnMut(&NamedIssue) -> bool) -> Unheld {
    let lines: Vec<&str> = text.lines().collect();
    let next = |at: usize| {
        if step_id(lines[at]).is_some() || lines[at].trim_start().starts_with("about:") {
            continuation_after(&lines, at).1
        } else {
            at + 1
        }
    };
    let mut steps = BTreeSet::new();
    let mut at = 0;
    while at < lines.len() {
        steps.extend(step_id(lines[at]));
        at = next(at);
    }
    let mut left_out = Vec::new();
    let mut leaves_out = |entry: &str| {
        let Some(found) = held_by(entry, &mut is_pull) else {
            return false;
        };
        if !left_out.contains(&found) {
            left_out.push(found);
        }
        true
    };
    let mut out: Vec<String> = Vec::new();
    at = 0;
    while at < lines.len() {
        let line = lines[at];
        if let Some(rest) = line.trim_start().strip_prefix("wait:") {
            out.extend(wait_lines(line, rest, &mut leaves_out));
        } else if step_id(line).is_some() {
            out.push(own_steps_only(line, &steps, &mut leaves_out));
        } else {
            out.push(line.to_owned());
        }
        let end = next(at);
        out.extend(lines[at + 1..end].iter().map(|line| (*line).to_owned()));
        at = end;
    }
    let text = if left_out.is_empty() {
        text.to_owned()
    } else {
        joined(&out, text)
    };
    Unheld {
        text,
        left_out,
        bare: None,
    }
}

/// The issues and pull requests drafted plan `text` waits for, which only GitHub tells apart.
pub(super) fn waited_for(text: &str) -> Vec<NamedIssue> {
    let mut named = Vec::new();
    unheld(text, |issue| {
        if !named.contains(issue) {
            named.push(issue.clone());
        }
        false
    });
    named
}

impl Unheld {
    /// The plan as Fix main first starts it: with no wait left, it says `wait: off`, as the plan
    /// conventions would make even an urgent plan wait for overlapping work at its start (#2577);
    /// and its description, which its card shows, names what was left out, cut at its end when
    /// it is too long for both.
    pub(crate) fn starting(&self) -> String {
        let (plan, errors) = Plan::parse_lines(&self.text);
        let text = if errors.is_empty() && plan.waits.is_empty() && !plan.wait_off {
            headed(&self.text, "wait: off")
        } else {
            self.text.clone()
        };
        let Some(note) = self.note() else {
            return text;
        };
        let noted = described(&with_room_for(&text, &note, ""), &note);
        // One whose description can't take it even so stays as drafted.
        if Plan::parse_lines(&noted).1.len() > errors.len() {
            return text;
        }
        noted
    }

    /// Names what was written as a bare number, left out or still waited for, as `repo`'s: the
    /// issue and the card that name them are another repository's. The plan's own lines stay, as
    /// they are read in its tracker.
    pub(super) fn name_in(&mut self, repo: &str) {
        for left in &mut self.left_out {
            if let LeftOut::Pull(pull) = left {
                *pull = qualified(pull, repo);
            }
        }
        self.bare = Some(repo.to_owned());
    }

    /// What the plan's card and its issue say was left out: none when nothing was.
    pub(super) fn note(&self) -> Option<String> {
        if self.left_out.is_empty() {
            return None;
        }
        let names: Vec<String> = self.left_out.iter().map(ToString::to_string).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut note = format!(
            "Fix main first starts this plan without waiting for {}.",
            listed(&names)
        );
        let kept = Plan::parse_lines(&self.text).0.waits;
        if !kept.is_empty() {
            let kept: Vec<String> = kept
                .iter()
                .map(|wait| match (wait, &self.bare) {
                    (Wait::Issue(issue), Some(repo)) => qualified(issue, repo).to_string(),
                    _ => wait.to_string(),
                })
                .collect();
            let kept: Vec<&str> = kept.iter().map(String::as_str).collect();
            note += &format!(" It still waits for {}.", listed(&kept));
        }
        Some(note)
    }
}

/// `issue`, as `repo`'s when it is a bare number.
fn qualified(issue: &NamedIssue, repo: &str) -> NamedIssue {
    match issue {
        NamedIssue::Local(number) => NamedIssue::Qualified {
            repo: repo.to_owned(),
            number: *number,
        },
        NamedIssue::Qualified { .. } | NamedIssue::Hosted { .. } => issue.clone(),
    }
}

/// The step plan line `line` starts, if it starts one.
fn step_id(line: &str) -> Option<&str> {
    let first = line.split_whitespace().next()?;
    crate::profile::name_ok(first).then_some(first)
}

/// What `entry`, of a `wait:` line or a step's `after`, would hold the fix behind; none for
/// anything else. An `after` names a plan in one word, as `plan-187`.
fn held_by(entry: &str, is_pull: &mut dyn FnMut(&NamedIssue) -> bool) -> Option<LeftOut> {
    if entry.eq_ignore_ascii_case("overlapping") {
        return Some(LeftOut::Overlapping);
    }
    // As it is first: the owner of `planet/app#4925` only starts as a plan does.
    let wait = Wait::parse(entry).ok().or_else(|| {
        let word = entry.get(..4)?;
        if !word.eq_ignore_ascii_case("plan") {
            return None;
        }
        let number = entry[4..].trim_start_matches(['-', '_', ':', '#']);
        Wait::parse(&format!("plan {number}")).ok()
    });
    match wait? {
        Wait::Plan(plan) => Some(LeftOut::Plan(plan)),
        Wait::Issue(issue) => is_pull(&issue).then_some(LeftOut::Pull(issue)),
    }
}

/// `wait:` line `line`, whose value is `rest`, without the entries `leaves_out` takes: as it was
/// when it takes none, else a line for each entry left of it, as a line takes only one.
fn wait_lines(line: &str, rest: &str, leaves_out: &mut dyn FnMut(&str) -> bool) -> Vec<String> {
    let entries: Vec<&str> = rest.split(',').map(str::trim).collect();
    let kept: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|entry| !leaves_out(entry))
        .collect();
    if kept.len() == entries.len() {
        return vec![line.to_owned()];
    }
    let indent = &line[..line.len() - line.trim_start().len()];
    kept.iter()
        .filter(|entry| !entry.is_empty())
        .map(|entry| format!("{indent}wait: {entry}"))
        .collect()
}

/// Step line `line` without the entries of its `after` that `leaves_out` takes, none of them one
/// of the plan's own `steps`, nor in its `apply=`, which takes only steps of its `after`. With
/// none left, either goes. On a line that doesn't read as a step, where its options end isn't
/// known, so each `apply=` stays and the plan is refused with its words as drafted.
fn own_steps_only(
    line: &str,
    steps: &BTreeSet<&str>,
    leaves_out: &mut dyn FnMut(&str) -> bool,
) -> String {
    let mut words: Vec<(usize, &str)> = Vec::new();
    for word in line.split_whitespace() {
        let from = words.last().map_or(0, |(at, last)| at + last.len());
        words.push((from + line[from..].find(word).unwrap_or(0), word));
    }
    let [_, (after, "after"), (list, entries), options @ ..] = words.as_slice() else {
        return line.to_owned();
    };
    let gone: Vec<&str> = entries
        .split(',')
        .filter(|entry| !steps.contains(entry) && leaves_out(entry))
        .collect();
    if gone.is_empty() {
        return line.to_owned();
    }
    let without = |option: &str, list: &str| {
        let kept: Vec<&str> = list
            .split(',')
            .filter(|entry| !entry.is_empty() && !gone.contains(entry))
            .collect();
        if kept.is_empty() {
            String::new()
        } else {
            format!("{option}{}", kept.join(","))
        }
    };
    let mut changes = vec![(*after, list + entries.len(), without("after ", entries))];
    // With a word after it, so a line whose task is all on the lines under it has an end too.
    let task = step_text_at(&format!("{line} x")).unwrap_or(0);
    for (at, word) in options.iter().take_while(|(at, _)| *at < task) {
        if let Some(applied) = word.strip_prefix("apply=") {
            changes.push((*at, at + word.len(), without("apply=", applied)));
        }
    }
    let mut written = line.to_owned();
    for (from, mut to, new) in changes.into_iter().rev() {
        if new.is_empty() {
            to = line.len() - line[to..].trim_start().len();
        }
        written.replace_range(from..to, &new);
    }
    written
}

/// Drafted plan `text` with its steps placed off the boss's machine, or on it with why in its
/// description, while work is kept off it (see the module docs); as drafted otherwise. A
/// description too long for that as well is cut, but for `left_out`, what it says at its end was
/// left out (see [`Unheld::note`]), if anything. None when the plan can't be rewritten so.
pub(super) fn place(
    text: &str,
    left_out: &str,
    members: &Members,
    profile: &Profile,
) -> Option<String> {
    let (elsewhere, here): (Vec<&PeerInfo>, Vec<&PeerInfo>) = members
        .peers
        .iter()
        .partition(|peer| off_machine(peer, members.machine.as_deref()));
    if !members.work_off || here.is_empty() {
        return Some(text.to_owned());
    }
    let drafted = Plan::parse(text).ok()?;
    // Each pull request step, with the step whose branch it opens.
    let pulls: Vec<(&Step, &Step)> = drafted
        .steps
        .iter()
        .filter(|step| step.pr)
        .filter_map(|pr| match pr_branch_sources(&drafted, pr).as_slice() {
            [source] => Some((pr, *source)),
            _ => None,
        })
        .collect();
    let is_here = |target: &Target| matches!(target, Target::Peer(name) if here.iter().any(|p| &p.name == name));
    let moved = moved(&drafted, &pulls, members, profile, is_here);

    let skills = profile.skills();
    let unable = unable_elsewhere(&moved, &elsewhere, &pulls, members, profile, &skills);
    let mut kept: BTreeMap<&str, String> = BTreeMap::new();
    let mut reasons: Vec<String> = Vec::new();
    let mut steps: Vec<(&Step, &Step)> = drafted
        .steps
        .iter()
        .zip(&moved.steps)
        .filter(|(was, _)| was.runs_model())
        .collect();
    // Each after the steps it runs after, wherever its line is, as who did the work decides who
    // reviews it: a step has more steps before it than any of those has.
    steps.sort_by_cached_key(|(was, _)| ancestors(&drafted, &was.id).len());
    for (was, now) in steps {
        let pull = pulls.iter().find(|(_, source)| source.id == was.id);
        let pull = pull.map(|(pr, _)| *pr);
        let why = match &now.target {
            Target::Peer(_) if is_here(&now.target) => {
                vec![format!("pin=own keeps {} on its peer", was.id)]
            }
            Target::Squad(squad) if unable.contains(&now.id) => {
                why_not(now, pull, squad, &elsewhere, &members.squads)
            }
            _ => continue,
        };
        let peer = match &was.target {
            Target::Peer(name) => Some(name.clone()),
            _ => {
                let maker = was.apply.first().and_then(|id| kept.get(id.as_str()));
                let step = as_run(was, &drafted, &skills);
                on_this_machine(&step, pull, &here, maker, &members.squads)
            }
        };
        // With no agent here that can run it either, it waits for a member of its squad.
        let Some(peer) = peer else { continue };
        kept.insert(&was.id, peer);
        for reason in why {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
    }

    let targets: BTreeMap<&str, Target> = drafted
        .steps
        .iter()
        .zip(&moved.steps)
        .map(|(was, now)| {
            let source = pulls.iter().find(|(pr, _)| pr.id == was.id);
            let made_by = source.map_or(was.id.as_str(), |(_, source)| source.id.as_str());
            let target = match kept.get(made_by) {
                Some(peer) => Target::Peer(peer.clone()),
                None => now.target.clone(),
            };
            (was.id.as_str(), target)
        })
        .collect();
    let mut placed = retargeted(text, &drafted, &targets, &kept);
    if !kept.is_empty() {
        let with_them: Vec<&str> = pulls
            .iter()
            .filter(|(_, source)| kept.contains_key(source.id.as_str()))
            .map(|(pr, _)| pr.id.as_str())
            .collect();
        let note = note(&drafted, &kept, &with_them, &reasons);
        placed = described(&with_room_for(&placed, &note, left_out), &note);
    }
    let as_placed = Plan::parse(&placed).ok()?;
    let same = as_placed.steps.len() == drafted.steps.len()
        && as_placed
            .steps
            .iter()
            .all(|step| targets.get(step.id.as_str()) == Some(&step.target));
    same.then_some(placed)
}

/// `drafted` with each step a model runs on an agent of this machine (`is_here`) on a squad: its
/// `or #squad`, else that of the pull request step that opens its branch, else its folder's (see
/// [`squad_of`]). A `pin=own` step stays, as it may run on no other peer. A pull request step
/// there goes to the squad of the step whose branch it opens.
fn moved(
    drafted: &Plan,
    pulls: &[(&Step, &Step)],
    members: &Members,
    profile: &Profile,
    is_here: impl Fn(&Target) -> bool,
) -> Plan {
    let conventions = Linked::of_plan(profile, drafted);
    let mut moved = drafted.clone();
    for step in &mut moved.steps {
        if !step.runs_model() || step.pin.own || !is_here(&step.target) {
            continue;
        }
        let opened_on = pulls
            .iter()
            .find(|(_, source)| source.id == step.id)
            .and_then(|(pr, _)| match &pr.target {
                Target::Squad(squad) => Some(squad.clone()),
                _ => None,
            });
        let fallback = step.fallback.take().map(|fallback| fallback.squad);
        let squad = fallback.or(opened_on).unwrap_or_else(|| {
            let named = conventions.squad_of(step, &members.peers, &members.squads);
            squad_of(drafted, step, named)
        });
        step.target = Target::Squad(squad);
        step.pin = Pin::default();
    }
    for (pr, source) in pulls.iter().filter(|(pr, _)| is_here(&pr.target)) {
        let made_on = moved.steps.iter().find(|step| step.id == source.id);
        let Some(target @ Target::Squad(_)) = made_on.map(|step| step.target.clone()) else {
            continue;
        };
        if let Some(step) = moved.steps.iter_mut().find(|step| step.id == pr.id) {
            step.target = target;
        }
    }
    moved
}

/// `step` as `plan` runs it: with the plan's model, effort and context window, and its agent's
/// model, skills and MCP servers. As it is if its agent doesn't exist: the plan can't start then.
fn as_run(step: &Step, plan: &Plan, skills: &Skills) -> Step {
    with_agent(step, plan, skills).unwrap_or_else(|_| step.clone())
}

/// The squad steps of `plan` that no member `elsewhere` can run, as the plan check and placement
/// tell with those members only. One paused or on standby can't; one that is only busy can,
/// later. A step whose branch no member there can open as a pull request is one of them.
fn unable_elsewhere(
    plan: &Plan,
    elsewhere: &[&PeerInfo],
    pulls: &[(&Step, &Step)],
    members: &Members,
    profile: &Profile,
    skills: &Skills,
) -> BTreeSet<String> {
    let free: Vec<PeerInfo> = elsewhere
        .iter()
        .filter(|peer| peer.pause().is_none())
        .map(|peer| PeerInfo {
            load: None,
            ..(*peer).clone()
        })
        .collect();
    let recipients = Recipients::with_trust(members.trust.clone(), profile);
    let refused: BTreeSet<String> = preflight(
        plan,
        &free,
        &members.squads,
        &profile.knowledge(),
        skills,
        &recipients,
    )
    .into_iter()
    .filter(|problem| problem.error)
    .filter_map(|problem| problem.step)
    .collect();
    let mut unable: BTreeSet<String> = plan
        .steps
        .iter()
        .filter(|step| matches!(step.target, Target::Squad(_)))
        .filter(|step| {
            let none = CheckHistory::default();
            let step = as_run(step, plan, skills);
            refused.contains(&step.id)
                || choose_peer(&step, &free, &members.squads, &HashMap::new(), None, &none).is_err()
        })
        .map(|step| step.id.clone())
        .collect();
    for (pr, source) in pulls {
        if unable.contains(&pr.id) {
            unable.insert(source.id.clone());
        }
    }
    unable
}

/// The agent of this machine (`here`) that runs squad step `step` when no member elsewhere can:
/// one of its squad, which can open its branch as `pull` too, and for a review not the one that
/// did the work (`maker`) when another can. While none has room for it (a full queue, an hourly
/// limit), one that can run it later: it waits there.
fn on_this_machine(
    step: &Step,
    pull: Option<&Step>,
    here: &[&PeerInfo],
    maker: Option<&String>,
    squads: &SquadStore,
) -> Option<String> {
    let able: Vec<PeerInfo> = here
        .iter()
        .filter(|peer| pull.is_none_or(|pr| opens(peer, pr)))
        .map(|peer| (*peer).clone())
        .collect();
    let maker = maker.filter(|_| step.is_review()).map(String::as_str);
    let none = CheckHistory::default();
    let choose = |peers: &[PeerInfo]| {
        choose_peer(step, peers, squads, &HashMap::new(), maker, &none)
            .ok()
            .map(|choice| choice.peer.name)
    };
    choose(&able).or_else(|| {
        let mut free = able.clone();
        for peer in &mut free {
            peer.load = None;
        }
        choose(&free)
    })
}

fn opens(peer: &PeerInfo, pr: &Step) -> bool {
    pull_request_refusal(peer, pr.share.as_deref().unwrap_or_default()).is_none()
}

/// Why no member of #`squad` `elsewhere` can run `step`, whose branch `pull` opens. In the
/// boss's own words, with nothing else a peer says of itself: a plan's description may go to
/// its tracker.
fn why_not(
    step: &Step,
    pull: Option<&Step>,
    squad: &str,
    elsewhere: &[&PeerInfo],
    squads: &SquadStore,
) -> Vec<String> {
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    let member = |peer: &&&PeerInfo| {
        squads.is_any(squad)
            || squads
                .get(squad)
                .is_some_and(|squad| squad.members.contains(&peer.name))
    };
    let why = |peer: &&PeerInfo| {
        let name = &peer.name;
        if peer.pause().is_some() {
            return format!("{name} is paused or on standby");
        }
        if !peer.capabilities.contains(&step.provider) {
            return format!("{name} doesn't serve {}", step.provider);
        }
        let Some(share) = peer.shares.iter().find(|share| share.name == folder) else {
            return format!("{name} doesn't share folder {folder}");
        };
        let lacks =
            |check: &&String| !crate::spec::is_built_in(check) && !share.checks.contains(*check);
        if let Some(check) = step.checks.iter().find(lacks) {
            return format!("{name} has no check {check} in folder {folder}");
        }
        if pull.is_some_and(|pr| !opens(peer, pr)) {
            return format!("{name} doesn't take pull request steps in folder {folder}");
        }
        format!(
            "{name} can't run {} with the access, model and version it has",
            step.id
        )
    };
    let reasons: Vec<String> = elsewhere.iter().filter(member).map(why).collect();
    if reasons.is_empty() {
        return vec![format!(
            "no member of #{squad} on another machine is connected"
        )];
    }
    reasons
}

/// What the plan's description says of the steps `kept` on this machine, each on its agent, and
/// of the pull request steps that go `with_them`.
fn note(
    plan: &Plan,
    kept: &BTreeMap<&str, String>,
    with_them: &[&str],
    reasons: &[String],
) -> String {
    let steps: Vec<&str> = plan
        .steps
        .iter()
        .map(|step| step.id.as_str())
        .filter(|id| kept.contains_key(id))
        .collect();
    let agents: BTreeSet<&str> = kept.values().map(String::as_str).collect();
    let agents: Vec<&str> = agents.into_iter().collect();
    let (run, them) = match steps.len() {
        1 => ("runs", "it"),
        _ => ("run", "them"),
    };
    let mut why = reasons[..reasons.len().min(MAX_REASONS)].join("; ");
    if reasons.len() > MAX_REASONS {
        why += &format!("; and {} more", reasons.len() - MAX_REASONS);
    }
    let mut note = format!(
        "Work is kept off this machine, but {} {run} on it ({}), because no other member can run \
         {them}: {why}.",
        listed(&steps),
        listed(&agents)
    );
    if !with_them.is_empty() {
        note += &format!(
            " The branch is made here, so {} {} here too.",
            listed(with_them),
            if with_them.len() == 1 { "runs" } else { "run" }
        );
    }
    note
}

/// "find, fix and review".
fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Plan `text`, which parses as `drafted`, with each step whose target `targets` changes on its
/// new one. A step `kept` on its own agent loses its `or #squad`, where it would wait for good,
/// as its squad's other members can't run it. It then moves only as any pinned step does: when
/// its agent stays away, to a member that can run it (#1943).
fn retargeted(
    text: &str,
    drafted: &Plan,
    targets: &BTreeMap<&str, Target>,
    kept: &BTreeMap<&str, String>,
) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        if line.is_empty() || line.starts_with("//") {
            n += 1;
            continue;
        }
        let id = line.split_whitespace().next().unwrap_or_default();
        let step = drafted.steps.iter().find(|step| step.id == id);
        if let Some(step) = step
            && let Some(target) = targets.get(id)
            && (*target != step.target || (step.fallback.is_some() && kept.contains_key(id)))
        {
            out[n] = on(lines[n], target, *target == step.target);
        }
        n = continuation_after(&lines, n).1;
    }
    joined(&out, text)
}

/// Step line `line` with who runs it changed to `target`, in the same folder, without the
/// options that only a step pinned to a peer takes: `or #squad` and, unless it `stays` on its
/// peer, `pin=` and `move-after=`.
fn on(line: &str, target: &Target, stays: bool) -> String {
    let (options, prompt) = line.split_at(step_text_at(line).unwrap_or(line.len()));
    let mut words = options.split_whitespace().peekable();
    let mut written: Vec<String> = Vec::new();
    let mut placed = false;
    while let Some(word) = words.next() {
        if !placed && word.starts_with(['@', '#']) {
            placed = true;
            let folder = word.find(':').map_or("", |at| &word[at..]);
            written.push(format!("{target}{folder}"));
            let mut next = words.clone();
            if next.next() == Some("or") && next.next().is_some_and(|w| w.starts_with('#')) {
                words = next;
            }
        } else if stays || !(word.starts_with("pin=") || word.starts_with("move-after=")) {
            written.push(word.to_owned());
        }
    }
    if !prompt.is_empty() {
        written.push(prompt.to_owned());
    }
    let indent = &line[..line.len() - line.trim_start().len()];
    format!("{indent}{}", written.join(" "))
}

/// Plan `text` with `note` at the end of its description (`about:`), or as its description,
/// after its first comment lines, when it has none.
fn described(text: &str, note: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    let indent = |line: &str| line[..line.len() - line.trim_start().len()].to_owned();
    let Some((n, next)) = about_lines(&lines) else {
        return headed(text, &format!("about: {note}"));
    };
    let under = lines[n + 1..next]
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| indent(line))
        .min_by_key(String::len);
    let pad = under.unwrap_or_else(|| format!("{}  ", indent(lines[n])));
    out.splice(next..next, [String::new(), format!("{pad}{note}")]);
    joined(&out, text)
}

/// Where the description (`about:`) of the plan of `lines` starts, and the line after it.
fn about_lines(lines: &[&str]) -> Option<(usize, usize)> {
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        if line.is_empty() || line.starts_with("//") {
            n += 1;
            continue;
        }
        let next = continuation_after(lines, n).1;
        if line.starts_with("about:") {
            return Some((n, next));
        }
        n = next;
    }
    None
}

/// Plan `text` with the end of its description cut, and `…` there, when [`described`] would take
/// it over the longest one with `note`. An earlier note at its end, `kept`, stays whole after the
/// cut.
fn with_room_for(text: &str, note: &str, kept: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let about = Plan::parse_lines(text).0.about;
    let (Some(about), Some((n, next))) = (about, about_lines(&lines)) else {
        return text.to_owned();
    };
    let kept = format!("\n\n{kept}");
    let (about, kept) = match about.strip_suffix(&kept) {
        Some(before) => (before, kept.as_str()),
        None => (about.as_str(), ""),
    };
    // The note goes under an empty line.
    let room = MAX_ABOUT.saturating_sub(kept.chars().count() + note.chars().count() + 2);
    if about.chars().count() <= room {
        return text.to_owned();
    }
    let cut: String = about.chars().take(room.saturating_sub(1)).collect();
    let cut = format!("{}…{kept}", cut.trim_end());
    let pad = &lines[n][..lines[n].len() - lines[n].trim_start().len()];
    let mut written = cut.lines();
    let mut about = vec![format!(
        "{pad}about: {}",
        written.next().unwrap_or_default()
    )];
    about.extend(written.map(|line| match line {
        "" => String::new(),
        line => format!("{pad}  {line}"),
    }));
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    out.splice(n..next, about);
    joined(&out, text)
}

/// Plan `text` with header line `header` after its first comment lines.
fn headed(text: &str, header: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    let at = lines
        .iter()
        .take_while(|line| line.trim_start().starts_with("//"))
        .count();
    let pad = lines[at..]
        .iter()
        .find(|line| !line.trim().is_empty())
        .map_or("", |line| &line[..line.len() - line.trim_start().len()]);
    out.insert(at, format!("{pad}{header}"));
    joined(&out, text)
}

fn joined(lines: &[String], text: &str) -> String {
    let mut written = lines.join("\n");
    if text.ends_with('\n') {
        written.push('\n');
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #4925 and acme/app#5001 are pull requests, every other number an issue.
    fn is_pull(issue: &NamedIssue) -> bool {
        [4925, 5001].contains(&issue.number())
    }

    /// Issue #4938: each way a draft would hold the fix behind other work is left out and named,
    /// each genuine wait, step order and word of a task stays, and what is left parses. Filtering
    /// that again changes nothing.
    #[test]
    fn only_waits_for_plans_pull_requests_and_overlapping_work_are_left_out() {
        let step = "fix @w:app Fix it\n";
        let after = |list: &str| format!("find @w:app Look\nfix after {list} @w:app Fix it\n");
        let fix = format!("find @w:app Look\n{step}");
        for (drafted, kept, left_out) in [
            // Left out.
            (format!("wait: plan 5353\n{step}"), step.into(), "plan 5353"),
            (
                format!("wait: #4925\n{step}"),
                step.into(),
                "pull request #4925",
            ),
            (
                format!("wait: acme/app#5001\n{step}"),
                step.into(),
                "pull request acme/app#5001",
            ),
            (
                format!("wait: overlapping\n{step}"),
                step.into(),
                "overlapping work",
            ),
            (after("plan-5353"), fix.clone(), "plan 5353"),
            (after("#4925"), fix.clone(), "pull request #4925"),
            (
                after("acme/app#5001"),
                fix.clone(),
                "pull request acme/app#5001",
            ),
            (after("overlapping"), fix.clone(), "overlapping work"),
            // An owner whose name starts as a plan's does.
            (
                format!("wait: planet/app#4925\n{step}"),
                step.into(),
                "pull request planet/app#4925",
            ),
            (
                after("planet/app#4925"),
                fix.clone(),
                "pull request planet/app#4925",
            ),
            // Lists of both.
            (
                after("plan-5353,find,#4925"),
                after("find"),
                "plan 5353, pull request #4925",
            ),
            (
                format!("find @w:app Look\nfix after find,#4925 @w:app apply=#4925,find {step}"),
                format!("find @w:app Look\nfix after find @w:app apply=find {step}"),
                "pull request #4925",
            ),
            (
                format!("find @w:app Look\nfix after #4925 @w:app apply=#4925 timeout=1h {step}"),
                format!("find @w:app Look\nfix @w:app timeout=1h {step}"),
                "pull request #4925",
            ),
            (
                format!("wait: #4800, plan 5353, #4801\n{step}"),
                format!("wait: #4800\nwait: #4801\n{step}"),
                "plan 5353",
            ),
            (
                format!("wait: plan 1\nwait: #4800\n  wait: PLAN 1\nwait: #4925\n{step}"),
                format!("wait: #4800\n{step}"),
                "plan 1, pull request #4925",
            ),
            // Kept.
            (
                format!("wait: #4800\n{step}"),
                format!("wait: #4800\n{step}"),
                "",
            ),
            (
                format!("wait: off\n{step}"),
                format!("wait: off\n{step}"),
                "",
            ),
            (after("find"), after("find"), ""),
            (
                "plan-7 @w:app Look\nfix after plan-7 @w:app Fix it\n".into(),
                "plan-7 @w:app Look\nfix after plan-7 @w:app Fix it\n".into(),
                "",
            ),
            (
                "// wait: plan 1\nabout: Fix it.\n  wait: plan 2\nfix @w:app Go after #4925\n  \
                 wait: plan 3\n  then after plan-4 stop, apply=#4925"
                    .into(),
                "// wait: plan 1\nabout: Fix it.\n  wait: plan 2\nfix @w:app Go after #4925\n  \
                 wait: plan 3\n  then after plan-4 stop, apply=#4925"
                    .into(),
                "",
            ),
        ] {
            let unheld = unheld(&drafted, is_pull);
            assert_eq!(unheld.text, kept, "{drafted}");
            let named: Vec<String> = unheld.left_out.iter().map(ToString::to_string).collect();
            assert_eq!(named.join(", "), left_out, "{drafted}");
            if let Err(e) = Plan::parse(&kept) {
                panic!("{e:#}\n{kept}");
            }
            let again = super::unheld(&kept, is_pull);
            assert_eq!((again.text, again.left_out), (kept, vec![]), "{drafted}");
        }
    }

    /// An `after` that names no step, plan or pull request is the draft's mistake: it stays, so
    /// the plan is refused rather than started in an order nobody asked for.
    #[test]
    fn an_unknown_step_in_after_is_not_taken_for_other_work() {
        for entry in ["fnid", "planning", "plan-x", "#4800"] {
            let drafted = format!("find @w:app Look\nfix after {entry} @w:app Fix it");
            let unheld = unheld(&drafted, is_pull);
            assert_eq!((unheld.text, unheld.left_out), (drafted.clone(), vec![]));
            assert!(Plan::parse(&drafted).is_err(), "{drafted}");
        }
    }

    /// On a line the parser doesn't take as a step, here a pull request step with `apply=`, what
    /// looks like an option may be its title's: each stays, and the plan is refused. On one it
    /// takes, the title's stays and the option's goes, also with its task on the lines under it.
    #[test]
    fn a_title_keeps_the_words_that_look_like_an_option() {
        let plan = |ship: &str| format!("fix @w:app Fix it\n{ship}");
        for (drafted, kept, parses) in [
            (
                "ship after fix,#4925 pr @w:app apply=#4925 Title apply=#4925",
                "ship after fix pr @w:app apply=#4925 Title apply=#4925",
                false,
            ),
            (
                "ship after fix,#4925 @w:app apply=fix,#4925 Title apply=#4925",
                "ship after fix @w:app apply=fix Title apply=#4925",
                true,
            ),
            (
                "ship after fix,#4925 @w:app apply=fix,#4925\n  Title apply=#4925",
                "ship after fix @w:app apply=fix\n  Title apply=#4925",
                true,
            ),
        ] {
            let unheld = unheld(&plan(drafted), is_pull);
            assert_eq!(unheld.text, plan(kept));
            assert_eq!(Plan::parse(&unheld.text).is_ok(), parses, "{kept}");
        }
    }

    /// A description as long as one may be is cut at its end, so the card still names what was
    /// left out; one with just enough room stays whole.
    #[test]
    fn the_longest_description_still_says_what_was_left_out() {
        let note = "Fix main first starts this plan without waiting for plan 5353.";
        let room = MAX_ABOUT - note.chars().count() - 2;
        for (chars, whole) in [(MAX_ABOUT, false), (room + 1, false), (room, true)] {
            let words = "x".repeat(chars - "Why é.\n\n".chars().count());
            let drafted =
                format!("// Drafted\nabout: Why é.\n\n  {words}\nwait: plan 5353\na @w:app x\n");
            let about = Plan::parse_lines(&drafted).0.about.unwrap();
            assert_eq!(about.chars().count(), chars);
            let text = unheld(&drafted, is_pull).starting();
            let plan = Plan::parse(&text).unwrap();
            let said = plan.about.unwrap();
            let before = said.strip_suffix(&format!("\n\n{note}")).unwrap();
            assert!(before.starts_with("Why é.\n\nxx"), "{before}");
            assert_eq!(before == about, whole, "{chars}");
            assert_eq!(before.ends_with('…'), !whole, "{chars}");
            assert_eq!(plan.steps.len(), 1);
            assert!(plan.wait_off);
            assert_eq!(unheld(&text, is_pull).starting(), text, "once");
        }
    }

    /// A plan with no wait left starts with `wait: off`, so the conventions add it none; one with
    /// a wait left keeps that. Its description names what was left out, in the words the issue's
    /// comment has, after what it said.
    #[test]
    fn a_plan_starts_saying_what_it_does_not_wait_for() {
        let starting = |drafted: &str| {
            let unheld = unheld(drafted, is_pull);
            let text = unheld.starting();
            assert_eq!(super::unheld(&text, is_pull).starting(), text, "once");
            (Plan::parse(&text).unwrap(), unheld.note())
        };
        let (plan, note) = starting("// Drafted\nabout: Fix main.\nwait: plan 5353\na @w:app x\n");
        let said = "Fix main first starts this plan without waiting for plan 5353.";
        assert_eq!(note.as_deref(), Some(said));
        assert_eq!(plan.about.unwrap(), format!("Fix main.\n\n{said}"));
        assert!(plan.wait_off);

        let (plan, note) = starting("wait: #4800\nwait: #4925\nwait: overlapping\na @w:app x\n");
        let said = "Fix main first starts this plan without waiting for pull request #4925 and \
                    overlapping work. It still waits for #4800.";
        assert_eq!(note.as_deref(), Some(said));
        assert_eq!(plan.about.as_deref(), Some(said));
        assert!(!plan.wait_off);
        assert_eq!(plan.waits, [Wait::parse("#4800").unwrap()]);

        // Tracked in another repository than the issue's, a bare number is that one's.
        let drafted = "wait: #4925\nwait: #4800\nwait: acme/app#7\na @w:app x\n";
        let mut elsewhere = unheld(drafted, is_pull);
        elsewhere.name_in("acme/plans");
        let said = "Fix main first starts this plan without waiting for pull request \
                    acme/plans#4925. It still waits for acme/plans#4800 and acme/app#7.";
        assert_eq!(elsewhere.note().as_deref(), Some(said));
        let plan = Plan::parse(&elsewhere.starting()).unwrap();
        assert_eq!(plan.about.as_deref(), Some(said));
        // Its line stays, as the plan's tracker is where it is read.
        assert_eq!(plan.waits[0], Wait::parse("#4800").unwrap());

        let (plan, note) = starting("a @w:app x\n");
        assert_eq!((plan.about, note), (None, None));
        assert!(plan.wait_off);
    }
}
