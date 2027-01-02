//! Takes the overlaps a running plan's card shows off it once what they are with has ended
//! (#5226): the other plan, or the pull request, merged or closed. The boss does it as it takes
//! in the end of a plan's run or of a step; a pull request no step running here follows is heard
//! of through the repository's events, or looked at as its other parts are.

use super::*;
use crate::github_events::{Hub, Subject, Subscription};
use crate::plan::waits::{self, Ended, IssueSeen, Ships};
use crate::plan::{Overlap, RunPauses};
use crate::pulls::retry::PullRef;

/// A pull request a running plan's step followed until it merged or closed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PullOver {
    plan: u64,
    number: u64,
    /// Its repository (see [`waits::repo_key`]), if its address says.
    repo: Option<String>,
    merged: bool,
}

/// Those of the plans running here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PullsOver(BTreeSet<PullOver>);

impl PullsOver {
    pub(super) fn now(shared: &Shared) -> Self {
        let plans = step_plans(&plans_here(shared));
        let tasks = shared.tasks.lock().unwrap();
        let over = (tasks.iter()).filter_map(|t| PullOver::of(*plans.get(&t.id)?, t));
        Self(over.collect())
    }

    fn ended(&self) -> Ended {
        let in_repo = |pull: &PullOver| Some((pull.repo.clone()?, pull.number));
        Ended {
            plans: BTreeSet::new(),
            plan_pulls: self.0.iter().map(|pull| (pull.plan, pull.number)).collect(),
            pulls: self.0.iter().filter_map(in_repo).collect(),
            open: BTreeSet::new(),
            stepped: BTreeSet::new(),
        }
    }
}

impl PullOver {
    /// The one of plan `plan`'s step task `t`, if its pull request is over.
    fn of(plan: u64, t: &TaskView) -> Option<Self> {
        let pull = t.pull.as_ref()?;
        let merged = match t.card.pull.as_ref()?.state {
            plan_view::PullState::Merged => true,
            plan_view::PullState::Closed => false,
            _ => return None,
        };
        Some(Self {
            plan,
            number: pull.number,
            repo: repo_of(pull),
            merged,
        })
    }

    /// Whether `overlaps` are with it.
    fn named(&self, overlaps: &[Overlap]) -> bool {
        self.repo.is_some()
            && (overlaps.iter())
                .any(|o| o.repo == self.repo && o.pull_numbers().contains(&self.number))
    }
}

/// The repository of `pull` (see [`waits::repo_key`]), if its address says.
fn repo_of(pull: &PullRef) -> Option<String> {
    let (host, slug) = pull.repository()?;
    Some(waits::repo_key(&host, &slug))
}

fn plans_here(shared: &Shared) -> Vec<(u64, PlanControl)> {
    let plans = shared.plans.lock().unwrap();
    plans.iter().map(|(n, c)| (*n, c.clone())).collect()
}

/// The plan of each step task of `plans`.
fn step_plans(plans: &[(u64, PlanControl)]) -> BTreeMap<u64, u64> {
    let steps = |(plan, control): &(u64, PlanControl)| {
        let plan = *plan;
        let tasks: Vec<u64> = control.steps.values().copied().collect();
        tasks.into_iter().map(move |task| (task, plan))
    };
    plans.iter().flat_map(steps).collect()
}

/// Plan `plan`, whose run ended, has left the running plans: the others overlap with it no more.
pub(super) fn plan_ended(shared: &Shared, plan: u64) {
    let ended = Ended {
        plans: BTreeSet::from([plan]),
        ..Ended::default()
    };
    for (_, control) in plans_here(shared) {
        drop_ended(shared, &control, &ended);
    }
}

/// The step of task `id` has ended: if its pull request merged or closed, the other plans
/// overlap with that no more, also where they found it before its plan followed it, nor with
/// what the step alone could still change besides its plan's open pull requests.
pub(super) fn step_ended(shared: &Shared, id: u64) {
    let plans = plans_here(shared);
    let ending = (plans.iter()).find(|(_, control)| control.steps.values().any(|task| *task == id));
    let Some((plan, ending)) = ending else {
        return;
    };
    let overlapping: Vec<_> = (plans.iter())
        .map(|(_, control)| (control, control.pauses.now().overlaps))
        .filter(|(_, overlaps)| !overlaps.is_empty())
        .collect();
    if overlapping.is_empty() {
        return;
    }
    let steps: BTreeSet<u64> = ending.steps.values().copied().collect();
    let (mut known, mut just) = (BTreeSet::new(), None);
    for task in (shared.tasks.lock().unwrap().iter()).filter(|t| steps.contains(&t.id)) {
        let Some(over) = PullOver::of(*plan, task) else {
            continue;
        };
        if task.id == id {
            just = Some(over.clone());
        }
        known.insert(over);
    }
    let open = open_here(shared);
    let open_again = |pull: &PullOver| {
        (pull.repo.clone()).is_some_and(|repo| open.contains(&(repo, pull.number)))
    };
    let with_it = overlapping.into_iter().filter(|(_, overlaps)| {
        overlaps.iter().any(|o| o.plan == Some(*plan))
            || just.as_ref().is_some_and(|pull| pull.named(overlaps))
    });
    for (control, overlaps) in with_it {
        // One that closed before and that an overlap is still with was opened again.
        let over = |pull: &&PullOver| {
            pull.merged
                || just.as_ref() == Some(*pull)
                || !(pull.named(&overlaps) || open_again(pull))
        };
        let over = PullsOver(known.iter().filter(over).cloned().collect());
        let ended = Ended {
            stepped: BTreeSet::from([*plan]),
            ..over.ended()
        };
        drop_ended(shared, control, &ended);
    }
}

