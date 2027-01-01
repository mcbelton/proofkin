//! The lead tools that keep what the boss runs going (#1814), which the session keeping watch
//! needs for what it finds: `move_step` moves a step that hasn't started (waiting, or queued on
//! a busy peer) to another peer or squad, as Move to… does; `pause_step` and `resume_step`
//! pause and resume a step; `rerun_check` re-runs a failed or cancelled check of a pull request
//! a plan of this agent opened, once per check and head commit; `close_issue` closes an issue
//! whose work merged, as completed, with a comment naming the pull requests.
//!
//! Each is a change (see [`super::changes`]): unless the session lets the lead act on its own,
//! it asks the owner first. Once made, it is in the activity and the audit, naming the session,
//! and on the list of what the session keeping watch did.

use super::github::CheckRun;
use super::*;
use crate::plan::Target;
use crate::store::{FileLock, write_atomic_private};

/// The tools, in the order the lead's tools list them.
pub(super) const TOOLS: [&str; 5] = [
    "move_step",
    "pause_step",
    "resume_step",
    "rerun_check",
    "close_issue",
];
/// The most pull requests `close_issue` names.
const MAX_PULLS: usize = 20;
/// The most characters of `close_issue`'s note.
const MAX_NOTE: usize = 2_000;
/// The most characters of a check's name.
const MAX_CHECK: usize = 200;
/// The most re-runs the lead remembers (see [`claim_rerun`]); the oldest go first.
const MAX_RERUNS: usize = 500;

/// A change one of these tools makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Upkeep {
    /// A step of a plan running here that hasn't started, moved to `to`, for `why`.
    Move {
        plan: u64,
        step: String,
        to: Target,
        why: Option<String>,
    },
    /// A step of a plan running here paused, or with `resume`, resumed.
    Pause {
        plan: u64,
        step: String,
        resume: bool,
    },
    /// Check `check` of pull request `number` of `repo` (none: the session's folder's) re-run
    /// on the pull request's head.
    Rerun {
        repo: Option<String>,
        number: u64,
        check: String,
    },
    /// Issue `number` of `repo` (none: the tracker's) closed as completed, its work merged in
    /// `pulls`, with `note`: how its Done when is met.
    Close {
        repo: Option<String>,
        number: u64,
        pulls: Vec<PullNamed>,
        note: Option<String>,
    },
}

/// A pull request `close_issue` names: of `repo`, a linked repository, with its host if it names
/// one (none: the session's folder's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PullNamed {
    repo: Option<String>,
    number: u64,
}

impl PullNamed {
    /// `12`, `"#12"`, `"owner/name#12"` or `"host/owner/name#12"`.
    fn parse(given: &Value) -> Option<Self> {
        if let Some(number) = number_value(given) {
            return Some(Self { repo: None, number });
        }
        let (repo, number) = given.as_str()?.trim().split_once('#')?;
        let number = number.parse().ok().filter(|n| *n > 0)?;
        crate::plan::valid_tracker_repo(repo).then(|| Self {
            repo: Some(repo.to_owned()),
            number,
        })
    }

    fn named(&self) -> String {
        format!(
            "{}#{}",
            self.repo.as_deref().unwrap_or_default(),
            self.number
        )
    }
}

/// An optional text argument, trimmed; refused when it is given but isn't text.
pub(super) fn optional(args: &Value, name: &str) -> Result<Option<String>> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.trim())
            .filter(|t| !t.is_empty())
            .map(str::to_owned)),
        Some(other) => bail!("give the {name} as text, not {other}"),
    }
}

/// The `plan` and `step` arguments: a plan (running here, for these tools), and one of its
/// steps.
pub(super) fn step_args(args: &Value) -> Result<(u64, String)> {
    let plan = args
        .get("plan")
        .and_then(number_value)
        .context("give the plan's id, as in {\"plan\": 12}")?;
    Ok((plan, text_arg(args, "step")?))
}

