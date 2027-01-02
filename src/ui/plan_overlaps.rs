//! Takes the overlaps a running plan's card shows off it once what they are with has ended
//! (#5226): the other plan, or the pull request, merged or closed. The boss does it as it takes
//! in the end of a plan's run or of a pull request step; a pull request no plan here follows is
//! heard of through the repository's events, or looked at as its other parts are.

use super::*;
use crate::github_events::{Hub, Subject, Subscription};
use crate::plan::waits::{self, Ended, IssueSeen};
use crate::plan::{Overlap, RunPauses};

/// A pull request a running plan's step followed until it merged or closed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PullOver {
    plan: u64,
    number: u64,
    /// The `owner/name` of its repository, in lowercase, if its address says.
    repo: Option<String>,
    merged: bool,
}

/// Those of the plans running here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PullsOver(BTreeSet<PullOver>);

impl PullsOver {
    pub(super) fn now(shared: &Shared) -> Self {
        let plans = plans_here(shared);
        let tasks = shared.tasks.lock().unwrap();
        let steps = plans
            .iter()
            .flat_map(|(plan, control)| control.steps.values().map(|task| (*plan, *task)));
        let over = steps.filter_map(|(plan, id)| {
            let task = tasks.iter().find(|t| t.id == id)?;
            PullOver::of(plan, task)
        });
        Self(over.collect())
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
        let repo = pull.repository().map(|(_, slug)| slug.to_lowercase());
        Some(Self {
            plan,
            number: pull.number,
            repo,
            merged,
        })
    }
}

fn plans_here(shared: &Shared) -> Vec<(u64, PlanControl)> {
    let plans = shared.plans.lock().unwrap();
    plans.iter().map(|(n, c)| (*n, c.clone())).collect()
}

/// Plan `plan`, whose run ended, has left the running plans: the others overlap with it no more.
pub(super) fn plan_ended(shared: &Shared, plan: u64) {
    drop_from_all(shared, &BTreeSet::from([plan]), &PullsOver::default());
}

/// The step of task `id` has ended: if its pull request merged or closed, the other plans
/// overlap with that no more.
pub(super) fn pull_ended(shared: &Shared, id: u64) {
    let over = {
        let tasks = shared.tasks.lock().unwrap();
        let task = tasks.iter().find(|t| t.id == id);
        task.and_then(|t| PullOver::of(t.plan?, t))
    };
    if let Some(over) = over {
        let over = PullsOver(BTreeSet::from([over]));
        drop_from_all(shared, &BTreeSet::new(), &over);
    }
}

/// Takes off plan `plan`'s overlaps, just found, what ended while GitHub was asked about them:
/// `before` are the pull requests that were over when it was. One of those GitHub still said is
/// open was opened again.
pub(super) fn drop_ended_meanwhile(shared: &Shared, plan: u64, before: &PullsOver) {
    let Some(control) = plan_here(shared, plan) else {
        return;
    };
    let found = control.pauses.now().overlaps;
    let open = |over: &PullOver| {
        before.0.contains(over)
            && found
                .iter()
                .any(|o| o.pull == Some(over.number) || o.pulls.contains(&over.number))
    };
    let mut over = PullsOver::now(shared);
    over.0.retain(|pull| !open(pull));
    drop_ended(shared, &control, &ended_plans(shared, &found), &over);
}

