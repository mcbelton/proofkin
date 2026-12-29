//! Where the steps of Fix main first's plans run while work is kept off the boss's machine
//! (`proofkin machine work off`, #3938). The drafter may name this machine's agents, and a step
//! that names a peer runs there whatever that setting says. So each step a model runs that names
//! one goes to its folder's squad instead, placed as squad steps are, never on this machine; its
//! pull request step goes with it, as it opens the branch that step made. Only a step that no
//! other member can run stays on this machine, on an agent named in the plan, as a squad step
//! would wait there for good; the plan's description then says why it runs here.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::agent::PeerInfo;
use crate::check_history::CheckHistory;
use crate::plan::conventions::Linked;
use crate::plan::{
    Pin, Plan, Recipients, SquadStore, Step, Target, ancestors, choose_peer, continuation_after,
    off_machine, pr_branch_sources, preflight, pull_request_refusal, squad_of, step_text_at,
    with_agent,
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

/// Drafted plan `text` with its steps placed off the boss's machine, or on it with why in its
/// description, while work is kept off it (see the module docs); as drafted otherwise. None when
/// the plan can't be rewritten so.
pub(super) fn place(text: &str, members: &Members, profile: &Profile) -> Option<String> {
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
        placed = described(&placed, &note(&drafted, &kept, &with_them, &reasons));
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
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        if line.is_empty() || line.starts_with("//") {
            n += 1;
            continue;
        }
        let next = continuation_after(&lines, n).1;
        if line.starts_with("about:") {
            let under = lines[n + 1..next]
                .iter()
                .filter(|line| !line.trim().is_empty())
                .map(|line| indent(line))
                .min_by_key(String::len);
            let pad = under.unwrap_or_else(|| format!("{}  ", indent(lines[n])));
            out.splice(next..next, [String::new(), format!("{pad}{note}")]);
            return joined(&out, text);
        }
        n = next;
    }
    let at = lines
        .iter()
        .take_while(|line| line.trim_start().starts_with("//"))
        .count();
    let pad = lines[at..]
        .iter()
        .find(|line| !line.trim().is_empty())
        .map_or_else(String::new, |line| indent(line));
    out.insert(at, format!("{pad}about: {note}"));
    joined(&out, text)
}

fn joined(lines: &[String], text: &str) -> String {
    let mut written = lines.join("\n");
    if text.ends_with('\n') {
        written.push('\n');
    }
    written
}