/// Takes off plan `plan`'s overlaps, just found, what ended while GitHub was asked about them:
/// `before` are the pull requests that were over when it was. One of those that had closed, and
/// that GitHub still said is open, was opened again; one that merged can't be.
pub(super) fn drop_ended_meanwhile(shared: &Shared, plan: u64, before: &PullsOver) {
    let Some(control) = plan_here(shared, plan) else {
        return;
    };
    let found = control.pauses.now().overlaps;
    let mut over = PullsOver::now(shared);
    over.0
        .retain(|pull| pull.merged || !(before.0.contains(pull) && pull.named(&found)));
    let ended = Ended {
        plans: ended_plans(shared, &found),
        ..over.ended()
    };
    drop_ended(shared, &control, &ended);
}

/// Takes off the overlaps plan `plan` was kept with for a restart what ended before the agent
/// started again. A pull request that closed may have been opened again since.
pub(super) fn drop_ended_since_restart(shared: &Shared, plan: u64) {
    let Some(control) = plan_here(shared, plan) else {
        return;
    };
    let mut over = PullsOver::now(shared);
    over.0.retain(|pull| pull.merged);
    let ended = Ended {
        plans: ended_plans(shared, &control.pauses.now().overlaps),
        ..over.ended()
    };
    drop_ended(shared, &control, &ended);
}

fn plan_here(shared: &Shared, plan: u64) -> Option<PlanControl> {
    shared.plans.lock().unwrap().get(&plan).cloned()
}

/// The plans `overlaps` are with that are known to have ended: one that doesn't run here and
/// that nothing says ran here may still start again after a restart.
fn ended_plans(shared: &Shared, overlaps: &[Overlap]) -> BTreeSet<u64> {
    let gone: BTreeSet<u64> = {
        let plans = shared.plans.lock().unwrap();
        let with = overlaps.iter().filter_map(|o| o.plan);
        with.filter(|n| !plans.contains_key(n)).collect()
    };
    let runs_dir = shared.info.profile.runs_dir();
    gone.into_iter()
        .filter(|n| waits::known_plan(&runs_dir, &[], &shared.ending, *n))
        .collect()
}

/// Takes what has `ended` off the overlaps of the running plan of `control` (see
/// [`waits::still_overlapping`]).
fn drop_ended(shared: &Shared, control: &PlanControl, ended: &Ended) {
    if control.pauses.now().overlaps.is_empty() {
        return;
    }
    let running = plan_runs::running_plans(shared);
    let mine = running
        .iter()
        .find(|r| r.run == control.run)
        .map(|r| r.files.clone())
        .unwrap_or_default();
    let shipping = shipping(shared, ended);
    let mut ended = ended.clone();
    ended.open.extend(open_here(shared));
    control.pauses.keep_overlaps(|overlaps| {
        waits::still_overlapping(overlaps, &ended, &mine, &running, |n| {
            shipping.get(&n).cloned().unwrap_or_default()
        })
    });
}

/// What each of the plans running here ships: its pull requests open, which aren't among those
/// that `ended`, whether a pull request step of it hasn't ended, and what its steps changed,
/// with the pull requests that take each change along.
fn shipping(shared: &Shared, ended: &Ended) -> BTreeMap<u64, Ships> {
    let here = plans_here(shared);
    let plans = step_plans(&here);
    let mut shipping: BTreeMap<u64, Ships> = BTreeMap::new();
    for (plan, control) in &here {
        let changed = control.changed.lock().unwrap();
        let changes = (changed.files.iter())
            .filter_map(|(step, files)| Some((changed.change(step)?, files.clone())));
        shipping.entry(*plan).or_default().changes = changes.collect();
    }
    let controls: BTreeMap<u64, &PlanControl> = here.iter().map(|(n, c)| (*n, c)).collect();
    for t in shared.tasks.lock().unwrap().iter() {
        let Some(plan) = plans.get(&t.id) else {
            continue;
        };
        let ships = shipping.entry(*plan).or_default();
        if t.pull_request && !t.finished() {
            ships.coming = true;
        }
        let Some(pull) = t.pull.as_ref() else {
            continue;
        };
        let pull = (repo_of(pull), pull.number);
        if let (Some(control), Some(step)) = (controls.get(plan), &t.step) {
            let mut from = crate::plan::ancestors(&control.written, step);
            from.insert(step.clone());
            let changed = control.changed.lock().unwrap();
            let taken = from.iter().filter_map(|step| changed.change(step));
            ships.takes.entry(pull.clone()).or_default().extend(taken);
        }
        let gone = matches!(&pull, (Some(repo), n) if ended.pulls.contains(&(repo.clone(), *n)));
        if !gone && PullOver::of(*plan, t).is_none() {
            ships.open.insert(pull);
        }
    }
    shipping
}