impl Upkeep {
    /// Upkeep tool `tool`'s call with `args`, refused when they don't fit.
    pub(super) fn parse(tool: &str, args: &Value) -> Result<Self> {
        match tool {
            "move_step" => {
                let (plan, step) = step_args(args)?;
                let to = crate::plan::parse_move_target(&text_arg(args, "to")?)?;
                Ok(Self::Move {
                    plan,
                    step,
                    to,
                    why: optional(args, "why")?,
                })
            }
            "pause_step" | "resume_step" => {
                let (plan, step) = step_args(args)?;
                Ok(Self::Pause {
                    plan,
                    step,
                    resume: tool == "resume_step",
                })
            }
            "rerun_check" => {
                let check = text_arg(args, "check")?;
                if check.chars().count() > MAX_CHECK {
                    bail!("the check's name has more than {MAX_CHECK} characters");
                }
                Ok(Self::Rerun {
                    repo: repo_arg(args)?.map(str::to_owned),
                    number: number_arg(args)?,
                    check,
                })
            }
            "close_issue" => {
                let given = args
                    .get("pull_requests")
                    .and_then(Value::as_array)
                    .context(
                        "give pull_requests: a list of the pull requests its work merged in",
                    )?;
                let pulls = given
                    .iter()
                    .map(|pull| {
                        PullNamed::parse(pull).with_context(|| {
                            format!(
                                "give each pull request as 12, #12, owner/name#12 or \
                                 host/owner/name#12, not {pull}"
                            )
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                if pulls.is_empty() || pulls.len() > MAX_PULLS {
                    bail!("give from 1 to {MAX_PULLS} pull requests its work merged in");
                }
                let note = optional(args, "note")?;
                if note.as_ref().is_some_and(|n| n.chars().count() > MAX_NOTE) {
                    bail!("the note has more than {MAX_NOTE} characters: make it shorter");
                }
                Ok(Self::Close {
                    repo: github::issue_repo_arg(args)?.map(str::to_owned),
                    number: number_arg(args)?,
                    pulls,
                    note,
                })
            }
            other => bail!("{other} isn't a tool that keeps what runs going"),
        }
    }

    /// Its tool's name.
    pub(super) fn tool(&self) -> &'static str {
        match self {
            Self::Move { .. } => "move_step",
            Self::Pause { resume: false, .. } => "pause_step",
            Self::Pause { resume: true, .. } => "resume_step",
            Self::Rerun { .. } => "rerun_check",
            Self::Close { .. } => "close_issue",
        }
    }

    /// What it does, in plain words, after "I'd like to".
    pub(super) fn summary(&self) -> String {
        match self {
            Self::Move {
                plan,
                step,
                to,
                why,
            } => {
                let why = why.as_deref().map(|why| format!(" ({why})"));
                format!(
                    "move step {step} of plan {plan} to {to}{}",
                    why.unwrap_or_default()
                )
            }
            Self::Pause { plan, step, resume } => format!(
                "{} step {step} of plan {plan}",
                if *resume { "resume" } else { "pause" }
            ),
            Self::Rerun {
                repo,
                number,
                check,
            } => format!(
                "re-run check `{check}` of pull request {}#{number}",
                repo.as_deref().unwrap_or_default()
            ),
            Self::Close {
                repo,
                number,
                pulls,
                ..
            } => {
                let pulls: Vec<String> = pulls.iter().map(PullNamed::named).collect();
                format!(
                    "close issue {}#{number} as completed, its work merged in {}",
                    repo.as_deref().unwrap_or_default(),
                    after::names(&pulls)
                )
            }
        }
    }

    /// The peers it acts on: the one its step is on now, and for a move, where the step goes; a
    /// step resumed before it was given to a peer goes where its plan sends it (a squad's
    /// members, any of whom may be another person's).
    pub(super) fn peers(&self, s: &Shared) -> Vec<Target> {
        let (plan, step) = match self {
            Self::Move { plan, step, .. } | Self::Pause { plan, step, .. } => (*plan, step),
            Self::Rerun { .. } | Self::Close { .. } => return Vec::new(),
        };
        let on = step_peer(s, plan, step);
        let resumed = matches!(self, Self::Pause { resume: true, .. });
        let mut peers: Vec<Target> = match on {
            Some(peer) => vec![Target::Peer(peer)],
            None if resumed => step_goes(s, plan, step).into_iter().collect(),
            None => Vec::new(),
        };
        if let Self::Move { to, .. } = self {
            peers.push(to.clone());
        }
        peers
    }

    /// Refuses it before the owner is asked when it couldn't be made now (see [`carry_out`]).
    pub(super) async fn check(&self, s: &Shared, origin: &Origin) -> Result<()> {
        match self {
            Self::Move { plan, step, .. } => {
                match crate::ui::plan_controls::unstarted_refusal(s, *plan, step) {
                    Some(refused) => Err(refusal(refused)),
                    None => Ok(()),
                }
            }
            Self::Pause { plan, step, resume } => match pause_refusal(s, *plan, step, *resume) {
                Some(why) => bail!("{why}"),
                None => Ok(()),
            },
            Self::Rerun {
                repo,
                number,
                check,
            } => {
                let profile = s.profile_now();
                let run = s
                    .develop
                    .github()
                    .check_run(&profile, &origin.folder, repo.as_deref(), *number, check)
                    .await?;
                rerunnable(&profile, &run).map(drop)
            }
            Self::Close {
                repo,
                number,
                pulls,
                note,
            } => closing(s, origin, repo.as_deref(), *number, pulls, note.as_deref())
                .await
                .map(drop),
        }
    }
}

/// What a plan control's refusal says.
pub(super) fn refusal((_, Json(body)): ApiError) -> anyhow::Error {
    anyhow!("{}", body["error"].as_str().unwrap_or("it was refused"))
}

/// The peer step `step` of plan `plan` running here is on now, if it was given to one.
fn step_peer(s: &Shared, plan: u64, step: &str) -> Option<String> {
    let task = *s.plans.lock().unwrap().get(&plan)?.steps.get(step)?;
    let tasks = s.tasks.lock().unwrap();
    let target = &tasks.iter().find(|t| t.id == task)?.target;
    crate::ui::plan_controls::target_peer(target).map(str::to_owned)
}

/// Where step `step` of plan `plan` running here goes: where it was moved, else its target.
fn step_goes(s: &Shared, plan: u64, step: &str) -> Option<Target> {
    let plans = s.plans.lock().unwrap();
    let control = plans.get(&plan)?;
    if let Some(to) = control.moves.now().get(step) {
        return Some(to.clone());
    }
    let defined = control.plan.steps.iter().find(|st| st.id == step)?;
    Some(defined.target.clone())
}

/// Why step `step` of plan `plan` can't be paused (or, with `resume`, resumed) now, as Pause
/// step would refuse it, if it can't.
fn pause_refusal(s: &Shared, plan: u64, step: &str, resume: bool) -> Option<String> {
    let (task, paused) = {
        let plans = s.plans.lock().unwrap();
        let Some(control) = plans.get(&plan) else {
            return Some(format!("plan {plan} isn't running here"));
        };
        let Some(task) = control.steps.get(step).copied() else {
            return Some(format!("plan {plan} has no step {step}"));
        };
        (task, control.pauses.step_paused(step))
    };
    if resume {
        return (!paused).then(|| format!("step {step} isn't paused"));
    }
    if paused {
        return Some(format!("step {step} is already paused"));
    }
    let ended = s
        .tasks
        .lock()
        .unwrap()
        .iter()
        .any(|t| t.id == task && t.finished_ms.is_some());
    ended.then(|| format!("step {step} has already ended"))
}

/// Makes `upkeep` for session `origin`: the plan it is about (for the audit), and what was
/// done. A step is moved and paused in the session's name.
pub(super) async fn carry_out(
    s: &Arc<Shared>,
    origin: &Origin,
    upkeep: &Upkeep,
) -> (Option<u64>, Result<Done>) {
    match upkeep {
        Upkeep::Move {
            plan,
            step,
            to,
            why,
        } => {
            let moved = crate::ui::plan_controls::move_unstarted_step(
                s,
                *plan,
                step,
                to,
                why.as_deref(),
                &origin.by(),
            );
            let done = moved.map_err(refusal).map(|message| Done {
                text: format!("moved step {step} of plan {plan} to {to}"),
                result: json!({
                    "plan": plan,
                    "step": step,
                    "to": to.to_string(),
                    "message": message,
                }),
            });
            (Some(*plan), done)
        }
        Upkeep::Pause { plan, step, resume } => {
            use crate::ui::plan_controls::{PauseCaller, pause_plan};
            let caller = PauseCaller::lead(origin.by());
            let changed = pause_plan(s, *plan, Some(step), *resume, &caller);
            let did = if *resume { "resumed" } else { "paused" };
            let done = changed.map_err(refusal).map(|message| Done {
                text: format!("{did} step {step} of plan {plan}"),
                result: json!({
                    "plan": plan,
                    "step": step,
                    "paused": !resume,
                    "message": message,
                }),
            });
            (Some(*plan), done)
        }
        Upkeep::Rerun {
            repo,
            number,
            check,
        } => (
            None,
            rerun(s, origin, repo.as_deref(), *number, check).await,
        ),
        Upkeep::Close {
            repo,
            number,
            pulls,
            note,
        } => {
            let closed = close(s, origin, repo.as_deref(), *number, pulls, note.as_deref()).await;
            (None, closed)
        }
    }
}

/// `head`, short.
fn short(head: &str) -> String {
    head.chars().take(7).collect()
}

/// Refuses check run `run` unless the lead may re-run it: a plan of this agent opened its pull
/// request, it failed or was cancelled on the pull request's head, it is a GitHub Actions job,
/// and the lead didn't re-run it on that head. Its key for [`claim_rerun`].
fn rerunnable(profile: &Profile, run: &CheckRun) -> Result<String> {
    let pull = format!("{}#{}", run.repo, run.number);
    if !crate::pulls::retry::kept(profile, &run.pull_url)? {
        bail!(
            "pull request {pull} wasn't opened by a plan of this agent: a lead re-runs only the \
             checks of those"
        );
    }
    let (name, head) = (&run.name, short(&run.head));
    match run.conclusion.as_deref() {
        Some("failure" | "timed_out" | "startup_failure" | "cancelled") => {}
        Some(other) => bail!(
            "check `{name}` of {pull} ended {other} on its head {head}: a lead re-runs only a \
             failed or cancelled check"
        ),
        None => bail!("check `{name}` of {pull} is still running on its head {head}"),
    }
    if run.job.is_none() {
        bail!(
            "check `{name}` of {pull} isn't a GitHub Actions job, which a lead re-runs: tell the \
             owner"
        );
    }
    let key = format!(
        "{}#{} {}@{}",
        run.repo.to_ascii_lowercase(),
        run.number,
        run.name,
        run.head
    );
    if reran(profile, &key)? {
        bail!("{}", reran_already(run));
    }
    Ok(key)
}

fn reran_already(run: &CheckRun) -> String {
    format!(
        "check `{}` of pull request {}#{} was re-run on its head {} already: a lead re-runs a \
         check once per head commit, so tell the owner it failed again",
        run.name,
        run.repo,
        run.number,
        short(&run.head)
    )
}

/// Re-runs check `check` of pull request `number` of `repo` (none: `origin`'s folder's) on its
/// head, once (see [`rerunnable`]).
async fn rerun(
    s: &Shared,
    origin: &Origin,
    repo: Option<&str>,
    number: u64,
    check: &str,
) -> Result<Done> {
    let profile = s.profile_now();
    let github = s.develop.github();
    let run = github
        .check_run(&profile, &origin.folder, repo, number, check)
        .await?;
    let key = rerunnable(&profile, &run)?;
    if !claim_rerun(&profile, &key)? {
        bail!("{}", reran_already(&run));
    }
    if let Err(e) = github.rerun_check(&profile, &run).await {
        // GitHub didn't start it: it may be re-run later.
        if let Err(kept) = release_rerun(&profile, &key) {
            bail!("{e:#}; noting that it wasn't re-run failed too: {kept:#}");
        }
        return Err(e);
    }
    Ok(Done {
        text: format!(
            "re-ran check `{}` of pull request {}#{} on {}",
            run.name,
            run.repo,
            run.number,
            short(&run.head)
        ),
        result: json!({
            "repo": run.repo,
            "number": run.number,
            "check": run.name,
            "head": run.head,
            "url": run.url,
            "pull_request": run.pull_url,
        }),
    })
}

/// The checks the lead re-ran, each by its pull request, name and head commit (see
/// [`claim_rerun`]).
#[derive(Debug, Default, Serialize, Deserialize)]
struct Reruns {
    #[serde(default)]
    reran: Vec<String>,
}

/// Where the lead's re-runs are kept: beside the lead sessions.
fn reruns_path(profile: &Profile) -> std::path::PathBuf {
    profile.dir.join("develop").join("reruns.json")
}

fn read_reruns(path: &std::path::Path) -> Result<Reruns> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Reruns::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Whether the lead re-ran check `key` (see [`rerunnable`]).
fn reran(profile: &Profile, key: &str) -> Result<bool> {
    let reruns = read_reruns(&reruns_path(profile))?;
    Ok(reruns.reran.iter().any(|k| k == key))
}

/// Notes that the lead re-runs check `key`: false if it did already. The latest
/// [`MAX_RERUNS`] are kept.
fn claim_rerun(profile: &Profile, key: &str) -> Result<bool> {
    change_reruns(profile, |reruns| {
        if reruns.reran.iter().any(|k| k == key) {
            return false;
        }
        reruns.reran.push(key.to_owned());
        let extra = reruns.reran.len().saturating_sub(MAX_RERUNS);
        reruns.reran.drain(..extra);
        true
    })
}

/// Forgets the re-run of check `key`, which GitHub didn't start.
fn release_rerun(profile: &Profile, key: &str) -> Result<()> {
    change_reruns(profile, |reruns| {
        let before = reruns.reran.len();
        reruns.reran.retain(|k| k != key);
        reruns.reran.len() != before
    })
    .map(drop)
}

/// Changes the lead's re-runs with `change` under their file's lock, and saves them if it
/// changed them (as it says).
fn change_reruns(profile: &Profile, change: impl FnOnce(&mut Reruns) -> bool) -> Result<bool> {
    let path = reruns_path(profile);
    let _lock = FileLock::acquire(&path)?;
    let mut reruns = read_reruns(&path)?;
    let changed = change(&mut reruns);
    if changed {
        write_atomic_private(&path, &serde_json::to_vec(&reruns)?)?;
    }
    Ok(changed)
}

/// Issue `number` of `repo` (none: the tracker's), as `close_issue` would close it: refused
/// unless it is open and one whose work merged, as this agent's records say. One without
/// sub-issues must be the issue of a step of one of its latest runs (see
/// [`super::watch::of_runs`]) whose work a pull request step carried and merged, and `pulls`
/// must name that pull request; one with sub-issues must have them all closed, be in its
/// tracker or be one of those runs' issues, and `note` must say how its Done when is met. Each
/// of `pulls` must have merged, as its own host says: one named without a host is on the one
/// those runs merged it on, else on the issue's, when this agent links its repository there.
/// Its repository, the comment that closes it, and the pull requests it names.
async fn closing(
    s: &Shared,
    origin: &Origin,
    repo: Option<&str>,
    number: u64,
    pulls: &[PullNamed],
    note: Option<&str>,
) -> Result<(String, String, Vec<String>)> {
    let profile = s.profile_now();
    let github = s.develop.github();
    let issue = github.read_issue(&profile, repo, number).await?;
    let slug = issue["repo"]
        .as_str()
        .or(repo)
        .unwrap_or_default()
        .to_owned();
    let named = format!("{slug}#{number}");
    if issue["state"].as_str() != Some("open") {
        bail!("issue {named} is closed already");
    }
    let subs = &issue["sub_issues"];
    let (closed, all) = (
        subs[0].as_u64().unwrap_or_default(),
        subs[1].as_u64().unwrap_or_default(),
    );
    if closed < all {
        bail!(
            "issue {named} has {} of its {all} sub-issues open: close it once they are all closed",
            all - closed
        );
    }
    let placed = on_its_host(&profile, repo, &slug);
    let runs = super::watch::of_runs(&profile.runs_dir(), &placed, number)?;
    if all == 0 && !runs.merged {
        bail!(
            "issue {named} has no sub-issues, and isn't the issue of a step whose pull request \
             merged in this agent's latest {} runs: a lead closes only a step issue whose work \
             merged, or an issue whose sub-issues are all closed, so tell the owner instead",
            super::watch::CLOSE_RUNS
        );
    }
    if all > 0 && !(repo.is_none() || runs.tracked || in_tracker(&profile, &placed)) {
        bail!(
            "issue {named} is neither in this agent's tracker nor an issue of its latest runs: a \
             lead closes only the issues this agent tracks, so tell the owner instead"
        );
    }
    if all > 0 && note.is_none() {
        bail!("issue {named} has sub-issues: check its Done when, and say in note how it is met");
    }
    let own = crate::tracker::own_host(&profile);
    let (issue_host, _) = crate::plan::split_tracker_host(&placed);
    let issue_host = issue_host.unwrap_or(&own);
    let mut merged = Vec::new();
    let mut in_comment = Vec::new();
    let mut carries = runs.pulls.is_empty();
    for pull in pulls {
        let hosts = runs
            .pulls
            .iter()
            .filter(|ran| ran.number == pull.number)
            .filter_map(|ran| ran.repo.as_ref())
            .filter(|ran| {
                let named = pull.repo.as_deref();
                named.is_some_and(|named| named.eq_ignore_ascii_case(&ran.slug))
            })
            .map(|ran| ran.host.as_str())
            .chain([issue_host]);
        let at = pull
            .repo
            .as_deref()
            .map(|repo| github::linked_on(&profile, repo, hosts))
            .transpose()?;
        let (pull_repo, state) = github
            .item_state(
                &profile,
                &origin.folder,
                after::ItemKind::PullRequest,
                at.as_deref(),
                pull.number,
            )
            .await?;
        let name = format!("{pull_repo}#{}", pull.number);
        if state != after::ItemState::Merged {
            bail!("pull request {name} hasn't merged: close issue {named} once its work merged");
        }
        let ran = |ran: &super::watch::MergedPull| ran.is(&own, &pull_repo, pull.number);
        carries |= runs.pulls.iter().any(ran);
        // On the issue's own host, GitHub links owner/name#12.
        let (host, of) = crate::plan::split_tracker_host(&pull_repo);
        let of = crate::tracker::repo_on(issue_host, host.unwrap_or(&own), of);
        in_comment.push(format!("{of}#{}", pull.number));
        merged.push(name);
    }
    if !carries {
        let carried: Vec<String> = runs.pulls.iter().map(|p| p.named(&own)).collect();
        bail!(
            "the work of issue {named}'s step merged in {}: name it among the pull requests",
            after::names(&carried)
        );
    }
    let mut comment = format!(
        "Its work merged in {}, so it is closed as completed.",
        after::names(&in_comment)
    );
    if let Some(note) = note {
        comment.push_str(&format!("\n\n{note}"));
    }
    Ok((slug, comment, merged))
}

/// `slug`, the repository of an issue its tool names in `repo`, as `host/owner/name` on the host
/// it is read on (see [`super::github::issue_repository`]): a repository of the same name on
/// another host is another one. As it is when that host isn't known here.
fn on_its_host(profile: &Profile, repo: Option<&str>, slug: &str) -> String {
    match crate::plan::split_tracker_host(slug) {
        (None, slug) => super::github::issue_repository(profile, repo)
            .map_or_else(|| slug.to_owned(), |read| format!("{}/{slug}", read.host)),
        (Some(_), _) => slug.to_owned(),
    }
}

/// Whether `repo` (`owner/name`, or `host/owner/name` for one on that host only) is the
/// repository of one of `profile`'s trackers.
fn in_tracker(profile: &Profile, repo: &str) -> bool {
    use crate::tracker::{Slot, TrackerConfig};

    let (host, slug) = crate::plan::split_tracker_host(repo);
    [Slot::Main, Slot::Tasks]
        .into_iter()
        .filter_map(|slot| TrackerConfig::load(&slot.path(profile)).ok().flatten())
        .any(|config| {
            config.repo.eq_ignore_ascii_case(slug)
                && host.is_none_or(|host| config.host.eq_ignore_ascii_case(host))
        })
}

/// Closes issue `number` of `repo` (none: the tracker's) as completed, with a comment naming
/// the pull requests its work merged in (see [`closing`]).
async fn close(
    s: &Shared,
    origin: &Origin,
    repo: Option<&str>,
    number: u64,
    pulls: &[PullNamed],
    note: Option<&str>,
) -> Result<Done> {
    let (slug, comment, merged) = closing(s, origin, repo, number, pulls, note).await?;
    let url = s
        .develop
        .github()
        .close_issue(&s.profile_now(), repo, number, &comment)
        .await?;
    Ok(Done {
        text: format!(
            "closed issue {slug}#{number}, its work merged in {}",
            after::names(&merged)
        ),
        result: json!({
            "repo": slug,
            "number": number,
            "url": url,
            "pull_requests": merged,
        }),
    })
}

/// What a call to tool `name` is doing, in plain words (`number`: its pull request's or
/// issue's), if it is one of these.
pub(super) fn doing(name: &str, number: Option<u64>) -> Option<String> {
    Some(match (name, number) {
        ("move_step", _) => "Moving a step".to_owned(),
        ("pause_step", _) => "Pausing a step".to_owned(),
        ("resume_step", _) => "Resuming a step".to_owned(),
        ("rerun_check", Some(n)) => format!("Re-running a check of pull request #{n}"),
        ("close_issue", Some(n)) => format!("Closing issue #{n}"),
        _ => return None,
    })
}

/// The tools as the lead's model sees them.
pub(super) fn tools() -> Vec<Value> {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let plan = json!({
        "type": "integer",
        "minimum": 1,
        "description": "The plan's id, as state shows it.",
    });
    let step = text("The step's name in its plan, as get_plan shows it.");
    let number = |what: &str| json!({ "type": "integer", "minimum": 1, "description": format!("The {what}'s number.") });
    let change = "It is a change: unless this session lets you act on your own, it asks the \
                  owner first and ends your turn.";
    let a_step = json!({
        "type": "object",
        "properties": { "plan": plan, "step": step },
        "required": ["plan", "step"],
    });
    vec![
        json!({
            "name": "move_step",
            "description": format!(
                "Move a step of a plan running here that hasn't started (waiting, or queued on \
                 a busy peer) to another peer or squad, as Move to… does: it runs there, in its \
                 folder. Prefer an idle member of its squad. A step that started stays where it \
                 runs. {change}"
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plan": plan,
                    "step": step,
                    "to": text(
                        "Where it goes: @peer or #squad, without a folder. The peer must serve \
                         the step's provider and share its folder.",
                    ),
                    "why": text(
                        "Why it moves, in a sentence of at most 300 characters: its card says so.",
                    ),
                },
                "required": ["plan", "step", "to"],
            },
        }),
        json!({
            "name": "pause_step",
            "description": format!(
                "Pause a step of a plan running here, as Pause step does: it doesn't start until \
                 it is resumed, and a pull request step runs no review, conflict or CI round and \
                 doesn't merge until then (a round in progress stops, dropping what it hasn't \
                 committed). {change}"
            ),
            "inputSchema": a_step,
        }),
        json!({
            "name": "resume_step",
            "description": format!(
                "Resume a paused step of a plan running here, as Resume step does. {change}"
            ),
            "inputSchema": a_step,
        }),
        json!({
            "name": "rerun_check",
            "description": format!(
                "Re-run a failed or cancelled check of a pull request a plan of this agent \
                 opened, on the pull request's head commit: its GitHub Actions job runs again, \
                 with the jobs that need it. A lead re-runs each check once per head commit: one \
                 that fails again is for the owner. {change}"
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "number": number("pull request"),
                    "repo": text(
                        "The pull request's repository as owner/name (a linked one); leave it \
                         out for this session's folder.",
                    ),
                    "check": text("The check's name, as read_pull_request lists its checks."),
                },
                "required": ["number", "check"],
            },
        }),
        json!({
            "name": "close_issue",
            "description": format!(
                "Close an issue whose work merged, as completed, with a comment naming the pull \
                 requests it merged in: a step issue its pull request's Closes lines missed (the \
                 issue of a step in one of this agent's latest runs whose pull request step \
                 merged: name that pull request), or an issue of its tracker or runs whose \
                 sub-issues are all closed, once you checked its Done when (say how in note). \
                 Each pull request must have merged. {change}"
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "number": {
                        "oneOf": [{ "type": "integer", "minimum": 1 }, { "type": "string" }],
                        "description": "The issue: its number, or #N, owner/repo#N, \
                                        host/owner/repo#N or its address.",
                    },
                    "repo": text(
                        "The issue's repository as owner/name or host/owner/name, for a number; \
                         leave it out for the project's or the tracker's.",
                    ),
                    "pull_requests": {
                        "type": "array",
                        "items": {
                            "oneOf": [{ "type": "integer", "minimum": 1 }, { "type": "string" }],
                        },
                        "description": "The pull requests its work merged in: 12 or #12 in this \
                                        session's folder's repository, owner/name#12 in another \
                                        linked one (host/owner/name#12 when it is linked on \
                                        several hosts).",
                    },
                    "note": text(
                        "How its Done when is met, as you checked it (needed for an issue with \
                         sub-issues): the comment says it.",
                    ),
                },
                "required": ["number", "pull_requests"],
            },
        }),
    ]
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use super::super::tests::{
        Fixture, approve_asked, copilot, fixture, keep_watch, plan_running_here, tools_of, trusted,
        use_tool,
    };
    use super::*;
    use crate::audit::Outcome;
    use crate::protocol::{Phase, Progress};
    use crate::trust::TrustedPeer;