/// Takes off the overlaps plan `plan` was kept with for a restart what ended before the agent
/// started again. A pull request that closed may have been opened again since.
pub(super) fn drop_ended_since_restart(shared: &Shared, plan: u64) {
    let Some(control) = plan_here(shared, plan) else {
        return;
    };
    let mut over = PullsOver::now(shared);
    over.0.retain(|pull| pull.merged);
    let plans = ended_plans(shared, &control.pauses.now().overlaps);
    drop_ended(shared, &control, &plans, &over);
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

fn drop_from_all(shared: &Shared, plans: &BTreeSet<u64>, over: &PullsOver) {
    for (_, control) in plans_here(shared) {
        drop_ended(shared, &control, plans, over);
    }
}

/// Takes what has ended, the plans `plans` and the pull requests `over`, off the overlaps of the
/// running plan of `control` (see [`waits::still_overlapping`]).
fn drop_ended(shared: &Shared, control: &PlanControl, plans: &BTreeSet<u64>, over: &PullsOver) {
    if control.pauses.now().overlaps.is_empty() {
        return;
    }
    let repo = control.repo.as_ref().map(|repo| repo.to_lowercase());
    let here = |pull: &&PullOver| repo.is_some() && pull.repo == repo;
    let ended = Ended {
        plans: plans.clone(),
        plan_pulls: over.0.iter().map(|pull| (pull.plan, pull.number)).collect(),
        pulls: over.0.iter().filter(here).map(|pull| pull.number).collect(),
    };
    let running = plan_runs::running_plans(shared);
    let mine = running
        .iter()
        .find(|r| r.run == control.run)
        .map(|r| r.files.clone())
        .unwrap_or_default();
    let shipping = shipping(shared);
    control.pauses.keep_overlaps(|overlaps| {
        waits::still_overlapping(overlaps, &ended, &mine, &running, |n| shipping.contains(&n))
    });
}

/// The plans running here with a pull request open, or a pull request step that hasn't ended.
fn shipping(shared: &Shared) -> BTreeSet<u64> {
    let plans = plans_here(shared);
    let tasks = shared.tasks.lock().unwrap();
    let ships = |id: &u64| {
        tasks.iter().find(|t| t.id == *id).is_some_and(|t| {
            (t.pull_request && !t.finished())
                || (t.pull.is_some() && PullOver::of(t.plan.unwrap_or_default(), t).is_none())
        })
    };
    plans
        .iter()
        .filter(|(_, control)| control.steps.values().any(ships))
        .map(|(plan, _)| *plan)
        .collect()
}

/// Follows, until it is aborted, the pull requests no plan here does that the running plan
/// `plan`, held by `pauses`, overlaps with: once the peers connected name the one repository the
/// plan works in, which after a restart they may do only later.
pub(super) fn follow_outside(
    shared: &AppState,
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
        let repo = format!("{host}/{slug}");
        let read = |number| read_pull(&shared, &host, &slug, number);
        drop_outside(&pauses, &hub, &repo, read).await;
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

/// Takes each of `repo`'s pull requests that no plan here follows off the overlaps of `pauses`
/// once `read` says it merged or closed: read as it is first seen, on its events, and as often
/// as `hub` has parts of `repo` look.
async fn drop_outside<F>(pauses: &RunPauses, hub: &Hub, repo: &str, read: impl Fn(u64) -> F)
where
    F: Future<Output = anyhow::Result<Option<IssueSeen>>>,
{
    let mut changes = pauses.subscribe();
    let wake = Arc::new(tokio::sync::Notify::new());
    let mut followed: BTreeMap<u64, Subscription> = BTreeMap::new();
    let mut next = tokio::time::Instant::now();
    let mut look = false;
    loop {
        let outside = waits::outside_pulls(&changes.borrow_and_update().overlaps);
        followed.retain(|number, _| outside.contains(number));
        if look || followed.is_empty() {
            next = tokio::time::Instant::now() + hub.look_every(repo, repo);
        }
        let mut over = BTreeSet::new();
        for number in outside {
            let new = !followed.contains_key(&number);
            followed.entry(number).or_insert_with(|| {
                let subject = Subject::PullRequest(number);
                hub.observe(repo, &["pull_request"], subject, wake.clone())
            });
            if (new || look) && waits::pull_over(&read(number).await) {
                over.insert(number);
            }
        }
        if !over.is_empty() {
            followed.retain(|number, _| !over.contains(number));
            let ended = Ended {
                pulls: over,
                ..Ended::default()
            };
            pauses.keep_overlaps(|overlaps| {
                waits::still_overlapping(overlaps, &ended, &Default::default(), &[], |_| true)
            });
        }
        look = tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                false
            }
            () = wake.notified(), if !followed.is_empty() => true,
            () = tokio::time::sleep_until(next), if !followed.is_empty() => true,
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

    const SHIPS: &str = "fix @w:data Change src/x.rs\nship after fix pr @w:data\n\
                         live after ship approve @me Is it live?";

    /// Plan `id` runs here: its code step changed src/x.rs, and its step ship follows its open
    /// pull request `number` of acme/data.
    fn ships(s: &Shared, id: u64, number: u64) {
        plan_here(s, id, SHIPS, id);
        let changed = s.plans.lock().unwrap()[&id].changed.clone();
        let files = BTreeSet::from(["src/x.rs".to_owned()]);
        changed.lock().unwrap().insert("fix".to_owned(), files);
        s.update_task(id * 10, |t| t.status = "done");
        s.update_task(id * 10 + 1, |t| {
            t.status = "running";
            t.pull_request = true;
            t.pull = Some(crate::pulls::retry::PullRef {
                number,
                url: format!("https://github.com/acme/data/pull/{number}"),
            });
            t.card.pull = Some(plan_view::PullSeen {
                state: plan_view::PullState::Open,
                ci: None,
            });
        });
    }

    /// Plan `id`'s pull request step ends with its pull request in `state`.
    fn ends(s: &Shared, id: u64, state: plan_view::PullState) {
        s.update_task(id * 10 + 1, |t| {
            t.status = "done";
            t.card.pull.as_mut().unwrap().state = state;
        });
        pull_ended(s, id * 10 + 1);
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
        s.plans.lock().unwrap().get_mut(&4).unwrap().repo = Some("acme/data".to_owned());
        pauses.wait_for(WaitOn::new(Wait::parse("#12").unwrap()));
        let mut running = plan_runs::running_plans(&s);
        running.retain(|r| r.plan != 4);
        let found = waits::overlaps(
            &PlanFiles::guessed(["src/x.rs"]),
            &[],
            &running,
            &[open_pull(5), open_pull(6), open_pull(7)],
            true,
        );
        pauses.set_overlaps(found);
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
    /// plan that ended meanwhile, but one GitHub says is open again stays.
    #[tokio::test]
    async fn what_ended_while_overlaps_were_found_isnt_shown() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        ships(&s, 1, 5);
        ships(&s, 2, 6);
        let (pauses, _, _) = plan_here(&s, 4, "tidy @w:data Change src/x.rs", 4);
        let find = |pulls: &[OpenPull]| {
            let mut running = plan_runs::running_plans(&s);
            running.retain(|r| r.plan != 4);
            waits::overlaps(
                &PlanFiles::guessed(["src/x.rs"]),
                &[],
                &running,
                pulls,
                true,
            )
        };
        ends(&s, 1, plan_view::PullState::Closed);
        let before = PullsOver::now(&s);
        let found = find(&[open_pull(5), open_pull(6)]);
        ends(&s, 2, plan_view::PullState::Closed);
        pauses.set_overlaps(found);
        drop_ended_meanwhile(&s, 4, &before);
        assert_eq!(with(&pauses), [(Some(1), Some(5))], "opened again");

        let found = find(&[open_pull(5)]);
        let ending = s.ending.mark(waits::Running {
            plan: 1,
            ..Default::default()
        });
        s.plans.lock().unwrap().remove(&1);
        pauses.set_overlaps(found);
        drop_ended_meanwhile(&s, 4, &PullsOver::now(&s));
        assert!(with(&pauses).is_empty(), "{:?}", with(&pauses));
        drop(ending);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request no plan here follows leaves the overlaps once GitHub's event
    /// for it comes and GitHub says it closed; one GitHub can't be asked about stays.
    #[tokio::test]
    async fn an_outside_pull_request_goes_once_github_says_it_closed() {
        let pauses = RunPauses::new(Default::default());
        let files = PlanFiles::guessed(["src/x.rs"]);
        let pulls = [open_pull(7), open_pull(8)];
        pauses.set_overlaps(waits::overlaps(&files, &[], &[], &pulls, true));
        let hub = Hub::default();
        let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let reads = Arc::new(AtomicU64::new(0));
        let following = tokio::spawn({
            let (pauses, hub) = (pauses.clone(), hub.clone());
            let (open, reads) = (open.clone(), reads.clone());
            async move {
                let read = |number| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    let open = open.load(Ordering::SeqCst);
                    async move {
                        anyhow::ensure!(number == 7, "GitHub can't be asked");
                        Ok(Some(IssueSeen {
                            title: "Change 7".to_owned(),
                            pull_request: true,
                            open,
                            merged: false,
                            reason: None,
                        }))
                    }
                };
                drop_outside(&pauses, &hub, "github.com/acme/data", read).await;
            }
        });
        until("both are read", || reads.load(Ordering::SeqCst) >= 2).await;
        assert_eq!(with(&pauses).len(), 2);

        open.store(false, Ordering::SeqCst);
        let woken = hub.publish(&GithubEvent {
            repo: "github.com/acme/data".to_owned(),
            event: "pull_request".to_owned(),
            action: Some("closed".to_owned()),
            pulls: vec![7],
            ..GithubEvent::default()
        });
        assert_eq!(woken, 1);
        until("the closed one is gone", || with(&pauses).len() == 1).await;
        assert_eq!(with(&pauses), [(None, Some(8))]);
        following.abort();
    }
}