/// The pull requests that the steps running here that follow them say are open. What a step
/// that ended said last may be old.
fn open_here(shared: &Shared) -> BTreeSet<(String, u64)> {
    let tasks = shared.tasks.lock().unwrap();
    let says_open = |t: &&TaskView| {
        let seen = t.card.pull.as_ref();
        t.status == "running" && seen.is_some_and(|pull| pull.state == plan_view::PullState::Open)
    };
    (tasks.iter().filter(says_open))
        .filter_map(|t| t.pull.as_ref())
        .filter_map(|pull| Some((repo_of(pull)?, pull.number)))
        .collect()
}

/// The pull requests of `repo` that steps running here follow: how each ends is known as its
/// step ends.
fn followed_here(shared: &Shared, repo: &str) -> BTreeSet<u64> {
    let tasks = shared.tasks.lock().unwrap();
    let running = tasks.iter().filter(|t| t.status == "running");
    running
        .filter_map(|t| t.pull.as_ref())
        .filter(|pull| repo_of(pull).as_deref() == Some(repo))
        .map(|pull| pull.number)
        .collect()
}

/// Follows, until it is aborted, the pull requests no step running here does that the running
/// plan `plan_id`, `plan` held by `pauses`, overlaps with: once the peers connected name the one repository the
/// plan works in, which after a restart they may do only later.
pub(super) fn follow_outside(
    shared: &AppState,
    plan_id: u64,
    plan: &Plan,
    pauses: &RunPauses,
) -> tokio::task::JoinHandle<()> {
    const LOOK_AGAIN: Duration = Duration::from_secs(30);
    let (shared, plan, pauses) = (shared.clone(), plan.clone(), pauses.clone());
    let hub = crate::github_events::hub().clone();
    tokio::spawn(async move {
        let work_repo = || {
            let squads = shared.squads.lock().unwrap().clone();
            let peers = shared.agent.peers();
            let (host, slug) = crate::plan::work_repo(&plan, &peers, &squads)?;
            Some((host.to_owned(), slug.to_owned()))
        };
        let (host, slug) = loop {
            if let Some(repo) = work_repo() {
                break repo;
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        };
        let repo = waits::repo_key(&host, &slug);
        let read = |number| read_pull(&shared, &host, &slug, number);
        drop_outside(&shared, plan_id, &pauses, &hub, &repo, read).await;
    })
}

/// What GitHub says of pull request `number` of `slug` on `host`, with the profile's sign-in
/// there; an error when it can't be asked.
async fn read_pull(
    shared: &Shared,
    host: &str,
    slug: &str,
    number: u64,
) -> anyhow::Result<Option<IssueSeen>> {
    let creds = shared.profile_now().github()?;
    anyhow::ensure!(
        creds.host.eq_ignore_ascii_case(host),
        "not signed in to {host}"
    );
    let api = crate::tracker::GhApi::new(creds);
    let read = waits::read_issue(&api, slug, number);
    tokio::time::timeout(Duration::from_secs(20), read).await?
}

/// Takes each of `repo`'s pull requests that no step running here follows off the overlaps of
/// running plan `plan`, held by `pauses`, once `read` says it merged or closed: read as it is
/// first seen, on its events, and as often as `hub` has parts of `repo` look. Which of them a
/// step follows is looked at as often too. So is one that closed before and that an overlap
/// outlived, until it is known to have merged: once `read` says it is open again, the overlap is
/// with it again.
async fn drop_outside<F>(
    shared: &Shared,
    plan: u64,
    pauses: &RunPauses,
    hub: &Hub,
    repo: &str,
    read: impl Fn(u64) -> F,
) where
    F: Future<Output = anyhow::Result<Option<IssueSeen>>>,
{
    // Those an earlier version kept don't say that their pull requests are of `repo`.
    pauses.keep_overlaps(|overlaps| {
        let mut overlaps = overlaps.to_vec();
        for overlap in &mut overlaps {
            overlap.repo.get_or_insert_with(|| repo.to_owned());
        }
        overlaps
    });
    let mut changes = pauses.subscribe();
    let wake = Arc::new(tokio::sync::Notify::new());
    let mut followed: BTreeMap<u64, Subscription> = BTreeMap::new();
    let mut merged: BTreeSet<u64> = BTreeSet::new();
    let mut next: Option<tokio::time::Instant> = None;
    let mut look = false;
    loop {
        let overlaps = changes.borrow_and_update().overlaps.clone();
        let here = followed_here(shared, repo);
        let outside = waits::unfollowed_pulls(&overlaps, repo, &here);
        let mut outlived = waits::outlived_pulls(&overlaps, repo, &here);
        outlived.retain(|number| !merged.contains(number) && !outside.contains(number));
        followed.retain(|number, _| outside.contains(number) || outlived.contains(number));
        let names_none = |o: &Overlap| o.pull_numbers().is_empty() && o.over.is_empty();
        if overlaps.iter().all(names_none) {
            next = None;
        } else if look || next.is_none() {
            next = Some(tokio::time::Instant::now() + hub.look_every(repo, repo));
        }
        let (mut over, mut open) = (BTreeSet::new(), BTreeSet::new());
        for number in outside.iter().chain(&outlived).copied() {
            let new = !followed.contains_key(&number);
            followed.entry(number).or_insert_with(|| {
                let subject = Subject::PullRequest(number);
                hub.observe(repo, &["pull_request"], subject, wake.clone())
            });
            // GitHub may say for a moment that one that just closed is still open.
            if !look && !(new && outside.contains(&number)) {
                continue;
            }
            let seen = read(number).await;
            if waits::pull_over(&seen) {
                if matches!(&seen, Ok(Some(seen)) if seen.merged) {
                    merged.insert(number);
                }
                if outside.contains(&number) {
                    over.insert(number);
                }
            } else if outlived.contains(&number) && matches!(&seen, Ok(Some(seen)) if seen.open) {
                open.insert(number);
            }
        }
        if !over.is_empty() || !open.is_empty() {
            followed.retain(|number, _| !over.contains(number));
            if let Some(control) = plan_here(shared, plan) {
                let in_repo = |numbers: BTreeSet<u64>| {
                    (numbers.into_iter().map(|n| (repo.to_owned(), n))).collect()
                };
                let ended = Ended {
                    pulls: in_repo(over),
                    open: in_repo(open),
                    ..Ended::default()
                };
                drop_ended(shared, &control, &ended);
            }
        }
        look = tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                false
            }
            () = wake.notified(), if !followed.is_empty() => true,
            () = tokio::time::sleep_until(next.unwrap_or_else(tokio::time::Instant::now)),
                if next.is_some() => true,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan_priority::tests::{boss, plan_here, until};
    use super::*;
    use crate::github_events::GithubEvent;
    use crate::plan::waits::{OpenPull, PlanFiles};
    use crate::plan::{Wait, WaitOn};

    const REPO: &str = "github.com/acme/data";
    const SHIPS: &str = "fix @w:data Change src/x.rs\nship after fix pr @w:data\n\
                         live after ship approve @me Is it live?";

    /// Plan `id` runs here: its code step changed src/x.rs, and its step ship follows its open
    /// pull request `number` of acme/data.
    fn ships(s: &Shared, id: u64, number: u64) {
        ships_with(s, id, number, SHIPS);
    }

    /// [`ships`], for a plan written as `text`, which starts as [`SHIPS`] does.
    fn ships_with(s: &Shared, id: u64, number: u64, text: &str) {
        plan_here(s, id, text, id);
        changes(s, id, "fix", "src/x.rs");
        s.update_task(id * 10, |t| t.status = "done");
        follows(s, id * 10 + 1, "acme/data", number);
    }

    /// Step `step` of plan `id` changed `file`.
    fn changes(s: &Shared, id: u64, step: &str, file: &str) {
        let changed = s.plans.lock().unwrap()[&id].changed.clone();
        let mut changed = changed.lock().unwrap();
        let files = BTreeSet::from([file.to_owned()]);
        changed.files.insert(step.to_owned(), files);
        let commit = format!("{step}-commit");
        changed.commits.insert(step.to_owned(), commit);
    }

    /// The pull request step of task `id` follows open pull request `number` of `slug`.
    fn follows(s: &Shared, id: u64, slug: &str, number: u64) {
        s.update_task(id, |t| {
            t.status = "running";
            t.pull_request = true;
            t.pull = Some(PullRef {
                number,
                url: format!("https://github.com/{slug}/pull/{number}"),
            });
            t.card.pull = Some(plan_view::PullSeen {
                state: plan_view::PullState::Open,
                ci: None,
            });
        });
    }

    /// Plan `id`'s pull request step ends with its pull request in `state`.
    fn ends(s: &Shared, id: u64, state: plan_view::PullState) {
        pull_step_ends(s, id * 10 + 1, state);
    }

    /// The pull request step of task `id` ends with its pull request in `state`.
    fn pull_step_ends(s: &Shared, id: u64, state: plan_view::PullState) {
        s.update_task(id, |t| {
            t.status = "done";
            t.card.pull.as_mut().unwrap().state = state;
        });
        step_ended(s, id);
    }

    /// The overlaps in src/x.rs of plan 4, which changes it, with the other plans running here
    /// and the open pull requests `pulls` of acme/data, as they are found.
    fn found(s: &Shared, pulls: &[OpenPull]) -> Vec<Overlap> {
        found_for(s, PlanFiles::guessed(["src/x.rs"]), pulls)
    }

    /// [`found`], for a plan 4 that changes `mine`.
    fn found_for(s: &Shared, mine: PlanFiles, pulls: &[OpenPull]) -> Vec<Overlap> {
        let mut running = plan_runs::running_plans(s);
        running.retain(|r| r.plan != 4);
        let mut found = waits::overlaps(&mine, &[], &running, pulls, true);
        for overlap in &mut found {
            overlap.repo = Some(REPO.to_owned());
        }
        found
    }

    /// What GitHub says of pull request `number`, which is `open` or closed.
    fn seen(number: u64, open: bool) -> IssueSeen {
        IssueSeen {
            title: format!("Change {number}"),
            pull_request: true,
            open,
            merged: false,
            reason: None,
        }
    }

    fn open_pull(number: u64) -> OpenPull {
        OpenPull {
            number,
            title: format!("Change {number}"),
            files: BTreeSet::from(["src/x.rs".to_owned()]),
        }
    }

    /// What `pauses` overlaps with: each plan and pull request.
    fn with(pauses: &RunPauses) -> Vec<(Option<u64>, Option<u64>)> {
        let overlaps = pauses.now().overlaps;
        overlaps.iter().map(|o| (o.plan, o.pull)).collect()
    }

    /// Issue #5226: of a plan's overlaps, the one with a plan whose pull request closed, then
    /// the one with a plan whose pull request merged, then the one with a plan that ended, each
    /// leave it as that happens, though the first two plans still have a sign-off left. The
    /// others, its own wait, and an overlap with a plan nothing is known of stay.
    #[tokio::test]
    async fn an_overlap_goes_once_its_pull_request_closes_or_merges_or_its_plan_ends() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        ships(&s, 1, 5);
        ships(&s, 2, 6);
        plan_here(&s, 3, "edit @w:data Change src/x.rs", 3);
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        pauses.wait_for(WaitOn::new(Wait::parse("#12").unwrap()));
        pauses.set_overlaps(found(&s, &[open_pull(5), open_pull(6), open_pull(7)]));
        let mut left = vec![
            (Some(1), Some(5)),
            (Some(2), Some(6)),
            (None, Some(7)),
            (Some(3), None),
        ];
        let sorted = |mut overlaps: Vec<_>| {
            overlaps.sort();
            overlaps
        };
        assert_eq!(sorted(with(&pauses)), sorted(left.clone()));

        ends(&s, 1, plan_view::PullState::Closed);
        left.remove(0);
        assert_eq!(sorted(with(&pauses)), sorted(left.clone()));
        ends(&s, 2, plan_view::PullState::Merged);
        left.remove(0);
        assert_eq!(sorted(with(&pauses)), sorted(left.clone()));

        // Nothing says yet that plan 3 ended, as while the agent starts again.
        s.plans.lock().unwrap().remove(&3);
        drop_ended_since_restart(&s, 4);
        assert_eq!(sorted(with(&pauses)), sorted(left.clone()));
        plan_ended(&s, 3);
        assert_eq!(with(&pauses), [(None, Some(7))]);
        assert_eq!(pauses.waits().len(), 1);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: overlaps found while GitHub was asked don't bring back a pull request or a
    /// plan that ended meanwhile, but one GitHub says is open again stays, until GitHub says it
    /// closed again: no step follows it any more.
    #[tokio::test]
    async fn what_ended_while_overlaps_were_found_isnt_shown() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        ships(&s, 1, 5);
        ships(&s, 2, 6);
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        ends(&s, 1, plan_view::PullState::Closed);
        let before = PullsOver::now(&s);
        let both = found(&s, &[open_pull(5), open_pull(6)]);
        ends(&s, 2, plan_view::PullState::Closed);
        pauses.set_overlaps(both);
        drop_ended_meanwhile(&s, 4, &before);
        assert_eq!(with(&pauses), [(Some(1), Some(5))], "opened again");

        let hub = Hub::default();
        let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let reads = Arc::new(AtomicU64::new(0));
        let following = tokio::spawn({
            let (s, pauses, hub) = (s.clone(), pauses.clone(), hub.clone());
            let (open, reads) = (open.clone(), reads.clone());
            async move {
                let read = |number| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    let open = open.load(Ordering::SeqCst);
                    async move { Ok(Some(seen(number, open))) }
                };
                drop_outside(&s, 4, &pauses, &hub, REPO, read).await;
            }
        });
        until("it is read", || reads.load(Ordering::SeqCst) >= 1).await;
        assert_eq!(with(&pauses), [(Some(1), Some(5))]);
        open.store(false, Ordering::SeqCst);
        assert_eq!(hub.publish(&closed(5)), 1);
        until("it closed again", || with(&pauses).is_empty()).await;
        following.abort();

        let again = found(&s, &[open_pull(5)]);
        let ending = s.ending.mark(waits::Running {
            plan: 1,
            ..Default::default()
        });
        s.plans.lock().unwrap().remove(&1);
        pauses.set_overlaps(again);
        drop_ended_meanwhile(&s, 4, &PullsOver::now(&s));
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        drop(ending);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request that merged can't be open again: a read of GitHub from before
    /// it merged doesn't bring the overlap with it back, also once it was known to have merged.
    #[tokio::test]
    async fn a_stale_read_doesnt_bring_back_a_merged_pull_request() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        ships(&s, 1, 5);
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        let stale = found(&s, &[open_pull(5)]);
        assert_eq!(stale.len(), 1);
        ends(&s, 1, plan_view::PullState::Merged);
        let before = PullsOver::now(&s);
        pauses.set_overlaps(stale);
        drop_ended_meanwhile(&s, 4, &before);
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// GitHub's event for pull request `number` of acme/data, which closed.
    fn closed(number: u64) -> GithubEvent {
        GithubEvent {
            repo: REPO.to_owned(),
            event: "pull_request".to_owned(),
            action: Some("closed".to_owned()),
            pulls: vec![number],
            ..GithubEvent::default()
        }
    }

    /// Issue #5226: of a plan's pull requests with the same number in two repositories, the one
    /// in the other repository merging leaves the overlap with the one that is still open.
    #[tokio::test]
    async fn a_merge_in_another_repository_keeps_the_overlap_with_the_same_number() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let text = "fix @w:data Change src/x.rs\nship after fix pr @w:data\n\
                    web @w:app Change src/web.rs\nshow after web pr @w:app\n\
                    live after ship,show approve @me Is it live?";
        plan_here(&s, 1, text, 1);
        changes(&s, 1, "fix", "src/x.rs");
        s.update_task(10, |t| t.status = "done");
        s.update_task(12, |t| t.status = "done");
        follows(&s, 11, "acme/data", 5);
        follows(&s, 13, "acme/app", 5);
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        pauses.set_overlaps(found(&s, &[open_pull(5)]));
        let before = pauses.now().overlaps;
        assert_eq!(with(&pauses), [(Some(1), Some(5))]);

        pull_step_ends(&s, 13, plan_view::PullState::Merged);
        assert_eq!(pauses.now().overlaps, before);
        pull_step_ends(&s, 11, plan_view::PullState::Merged);
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: an overlap that outlives a closed pull request because another step names the
    /// file goes as that step ends, or is skipped, without changing it, though a sign-off is
    /// left. One with that pull request opened again stays.
    #[tokio::test]
    async fn an_overlap_kept_for_a_step_left_goes_as_that_step_ends() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        let docs = "docs after ship @w:data Change src/x.rs";
        for (id, how) in [(1, "done"), (2, "skipped")] {
            let pull = id + 4;
            ships_with(&s, id, pull, &format!("{SHIPS}\n{docs}"));
            pauses.set_overlaps(found(&s, &[open_pull(pull)]));
            ends(&s, id, plan_view::PullState::Closed);
            assert_eq!(
                with(&pauses),
                [(Some(id), None)],
                "docs may still change it"
            );
            let open_again = found(&s, &[open_pull(pull)]);

            s.update_task(id * 10 + 3, |t| t.status = how);
            step_ended(&s, id * 10 + 3);
            assert!(with(&pauses).is_empty(), "{how}: {:?}", with(&pauses));

            pauses.set_overlaps(open_again);
            step_ended(&s, id * 10 + 3);
            assert_eq!(with(&pauses), [(Some(id), Some(pull))], "opened again");
            s.plans.lock().unwrap().remove(&id);
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Plan `id` runs here with two pull request steps in acme/data: `ship`, which follows #5
    /// with src/x.rs, and `show`, still to open one with src/y.rs. Its step docs names src/x.rs.
    fn ships_two(s: &Shared, id: u64) {
        let text = "fix @w:data Change src/x.rs\nship after fix pr @w:data\n\
                    web @w:app Change src/y.rs\nshow after web pr @w:app\n\
                    docs after ship @w:data Change src/x.rs\n\
                    live after ship,show approve @me Is it live?";
        ships_with(s, id, 5, text);
        changes(s, id, "web", "src/y.rs");
        s.update_task(id * 10 + 2, |t| t.status = "done");
    }

    /// Issue #5226: a file an overlap keeps only for a step left goes as that step ends or is
    /// skipped, also while another pull request of the plan keeps the overlap in another file.
    #[tokio::test]
    async fn a_step_that_ends_takes_its_file_off_beside_another_open_pull_request() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs and src/y.rs", 4);
        let files = || BTreeSet::from_iter(pauses.now().overlaps[0].files.clone());
        let named = |files: &[&str]| {
            files
                .iter()
                .map(|f| (*f).to_owned())
                .collect::<BTreeSet<_>>()
        };
        let other = OpenPull {
            files: BTreeSet::from(["src/y.rs".to_owned()]),
            ..open_pull(6)
        };
        for how in ["done", "skipped"] {
            ships_two(&s, 1);
            follows(&s, 13, "acme/data", 6);
            let mine = PlanFiles::guessed(["src/x.rs", "src/y.rs"]);
            pauses.set_overlaps(found_for(&s, mine, &[open_pull(5), other.clone()]));
            pull_step_ends(&s, 11, plan_view::PullState::Closed);
            let both = named(&["src/x.rs", "src/y.rs"]);
            assert_eq!(files(), both, "docs may still change x");

            s.update_task(14, |t| t.status = how);
            step_ended(&s, 14);
            assert_eq!(files(), named(&["src/y.rs"]), "{how}");
            assert_eq!(with(&pauses), [(Some(1), Some(6))]);

            pull_step_ends(&s, 13, plan_view::PullState::Merged);
            assert!(with(&pauses).is_empty(), "{how}: {:?}", with(&pauses));
            s.plans.lock().unwrap().remove(&1);
            s.tasks.lock().unwrap().retain(|t| t.plan != Some(1));
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request that only GitHub said closed, as its step had ended before, is
    /// still known to have as the step that kept the overlap ends.
    #[tokio::test]
    async fn a_closing_only_github_told_of_counts_as_a_later_step_ends() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let text = format!("{SHIPS}\ndocs after ship @w:data Change src/x.rs");
        ships_with(&s, 1, 5, &text);
        s.update_task(11, |t| t.status = "done");
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        pauses.set_overlaps(found(&s, &[open_pull(5)]));
        let following = tokio::spawn({
            let (s, pauses) = (s.clone(), pauses.clone());
            async move {
                let read = |number| async move { Ok(Some(seen(number, false))) };
                drop_outside(&s, 4, &pauses, &Hub::default(), REPO, read).await;
            }
        });
        until("it closed", || with(&pauses) == [(Some(1), None)]).await;
        following.abort();

        s.update_task(13, |t| t.status = "done");
        step_ended(&s, 13);
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request the plan opened after the overlap was found, which may change
    /// the same file, keeps the overlap as the first one closes, until it ends too.
    #[tokio::test]
    async fn a_pull_request_opened_since_keeps_the_overlap_as_the_first_closes() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        ships_two(&s, 1);
        s.update_task(14, |t| t.status = "done");
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        pauses.set_overlaps(found(&s, &[open_pull(5)]));
        follows(&s, 13, "acme/data", 6);

        pull_step_ends(&s, 11, plan_view::PullState::Closed);
        assert_eq!(with(&pauses), [(Some(1), None)], "#6 may change it");
        assert_eq!(pauses.now().overlaps[0].files, ["src/x.rs"]);
        pull_step_ends(&s, 13, plan_view::PullState::Merged);
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a step left that commits a file again, after the pull request that changed it
    /// closed, keeps the overlap for the pull request still to come, until that one ends too.
    #[tokio::test]
    async fn a_file_changed_again_after_its_pull_request_closed_keeps_the_overlap() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let text = format!(
            "{SHIPS}\ndocs after ship @w:data Change src/x.rs\nshow after docs pr @w:data\n\
             more after show @w:data Change src/z.rs\nlast after more pr @w:data"
        );
        ships_with(&s, 1, 5, &text);
        for id in [14, 16] {
            s.update_task(id, |t| t.pull_request = true);
        }
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        pauses.set_overlaps(found(&s, &[open_pull(5)]));
        ends(&s, 1, plan_view::PullState::Closed);
        assert_eq!(with(&pauses), [(Some(1), None)], "docs may change it");

        changes(&s, 1, "docs", "src/x.rs");
        s.update_task(13, |t| t.status = "done");
        step_ended(&s, 13);
        assert_eq!(with(&pauses), [(Some(1), None)], "show is to ship it");
        assert_eq!(pauses.now().overlaps[0].files, ["src/x.rs"]);

        follows(&s, 14, "acme/data", 6);
        pull_step_ends(&s, 14, plan_view::PullState::Merged);
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request that closed and is open again, as the step that follows it or
    /// GitHub says, keeps the overlap past the end of the step that kept it meanwhile, until it
    /// closes again.
    #[tokio::test]
    async fn a_pull_request_opened_again_keeps_the_overlap_until_it_closes_again() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        let text = format!("{SHIPS}\ndocs after ship @w:data Change src/x.rs");
        let docs_ends = |id: u64| {
            s.update_task(id * 10 + 3, |t| t.status = "done");
            step_ended(&s, id * 10 + 3);
        };

        ships_with(&s, 2, 6, &text);
        pauses.set_overlaps(found(&s, &[open_pull(6)]));
        ends(&s, 2, plan_view::PullState::Closed);
        assert_eq!(with(&pauses), [(Some(2), None)]);
        follows(&s, 21, "acme/data", 6);
        docs_ends(2);
        assert_eq!(with(&pauses), [(Some(2), Some(6))], "its step follows it");
        ends(&s, 2, plan_view::PullState::Closed);
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        s.plans.lock().unwrap().remove(&2);

        ships_with(&s, 1, 5, &text);
        pauses.set_overlaps(found(&s, &[open_pull(5)]));
        ends(&s, 1, plan_view::PullState::Closed);
        assert_eq!(with(&pauses), [(Some(1), None)]);
        let hub = Hub::default();
        let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let following = tokio::spawn({
            let (s, pauses, hub, open) = (s.clone(), pauses.clone(), hub.clone(), open.clone());
            async move {
                let read = |number| {
                    let open = open.load(Ordering::SeqCst);
                    async move { Ok(Some(seen(number, open))) }
                };
                drop_outside(&s, 4, &pauses, &hub, REPO, read).await;
            }
        });
        let reopened = GithubEvent {
            action: Some("reopened".to_owned()),
            ..closed(5)
        };
        until("its events are followed", || hub.publish(&reopened) == 1).await;
        until("it is open again", || with(&pauses) == [(Some(1), Some(5))]).await;
        docs_ends(1);
        assert_eq!(
            with(&pauses),
            [(Some(1), Some(5))],
            "GitHub says it is open"
        );
        open.store(false, Ordering::SeqCst);
        assert_eq!(hub.publish(&closed(5)), 1);
        until("it closed again", || with(&pauses).is_empty()).await;
        following.abort();
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request opened after the overlap was found, whose step ended without
    /// saying how it did, is named by the overlap, which goes once GitHub says it closed.
    #[tokio::test]
    async fn a_pull_request_opened_since_goes_once_only_github_says_it_closed() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        ships_two(&s, 1);
        s.update_task(14, |t| t.status = "done");
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        pauses.set_overlaps(found(&s, &[open_pull(5)]));
        follows(&s, 13, "acme/data", 6);
        ends(&s, 1, plan_view::PullState::Closed);
        s.update_task(13, |t| t.status = "done");
        step_ended(&s, 13);
        assert_eq!(with(&pauses), [(Some(1), None)], "#6 may change it");
        assert_eq!(pauses.now().overlaps[0].opened, [6]);

        let following = tokio::spawn({
            let (s, pauses) = (s.clone(), pauses.clone());
            async move {
                let read = |number| async move { Ok(Some(seen(number, false))) };
                drop_outside(&s, 4, &pauses, &Hub::default(), REPO, read).await;
            }
        });
        until("it closed", || with(&pauses).is_empty()).await;
        following.abort();
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: an overlap found with a pull request no plan here followed yet goes as the
    /// step that follows it since says it ended, without GitHub being asked. The end of one with
    /// the same number in another repository leaves it.
    #[tokio::test]
    async fn a_pull_request_a_plan_followed_later_goes_as_its_step_ends() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        pauses.set_overlaps(found(&s, &[open_pull(5)]));
        assert_eq!(with(&pauses), [(None, Some(5))]);
        ships(&s, 1, 5);
        ships(&s, 2, 5);
        follows(&s, 21, "acme/app", 5);

        ends(&s, 2, plan_view::PullState::Merged);
        assert_eq!(with(&pauses), [(None, Some(5))]);
        ends(&s, 1, plan_view::PullState::Closed);
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request no plan here follows leaves the overlaps once GitHub's event
    /// for it comes and GitHub says it closed; one GitHub can't be asked about stays.
    #[tokio::test]
    async fn an_outside_pull_request_goes_once_github_says_it_closed() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        let files = PlanFiles::guessed(["src/x.rs"]);
        let pulls = [open_pull(7), open_pull(8)];
        pauses.set_overlaps(waits::overlaps(&files, &[], &[], &pulls, true));
        let hub = Hub::default();
        let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let reads = Arc::new(AtomicU64::new(0));
        let following = tokio::spawn({
            let (s, pauses, hub) = (s.clone(), pauses.clone(), hub.clone());
            let (open, reads) = (open.clone(), reads.clone());
            async move {
                let read = |number| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    let open = open.load(Ordering::SeqCst);
                    async move {
                        anyhow::ensure!(number == 7, "GitHub can't be asked");
                        Ok(Some(seen(number, open)))
                    }
                };
                drop_outside(&s, 4, &pauses, &hub, REPO, read).await;
            }
        });
        until("both are read", || reads.load(Ordering::SeqCst) >= 2).await;
        assert_eq!(with(&pauses).len(), 2);

        open.store(false, Ordering::SeqCst);
        assert_eq!(hub.publish(&closed(7)), 1);
        until("the closed one is gone", || with(&pauses).len() == 1).await;
        assert_eq!(with(&pauses), [(None, Some(8))]);
        following.abort();
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }
}