    /// A session keeping watch, and its title.
    async fn watching(f: &Fixture) -> (String, String) {
        f.sign_in(copilot);
        let id = f.session().await;
        keep_watch(f, &id).await;
        let session = Sessions::of(&f.server.shared.info.profile).get(&id);
        (id, session.unwrap().unwrap().title)
    }

    /// The changes session `id` lists as what it did while keeping watch, oldest first: their
    /// words and links.
    async fn did(f: &Fixture, id: &str) -> Vec<(String, String)> {
        let Json(session) = get(State(f.shared()), Path(id.to_owned())).await.unwrap();
        let did = session["watch"]["did"].as_array().unwrap().clone();
        let words = |item: &Value, key: &str| item[key].as_str().unwrap().to_owned();
        did.iter()
            .rev()
            .map(|item| (words(item, "text"), words(item, "link")))
            .collect()
    }

    /// The changes the audit says the lead made (not those that failed), by what the activity
    /// says of each.
    fn audited(f: &Fixture) -> Vec<String> {
        let mut made: Vec<String> = f
            .audit()
            .into_iter()
            .filter(|entry| entry.outcome == Outcome::Done)
            .filter_map(|entry| entry.origin)
            .collect();
        made.sort();
        made
    }

    /// Issue #1814: the session keeping watch pauses a step of a plan running here and resumes
    /// it. Under Ask me first it asks the owner, and the step is paused, in the session's name,
    /// once they approve; under Act on its own it resumes the step at once. Each change is in
    /// the activity and the audit, naming the session, and on the list of what it did; a step
    /// that isn't paused isn't resumed, and the owner isn't asked to.
    #[tokio::test]
    async fn pausing_and_resuming_a_step_asks_first_or_acts_on_its_own_and_is_audited() {
        let f = fixture(false).await;
        let (id, title) = watching(&f).await;
        let s = f.shared();
        let (pauses, _) = plan_running_here(
            &s,
            5,
            "build @worker:app Build it",
            &[("build", 76, "worker:app")],
        );
        let step = json!({ "plan": 5, "step": "build" });

        let asking = tools_of(&f, &id, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &asking, "pause_step", step.clone()).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with("The owner is asked to approve this: pause step build of plan 5."),
            "{said}"
        );
        assert!(
            !pauses.step_paused("build"),
            "nothing before the owner approves"
        );
        assert!(f.audit().is_empty());
        let reply = approve_asked(&f, &asking).await;
        assert_eq!(
            reply["outcome"],
            "I approved your request to pause step build of plan 5: paused step build of plan 5."
        );
        assert!(pauses.step_paused("build"));
        let lead = format!("lead session \"{title}\"");
        assert_eq!(pauses.now().steps["build"].by, lead);

        let on_its_own = tools_of(&f, &id, Mode::OnItsOwn);
        let (failed, said) = use_tool(&f, &on_its_own, "resume_step", step.clone()).await;
        assert!(!failed, "{said}");
        assert!(
            said.contains("\"done\": \"resumed step build of plan 5\""),
            "{said}"
        );
        assert!(!pauses.step_paused("build"));
        assert!(on_its_own.pending.lock().unwrap().is_none());
        let (failed, said) = use_tool(&f, &asking, "resume_step", step).await;
        assert!(failed, "{said}");
        assert!(said.contains("step build isn't paused"), "{said}");
        assert!(asking.pending.lock().unwrap().is_none());

        let lines = [
            format!("Lead: paused step build of plan 5 ({lead})"),
            format!("Lead: resumed step build of plan 5 ({lead})"),
        ];
        assert_eq!(f.feed(), lines);
        assert_eq!(audited(&f), lines);
        // And one line for each as any pause has (#4359), from the session.
        let pauses = [
            format!(
                "Paused step build of plan 5 (from {lead}): it doesn't run until you resume it."
            ),
            format!("Resumed step build of plan 5 (from {lead}): it can run again."),
        ];
        let log = crate::audit::AuditLog::read_records(&s.info.profile.audit_path(), 100);
        let logged: Vec<String> = log
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                crate::audit::AuditRecord::PlanPause(record) => {
                    assert_eq!(record.from, crate::audit::PlanActionFrom::Lead);
                    Some(record.text())
                }
                _ => None,
            })
            .collect();
        assert_eq!(logged, pauses);
        let said: Vec<String> = s
            .feed
            .lock()
            .unwrap()
            .iter()
            .filter_map(|item| item["text"].as_str())
            .filter(|text| text.starts_with("Paused ") || text.starts_with("Resumed "))
            .map(str::to_owned)
            .collect();
        assert_eq!(said, pauses);
        assert!(f.audit().iter().all(|entry| entry.task_id == 5));
        let link = "#plan-5".to_owned();
        assert_eq!(
            did(&f, &id).await,
            [
                ("paused step build of plan 5".to_owned(), link.clone()),
                ("resumed step build of plan 5".to_owned(), link),
            ]
        );
        f.agent.shutdown().await;
    }

    /// Issue #1814: the session keeping watch moves a step that hasn't started to another peer
    /// or squad, as Move to… does: under Ask me first once the owner approves, under Act on its
    /// own at once. Each move is audited and on the list of what it did. A step that started
    /// isn't moved, so that its work isn't stopped.
    #[tokio::test]
    async fn moving_a_step_that_hasnt_started_asks_first_or_acts_on_its_own_and_is_audited() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        // The worker is the owner's own.
        f.agent.allow(TrustedPeer {
            own: true,
            ..trusted("worker", w.agent.id(), Vec::new())
        });
        let (id, title) = watching(&f).await;
        let s = f.shared();
        let (_, moves) = plan_running_here(
            &s,
            6,
            "build @worker:app Build it\ntest @worker:app Test it",
            &[("build", 86, "worker:app"), ("test", 87, "worker:app")],
        );
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 87) {
            t.status = "running";
            t.progress = Some(Progress::new(Phase::Running, "the model is working"));
        }

        let asking = tools_of(&f, &id, Mode::AskFirst);
        let move_build =
            json!({ "plan": 6, "step": "build", "to": "#any", "why": "worker is busy" });
        let (failed, said) = use_tool(&f, &asking, "move_step", move_build).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with(
                "The owner is asked to approve this: move step build of plan 6 to #any (worker \
                 is busy)."
            ),
            "{said}"
        );
        assert!(moves.now().is_empty(), "nothing before the owner approves");
        let reply = approve_asked(&f, &asking).await;
        assert_eq!(
            reply["outcome"],
            "I approved your request to move step build of plan 6 to #any (worker is busy): \
             moved step build of plan 6 to #any."
        );
        assert_eq!(moves.now()["build"], Target::Squad("any".to_owned()));

        let on_its_own = tools_of(&f, &id, Mode::OnItsOwn);
        let back = json!({ "plan": 6, "step": "build", "to": "@worker" });
        let (failed, said) = use_tool(&f, &on_its_own, "move_step", back).await;
        assert!(!failed, "{said}");
        assert!(
            said.contains("moved step build of plan 6 to @worker"),
            "{said}"
        );
        assert_eq!(moves.now()["build"], Target::Peer("worker".to_owned()));
        let started = json!({ "plan": 6, "step": "test", "to": "#any" });
        let (failed, said) = use_tool(&f, &on_its_own, "move_step", started).await;
        assert!(failed, "{said}");
        assert!(
            said.contains("step test has started: a lead moves only a step that hasn't"),
            "{said}"
        );
        assert!(!moves.now().contains_key("test"));

        let lead = format!("lead session \"{title}\"");
        assert_eq!(
            audited(&f),
            [
                format!("Lead: moved step build of plan 6 to #any ({lead})"),
                format!("Lead: moved step build of plan 6 to @worker ({lead})"),
            ]
        );
        let link = "#plan-6".to_owned();
        assert_eq!(
            did(&f, &id).await,
            [
                (
                    "moved step build of plan 6 to #any".to_owned(),
                    link.clone()
                ),
                ("moved step build of plan 6 to @worker".to_owned(), link),
            ]
        );
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    /// Writes the receipt the boss keeps for pull request `number` of acme/app, which a plan's
    /// pull request step opened.
    fn opened_by_a_plan(s: &Shared, number: u64) {
        let dir = s.info.profile.pull_retries_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let receipt = json!({
            "run": "run-5",
            "step": "ship",
            "task": number + 100,
            "pull": { "number": number, "url": format!("https://github.com/acme/app/pull/{number}") },
        });
        std::fs::write(
            dir.join(format!("{}.json", number + 100)),
            receipt.to_string(),
        )
        .unwrap();
    }

    /// Check `test` of pull request `number` of acme/app, a GitHub Actions job, as it ended
    /// (`conclusion`) on head `head`.
    fn check(number: u64, head: &str, conclusion: &str) -> CheckRun {
        CheckRun {
            repo: "acme/app".to_owned(),
            number,
            pull_url: format!("https://github.com/acme/app/pull/{number}"),
            head: head.to_owned(),
            name: "test".to_owned(),
            conclusion: Some(conclusion.to_owned()),
            url: format!("https://github.com/acme/app/actions/runs/5/job/{number}"),
            job: NonZeroU64::new(5).zip(NonZeroU64::new(number)),
        }
    }

    #[tokio::test]
    async fn a_check_rerun_waiting_for_approval_ends_when_its_pull_closes() {
        let f = fixture(false).await;
        let (id, _) = watching(&f).await;
        opened_by_a_plan(&f.shared(), 12);
        let run = check(12, "1111111aaaa", "failure");
        let pull = github::PullState {
            repo: run.repo.clone(),
            number: run.number,
            url: run.pull_url.clone(),
            title: String::new(),
            state: after::ItemState::ClosedUnmerged,
            closed_ms: None,
        };
        f.github.checks.lock().unwrap().insert(12, run);
        let asking = tools_of(&f, &id, Mode::AskFirst);
        let args = json!({ "number": 12, "check": "test" });
        let (failed, said) = use_tool(&f, &asking, "rerun_check", args).await;
        assert!(!failed, "{said}");
        let (request, _) = super::super::tests::save_asked(&f, &asking);
        f.github.pulls.lock().unwrap().insert(12, pull);
        let reply = f.answer(&request, true, None).await.unwrap();
        assert_eq!(
            reply["outcome"],
            "acme/app#12 closed without merging before you answered: no check re-run."
        );
        assert!(reply["session"]["waiting"].is_null());
        assert!(f.github.reran.lock().unwrap().is_empty());
        f.agent.shutdown().await;
    }

    /// Issue #1814: the session keeping watch re-runs a failed or cancelled check of a pull
    /// request a plan of this agent opened, once per check and head commit: under Ask me first
    /// once the owner approves, under Act on its own at once. Each re-run is audited and on the
    /// list of what it did, with the check's page. A check re-run on its head already isn't
    /// re-run again, nor one that passed, nor one of a pull request no plan of this agent opened.
    #[tokio::test]
    async fn a_failed_or_cancelled_check_is_rerun_once_per_head_asking_first_or_on_its_own() {
        let f = fixture(false).await;
        let (id, title) = watching(&f).await;
        opened_by_a_plan(&f.shared(), 12);
        let set = |run: CheckRun| {
            f.github.checks.lock().unwrap().insert(run.number, run);
        };
        let reran = || f.github.reran.lock().unwrap().len();
        set(check(12, "1111111aaaa", "failure"));
        let test = json!({ "number": 12, "check": "test" });

        let asking = tools_of(&f, &id, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &asking, "rerun_check", test.clone()).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with(
                "The owner is asked to approve this: re-run check `test` of pull request #12."
            ),
            "{said}"
        );
        assert_eq!(reran(), 0, "nothing before the owner approves");
        let reply = approve_asked(&f, &asking).await;
        assert_eq!(
            reply["outcome"],
            "I approved your request to re-run check `test` of pull request #12: re-ran check \
             `test` of pull request acme/app#12 on 1111111."
        );
        assert_eq!(reran(), 1);

        let on_its_own = tools_of(&f, &id, Mode::OnItsOwn);
        let (failed, said) = use_tool(&f, &on_its_own, "rerun_check", test.clone()).await;
        assert!(failed, "{said}");
        assert!(
            said.contains("was re-run on its head 1111111 already: a lead re-runs a check once"),
            "{said}"
        );
        set(check(12, "2222222bbbb", "cancelled"));
        let (failed, said) = use_tool(&f, &on_its_own, "rerun_check", test.clone()).await;
        assert!(!failed, "{said}");
        assert!(said.contains("re-ran check `test` of pull request acme/app#12 on 2222222"));
        assert_eq!(reran(), 2);
        set(check(12, "3333333cccc", "success"));
        let (failed, said) = use_tool(&f, &on_its_own, "rerun_check", test).await;
        assert!(failed, "{said}");
        assert!(said.contains("ended success on its head 3333333"), "{said}");
        set(check(13, "4444444dddd", "failure"));
        let other = json!({ "number": 13, "check": "test" });
        let (failed, said) = use_tool(&f, &asking, "rerun_check", other).await;
        assert!(failed, "{said}");
        assert!(
            said.contains("pull request acme/app#13 wasn't opened by a plan of this agent"),
            "{said}"
        );
        assert!(asking.pending.lock().unwrap().is_none());
        assert_eq!(reran(), 2);

        let lead = format!("lead session \"{title}\"");
        assert_eq!(
            audited(&f),
            [
                format!(
                    "Lead: re-ran check `test` of pull request acme/app#12 on 1111111 ({lead})"
                ),
                format!(
                    "Lead: re-ran check `test` of pull request acme/app#12 on 2222222 ({lead})"
                ),
            ]
        );
        let page = "https://github.com/acme/app/actions/runs/5/job/12".to_owned();
        assert_eq!(
            did(&f, &id).await,
            [
                (
                    "re-ran check `test` of pull request acme/app#12 on 1111111".to_owned(),
                    page.clone(),
                ),
                (
                    "re-ran check `test` of pull request acme/app#12 on 2222222".to_owned(),
                    page,
                ),
            ]
        );
        f.agent.shutdown().await;
    }

    /// Saves a tracked run of plan 5: its step `build`'s issue is acme/app#41, and `check`'s
    /// is acme/app#43; pull request step `ship` carries `build`'s work (not `check`'s), and
    /// merged pull request #12.
    fn merged_run(s: &Shared) {
        merged_run_on(s, "github.com");
    }

    /// [`merged_run`] with its issues and its pull request on `host`.
    fn merged_run_on(s: &Shared, host: &str) {
        use crate::tracker::IssueRef;

        let text = "build @worker:app Build it\ncheck @worker:app Check it\n\
                    ship after build pr @worker:app Ship it";
        let plan = Plan::parse(text).unwrap();
        let done = |output: &str| crate::plan::StepState::Done {
            peer: "worker".to_owned(),
            output: output.to_owned(),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let merged = format!("Pull request #12 was merged: https://{host}/acme/app/pull/12");
        let states = BTreeMap::from([
            ("build".to_owned(), done("Built it")),
            ("check".to_owned(), done("Checked it")),
            ("ship".to_owned(), done(&merged)),
        ]);
        let mut run = crate::runs::RunRecord::new("boss", "boss-id", text, &plan, &states, 1);
        run.plan = Some(5);
        let issue = |number: u64| IssueRef {
            number,
            url: format!("https://{host}/acme/app/issues/{number}"),
        };
        run.tracked = Some(crate::tracker::TrackedRun {
            repo: Some("acme/app".to_owned()),
            steps: BTreeMap::from([
                ("build".to_owned(), issue(41)),
                ("check".to_owned(), issue(43)),
            ]),
            ..Default::default()
        });
        run.save(&s.profile_now().runs_dir()).unwrap();
    }

    /// Issue #1814: the session keeping watch closes an issue whose work merged, as completed,
    /// with a comment naming the pull requests: a step issue under Ask me first once the owner
    /// approves, and an issue whose sub-issues are all closed under Act on its own, saying what
    /// it checked of its Done when. Each is audited and on the list of what it did, with the
    /// issue's address. It doesn't close an issue with an open sub-issue, one with sub-issues
    /// without saying how its Done when is met, nor one whose pull request hasn't merged.
    #[tokio::test]
    async fn an_issue_whose_work_merged_is_closed_naming_its_pull_requests() {
        let f = fixture(false).await;
        let (id, title) = watching(&f).await;
        merged_run(&f.shared());
        let merged = |number: u64, state: after::ItemState| {
            let mut items = f.github.items.lock().unwrap();
            items.insert((after::ItemKind::PullRequest, number), state);
        };
        merged(12, after::ItemState::Merged);
        merged(13, after::ItemState::Open);
        let issue = |number: u64, closed: u64, all: u64| {
            let issue = json!({
                "repo": "acme/app",
                "number": number,
                "state": "open",
                "sub_issues": [closed, all],
            });
            f.github.issues.lock().unwrap().insert(number, issue);
        };
        issue(41, 0, 0);
        issue(7, 1, 2);

        let asking = tools_of(&f, &id, Mode::AskFirst);
        let step_issue = json!({ "number": 41, "pull_requests": [12] });
        let (failed, said) = use_tool(&f, &asking, "close_issue", step_issue).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with(
                "The owner is asked to approve this: close issue #41 as completed, its work \
                 merged in #12."
            ),
            "{said}"
        );
        assert!(f.github.closed.lock().unwrap().is_empty());
        let reply = approve_asked(&f, &asking).await;
        assert_eq!(
            reply["outcome"],
            "I approved your request to close issue #41 as completed, its work merged in #12: \
             closed issue acme/app#41, its work merged in acme/app#12."
        );

        let on_its_own = tools_of(&f, &id, Mode::OnItsOwn);
        let done_when = "The page shows each step's usage, as its Done when says.";
        let epic = |note: Option<&str>| {
            let mut args = json!({ "number": 7, "pull_requests": ["#12", "acme/app#13"] });
            if let Some(note) = note {
                args["note"] = json!(note);
            }
            args
        };
        let refused = [
            (
                epic(Some(done_when)),
                "issue acme/app#7 has 1 of its 2 sub-issues open",
            ),
            (
                epic(None),
                "issue acme/app#7 has sub-issues: check its Done when, and say in note",
            ),
            (
                epic(Some(done_when)),
                "pull request acme/app#13 hasn't merged",
            ),
        ];
        for (n, (args, why)) in refused.into_iter().enumerate() {
            if n == 1 {
                issue(7, 2, 2);
            }
            let (failed, said) = use_tool(&f, &on_its_own, "close_issue", args).await;
            assert!(failed, "{said}");
            assert!(said.contains(why), "{why}: {said}");
        }
        merged(13, after::ItemState::Merged);
        let (failed, said) = use_tool(&f, &on_its_own, "close_issue", epic(Some(done_when))).await;
        assert!(!failed, "{said}");
        assert!(
            said.contains(
                "closed issue acme/app#7, its work merged in acme/app#12 and acme/app#13"
            ),
            "{said}"
        );
        assert_eq!(
            *f.github.closed.lock().unwrap(),
            [
                (
                    "acme/app".to_owned(),
                    41,
                    "Its work merged in acme/app#12, so it is closed as completed.".to_owned(),
                ),
                (
                    "acme/app".to_owned(),
                    7,
                    format!(
                        "Its work merged in acme/app#12 and acme/app#13, so it is closed as \
                         completed.\n\n{done_when}"
                    ),
                ),
            ]
        );

        let lead = format!("lead session \"{title}\"");
        assert_eq!(
            audited(&f),
            [
                format!("Lead: closed issue acme/app#41, its work merged in acme/app#12 ({lead})"),
                format!(
                    "Lead: closed issue acme/app#7, its work merged in acme/app#12 and \
                     acme/app#13 ({lead})"
                ),
            ]
        );
        assert_eq!(
            did(&f, &id).await,
            [
                (
                    "closed issue acme/app#41, its work merged in acme/app#12".to_owned(),
                    "https://github.com/acme/app/issues/41".to_owned(),
                ),
                (
                    "closed issue acme/app#7, its work merged in acme/app#12 and acme/app#13"
                        .to_owned(),
                    "https://github.com/acme/app/issues/7".to_owned(),
                ),
            ]
        );
        f.agent.shutdown().await;
    }

    /// Issue #4430: this agent's records of an issue are its own host's. A run's step issue
    /// github.com/acme/app#41 whose work merged, and the tracker there, say nothing of
    /// corp.ghe.com/acme/app#41, which close_issue leaves open in a project that means it; it
    /// closes the one on github.com, named with its host.
    #[tokio::test]
    async fn an_issues_merged_work_and_tracker_are_its_own_hosts() {
        let f = fixture(false).await;
        let (id, _) = watching(&f).await;
        let s = f.shared();
        merged_run(&s);
        let profile = s.info.profile.clone();
        let app = |host: &str| crate::repo_account::RepoRef {
            host: host.into(),
            slug: "acme/app".into(),
        };
        for (host, user) in [("corp.ghe.com", "alice_corp"), ("github.com", "alice")] {
            crate::tracker::testing::connect(&profile, app(host), user);
        }
        crate::tracker::testing::link_app(&profile);
        assert!(in_tracker(&profile, "acme/app"));
        assert!(in_tracker(&profile, "github.com/acme/app"));
        assert!(!in_tracker(&profile, "corp.ghe.com/acme/app"));

        f.github
            .items
            .lock()
            .unwrap()
            .insert((after::ItemKind::PullRequest, 12), after::ItemState::Merged);
        let close = json!({ "number": "#41", "pull_requests": [12] });
        for (repo, closes) in [
            ("corp.ghe.com/acme/app", false),
            ("github.com/acme/app", true),
        ] {
            crate::project::tests::save_shop(&profile, &[repo], None);
            Sessions::of(&profile)
                .update(&id, |session| {
                    session.project = Some("shop".to_owned());
                    Ok(())
                })
                .unwrap();
            let issue = json!({
                "repo": repo,
                "number": 41,
                "state": "open",
                "sub_issues": [0, 0],
            });
            f.github.issues.lock().unwrap().insert(41, issue);
            let tools = tools_of(&f, &id, Mode::OnItsOwn);
            let (failed, said) = use_tool(&f, &tools, "close_issue", close.clone()).await;
            assert_eq!(!failed, closes, "{said}");
            if !closes {
                assert!(
                    said.contains("issue corp.ghe.com/acme/app#41 has no sub-issues"),
                    "{said}"
                );
            }
        }
        let closed = f.github.closed.lock().unwrap().clone();
        let closed: Vec<_> = closed.iter().map(|(repo, n, _)| (&**repo, *n)).collect();
        assert_eq!(closed, [("github.com/acme/app", 41)]);
        f.agent.shutdown().await;
    }

    /// Issue #4430: outside a project too, `acme/app` in close_issue is the repository on the
    /// host it is read and closed on. Work that merged for github.com/acme/app#41 says nothing
    /// of the acme/app#41 of an agent whose GitHub host is corp.ghe.com.
    #[tokio::test]
    async fn an_issue_named_without_its_host_is_closed_only_for_that_hosts_merged_work() {
        let f = fixture(false).await;
        let (id, _) = watching(&f).await;
        merged_run(&f.shared());
        f.github
            .items
            .lock()
            .unwrap()
            .insert((after::ItemKind::PullRequest, 12), after::ItemState::Merged);
        let issue = json!({
            "repo": "acme/app",
            "number": 41,
            "state": "open",
            "sub_issues": [0, 0],
        });
        f.github.issues.lock().unwrap().insert(41, issue);
        let close = json!({ "number": 41, "repo": "acme/app", "pull_requests": [12] });
        for (host, closes) in [("corp.ghe.com", false), ("github.com", true)] {
            f.sign_in(|profile| {
                profile.config.github = Some(crate::profile::GithubAuth::Gh {
                    user: "alice".into(),
                    host: host.into(),
                });
            });
            let tools = tools_of(&f, &id, Mode::OnItsOwn);
            let (failed, said) = use_tool(&f, &tools, "close_issue", close.clone()).await;
            assert_eq!(!failed, closes, "{host}: {said}");
            if !closes {
                assert!(
                    said.contains("issue acme/app#41 has no sub-issues"),
                    "{said}"
                );
            }
        }
        assert_eq!(f.github.closed.lock().unwrap().len(), 1);
        f.agent.shutdown().await;
    }

    /// Issue #4430: the pull request an issue's work merged in is asked of its own host. This
    /// agent links acme/app on github.com and on corp.ghe.com, where a run's work for issue 41
    /// merged in #12: acme/app#12 is that one, and the comment names it as GitHub links it
    /// there. github.com's #12, merged too, doesn't carry it.
    #[tokio::test]
    async fn an_issues_merged_pull_request_is_asked_of_its_own_host() {
        let f = fixture(false).await;
        let (id, _) = watching(&f).await;
        let s = f.shared();
        merged_run_on(&s, "corp.ghe.com");
        let profile = s.info.profile.clone();
        let corp = crate::repo_account::RepoRef {
            host: "corp.ghe.com".into(),
            slug: "acme/app".into(),
        };
        crate::tracker::testing::connect(&profile, corp, "alice_corp");
        let linked = |name: &str, host: &str| crate::github::Repo {
            name: name.to_owned(),
            slug: "acme/app".to_owned(),
            host: host.to_owned(),
            path: f._root.path().join(name),
            branch: "main".to_owned(),
        };
        crate::github::RepoStore {
            repos: vec![linked("app", "github.com"), linked("corp", "corp.ghe.com")],
        }
        .save(&profile.repos_path())
        .unwrap();
        f.github
            .items
            .lock()
            .unwrap()
            .insert((after::ItemKind::PullRequest, 12), after::ItemState::Merged);
        let issue = json!({
            "repo": "corp.ghe.com/acme/app",
            "number": 41,
            "state": "open",
            "sub_issues": [0, 0],
        });
        f.github.issues.lock().unwrap().insert(41, issue);

        let tools = tools_of(&f, &id, Mode::OnItsOwn);
        let close =
            |pull: &str| json!({ "number": "corp.ghe.com/acme/app#41", "pull_requests": [pull] });
        let public = close("github.com/acme/app#12");
        let (failed, said) = use_tool(&f, &tools, "close_issue", public).await;
        assert!(failed, "{said}");
        assert!(
            said.contains("step merged in corp.ghe.com/acme/app#12: name it"),
            "{said}"
        );
        let (failed, said) = use_tool(&f, &tools, "close_issue", close("acme/app#12")).await;
        assert!(!failed, "{said}");
        assert_eq!(
            *f.github.pulls_of.lock().unwrap(),
            [
                Some("github.com/acme/app".to_owned()),
                Some("corp.ghe.com/acme/app".to_owned()),
            ]
        );
        assert_eq!(
            *f.github.closed.lock().unwrap(),
            [(
                "corp.ghe.com/acme/app".to_owned(),
                41,
                "Its work merged in acme/app#12, so it is closed as completed.".to_owned(),
            )]
        );
        f.agent.shutdown().await;
    }

    /// Issue #1814: close_issue closes only what this agent's records say merged, whatever its
    /// mode, and asks nothing otherwise: not an issue without sub-issues that is no step's
    /// issue (any merged pull request named), nor a step's issue whose step no merged pull
    /// request carried, nor a step's issue named with a pull request other than the one that
    /// merged its work, nor an issue with sub-issues outside its tracker and runs.
    #[tokio::test]
    async fn close_issue_refuses_an_issue_its_runs_dont_say_merged() {
        let f = fixture(false).await;
        let (id, _) = watching(&f).await;
        merged_run(&f.shared());
        for number in [12, 13] {
            let mut items = f.github.items.lock().unwrap();
            items.insert(
                (after::ItemKind::PullRequest, number),
                after::ItemState::Merged,
            );
        }
        let issue = |repo: &str, number: u64, all: u64| {
            let issue = json!({
                "repo": repo,
                "number": number,
                "state": "open",
                "sub_issues": [all, all],
            });
            f.github.issues.lock().unwrap().insert(number, issue);
        };
        issue("acme/app", 99, 0);
        issue("acme/app", 43, 0);
        issue("acme/app", 41, 0);
        issue("other/web", 8, 2);
        let not_merged = "has no sub-issues, and isn't the issue of a step whose pull request \
                          merged in this agent's latest 200 runs";
        let refused = [
            (json!({ "number": 99, "pull_requests": [12] }), not_merged),
            (json!({ "number": 43, "pull_requests": [12] }), not_merged),
            (
                json!({ "number": 41, "pull_requests": [13] }),
                "the work of issue acme/app#41's step merged in acme/app#12: name it",
            ),
            (
                json!({
                    "repo": "other/web",
                    "number": 8,
                    "pull_requests": [12],
                    "note": "Its Done when is met.",
                }),
                "issue other/web#8 is neither in this agent's tracker nor an issue of its \
                 latest runs",
            ),
        ];
        for mode in [Mode::AskFirst, Mode::OnItsOwn] {
            let tools = tools_of(&f, &id, mode);
            for (args, why) in &refused {
                let (failed, said) = use_tool(&f, &tools, "close_issue", args.clone()).await;
                assert!(failed, "{args}: {said}");
                assert!(said.contains(why), "{why}: {said}");
            }
            assert!(tools.pending.lock().unwrap().is_none(), "nothing is asked");
        }
        assert!(f.github.closed.lock().unwrap().is_empty());
        assert!(audited(&f).is_empty());
        f.agent.shutdown().await;
    }

    /// Issue #1814: an upkeep tool's optional words (a move's why, a closing's note) are text,
    /// or the call is refused: what the owner's card shows is what the change says.
    #[test]
    fn an_upkeep_tools_optional_words_that_arent_text_are_refused() {
        let note = json!({ "number": 41, "pull_requests": [12], "note": 5 });
        let refused = Upkeep::parse("close_issue", &note).unwrap_err();
        assert_eq!(format!("{refused:#}"), "give the note as text, not 5");
        let why = json!({ "plan": 5, "step": "build", "to": "@w2", "why": { "a": 1 } });
        let refused = Upkeep::parse("move_step", &why).unwrap_err();
        assert_eq!(
            format!("{refused:#}"),
            "give the why as text, not {\"a\":1}"
        );
        let blank = json!({ "plan": 5, "step": "build", "to": "@w2", "why": " " });
        let Upkeep::Move { why, .. } = Upkeep::parse("move_step", &blank).unwrap() else {
            panic!("a move");
        };
        assert_eq!(why, None);
    }
}
