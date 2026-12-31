//! The issues a run made and left open, once the work it was for is closed (#4674).
//!
//! A run that ends without finishing leaves its issues open, back to do. When the issues it
//! worked on (the one `track: #N` names, and those its steps name with `issue=`) are all closed,
//! nobody will do what it left, so the boss closes as not planned the issues that run made. It
//! goes by what the run noted as GitHub made each (see [`TrackedRun::made`]), never by an issue's
//! author, label or title: any other issue stays as it is.
//!
//! [`to_close`] decides, from the run's record and the issues' states alone, for GitHub and
//! Azure Boards alike: [`close_ended_run`] looks when a run ends and [`close_ended_runs`] on the
//! timer and on `proofkin tracker sync`, for the runs whose issues are closed only later. Each
//! pass asks for the states of every run's issues in one request, or one for each Azure DevOps
//! project.
//!
//! In Azure Boards the work is the one work item `track: ado:…#N` names, closed in a Completed or
//! Removed state, and what the run made is its Tasks: the open ones go to the state their process
//! has for work that won't be done (see [`boards::Look`]).
//!
//! What it did is kept in the run's record ([`ClosedWork`]), so it acts once for each time a run
//! ends: a failed call is tried again without a second comment, and an issue a person reopens
//! later stays open. A run that is resumed, or waits to be, is left alone: its resume takes its
//! issues up again.

use std::collections::BTreeSet;

use super::cleanup::Busy;
use super::settling::Notify;
use super::superseding::{Place, Work, place, places_of};
use super::*;
use crate::resume::ResumeHold;
use crate::runs::index::{IndexedRun, RunIndex};
use crate::runs::unix_now;

/// How long failed calls are tried again before what is left is up to a person.
const RETRY: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long after a run ended its automatic resume may take to be written down: the boss first
/// has its retrospective and its lessons written, each by a model that may take minutes.
const TICKET_WAIT: Duration = Duration::from_secs(60 * 60);
/// The most issues one request asks the states of.
const STATES: usize = 200;
/// The start of the marker in the comment that says why a run's issues were closed.
const CLOSED_WORK: &str = "<!-- proofkin:closed-work run=";

/// What closing the issues an ended run made came to, kept in its record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClosedWork {
    /// The issues still to close.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub close: Vec<IssueRef>,
    /// Whether the comment that says why is on the run's issue.
    pub said: bool,
    /// When it started, in seconds since the Unix epoch: its retries stop after a time.
    pub since: u64,
    /// Nothing is left to do for this end of the run.
    pub done: bool,
    /// Why the last try failed, so the feed says it once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// When each of `close` in Azure Boards last changed state before the first try to close it,
    /// by its URL. A later change is a person's, or the boss's own that a person undid: it isn't
    /// closed again.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub changed: BTreeMap<String, String>,
}

/// What the decision needs of a run that isn't going.
pub(super) struct Ended<'a> {
    /// It did its work.
    pub(super) finished: bool,
    /// It was resumed, or waits to be.
    pub(super) resumed: bool,
    /// The issues its plan named.
    pub(super) work: &'a [IssueRef],
    /// The issues it made.
    pub(super) made: &'a [IssueRef],
}

/// What a tracker says of an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Open,
    Closed,
    /// It couldn't be read: it counts as open.
    Unread,
}

/// The issues `run` made that nobody will do any more: those it made, but for the ones it worked
/// on, once it ended without finishing and every issue it worked on is closed. None for a run
/// that named no issue.
pub(super) fn to_close(run: &Ended, state: impl Fn(&IssueRef) -> State) -> Vec<IssueRef> {
    let same = |a: &IssueRef, b: &IssueRef| a.url.eq_ignore_ascii_case(&b.url);
    if run.finished
        || run.resumed
        || run.work.is_empty()
        || run.work.iter().any(|issue| state(issue) != State::Closed)
    {
        return Vec::new();
    }
    let worked_on = |issue: &IssueRef| run.work.iter().any(|w| same(w, issue));
    run.made
        .iter()
        .filter(|issue| !worked_on(issue))
        .cloned()
        .collect()
}

/// Where an issue or a work item is, see [`place`] and [`boards::place`].
pub(super) fn at(issue: &IssueRef) -> Option<Place> {
    place(issue).or_else(|| boards::place(issue))
}

/// Where the issues or work items `run` was tracked on are.
fn all_places(run: &TrackedRun) -> impl Iterator<Item = Place> + '_ {
    let items = run.issue.iter().chain(run.steps.values());
    places_of(run).chain(items.filter_map(boards::place))
}

/// An ended run whose issues close once those it worked on are.
#[derive(Debug, Clone)]
struct Candidate {
    id: String,
    plan: Option<u64>,
    tracked: TrackedRun,
    /// The Azure DevOps project it was tracked in; none for GitHub.
    project: Option<BoardsProject>,
    /// The issue it was tracked on, where the comment goes.
    record: IssueRef,
    work: Vec<IssueRef>,
    close: Vec<IssueRef>,
    /// Itself and the runs it resumes, one after the other.
    mine: Vec<String>,
    /// The other saved runs tracked on some of `close`, as one that took a step's issue over:
    /// they ended without finishing too.
    others: BTreeSet<String>,
    /// The issues `others` worked on: `close` stays open while one of them is.
    after: Vec<IssueRef>,
}

impl Candidate {
    /// The issues that must all be closed before what it made closes.
    fn waits_for(&self) -> impl Iterator<Item = &IssueRef> {
        self.work.iter().chain(&self.after)
    }

    /// The runs whose resume may take up what it closes: itself, those it resumes, and those that
    /// share its issues.
    fn sharing(&self) -> impl Iterator<Item = &String> {
        self.mine.iter().chain(&self.others)
    }

    /// The host and repository of its issue.
    fn repo(&self) -> (String, String) {
        let (host, repo) = self.record.location().unwrap_or_default();
        (host.to_ascii_lowercase(), repo.to_owned())
    }

    /// How the feed names `issues`, of those it made.
    fn names<'i>(&self, issues: impl IntoIterator<Item = &'i IssueRef>) -> String {
        let name = |issue: &IssueRef| match self.project {
            Some(_) => format!("Task #{}", issue.number),
            None => reference(issue, None),
        };
        let names: Vec<String> = issues.into_iter().map(name).collect();
        names.join(", ")
    }

    /// What its issues close as, in the feed.
    fn closed_as(&self) -> &'static str {
        match self.project {
            Some(_) => "as work that won't be done",
            None => "as not planned",
        }
    }
}

/// The saved runs of `profile` (only `only`, if given) whose issues close once those they worked
/// on are: they ended without finishing, nothing resumed them or is about to, and they made
/// issues that no other run works on or finished. Reads files only. The caller keeps resumes of
/// the runs `kept_out` out itself (see [`ResumeHold::keep_out`]).
fn candidates(
    profile: &Profile,
    index: &Arc<RunIndex>,
    only: Option<&str>,
    kept_out: &[String],
) -> Result<Vec<Candidate>> {
    // Read before the saved runs: one that ends meanwhile is saved before it stops going.
    let going = profile.runs_in_progress_dir();
    let busy = Busy::read(&going);
    let runs = index.kept().1;
    let resumed: HashSet<&str> = runs
        .iter()
        .filter_map(|(_, run)| run.summary.resumes.as_deref())
        .collect();
    let mut found: Vec<Candidate> = runs
        .iter()
        .filter(|(id, _)| only.is_none_or(|only| only == id))
        .filter_map(|(id, run)| candidate(id, run, resumed.contains(id.as_str())))
        .collect();
    if found.is_empty() {
        return Ok(found);
    }
    let busy = busy?;
    // The owner may have changed the setting since the agent started.
    let reloaded = profile.reload();
    let profile = reloaded.as_ref().unwrap_or(profile);
    let (mut waiting, mut finished) = (BTreeSet::new(), BTreeSet::new());
    let mut waiting_runs = HashSet::new();
    for (id, run) in &runs {
        if let Some(tracked) = run.superseding.succeeded() {
            finished.extend(all_places(tracked));
        } else if !resumed.contains(id.as_str())
            && waits_to_resume(profile, id, run, kept_out.contains(id))
        {
            waiting_runs.insert(id.as_str());
            let tracked = run.superseding.unfinished().map(|(tracked, _)| tracked);
            waiting.extend(tracked.into_iter().flat_map(all_places));
        }
    }
    // And again: a resume that starts meanwhile is kept there before its ticket goes.
    let busy = [busy, Busy::read(&going)?];
    found.retain_mut(|run| {
        // What a later run finished is that run's.
        run.close
            .retain(|issue| at(issue).is_some_and(|at| !finished.contains(&at)));
        let in_use = |issue: &IssueRef| {
            busy.iter().any(|busy| busy.has(issue))
                || at(issue).is_some_and(|at| waiting.contains(&at))
        };
        !run.close.is_empty()
            && !busy.iter().any(|busy| busy.is_going(&run.id))
            && !waiting_runs.contains(run.id.as_str())
            && !run.close.iter().any(in_use)
    });
    let unfinished = Unfinished::of(&runs);
    found.retain_mut(|run| unfinished.share(run));
    Ok(found)
}

/// The saved runs that ended without finishing, by the issues they share with others.
struct Unfinished<'a> {
    /// The run each run resumes, by ID.
    resumes: HashMap<&'a str, &'a str>,
    work: HashMap<&'a str, &'a Work>,
    /// Those that work on each issue.
    works_on: HashMap<Place, Vec<&'a str>>,
    /// Those tracked on each issue, as their own or a step's.
    tracked_on: HashMap<Place, Vec<&'a str>>,
}

impl<'a> Unfinished<'a> {
    fn of(runs: &'a [(String, Arc<IndexedRun>)]) -> Self {
        let mut all = Self {
            resumes: HashMap::new(),
            work: HashMap::new(),
            works_on: HashMap::new(),
            tracked_on: HashMap::new(),
        };
        for (id, run) in runs {
            if let Some(resumes) = run.summary.resumes.as_deref() {
                all.resumes.insert(id, resumes);
            }
            let Some((tracked, work)) = run.superseding.unfinished() else {
                continue;
            };
            all.work.insert(id, work);
            for at in work.all.iter().filter_map(at) {
                all.works_on.entry(at).or_default().push(id);
            }
            for at in all_places(tracked) {
                all.tracked_on.entry(at).or_default().push(id);
            }
        }
        all
    }

    /// Leaves out of what `run` closes the issues another run worked on, and notes the runs that
    /// share the rest and what those worked on. False when nothing is left to close, or what one
    /// of them worked on isn't known.
    fn share(&self, run: &mut Candidate) -> bool {
        let mut mine = vec![run.id.clone()];
        while let Some(before) = mine.last().and_then(|id| self.resumes.get(id.as_str())) {
            if mine.iter().any(|id| id == before) {
                break;
            }
            mine.push((*before).to_owned());
        }
        let others = |on: &HashMap<Place, Vec<&'a str>>, issue: &IssueRef| -> Vec<&'a str> {
            let ids = at(issue).and_then(|at| on.get(&at)).into_iter().flatten();
            ids.copied()
                .filter(|id| !mine.iter().any(|own| own == id))
                .collect()
        };
        run.close
            .retain(|issue| others(&self.works_on, issue).is_empty());
        let sharing: BTreeSet<&str> = run
            .close
            .iter()
            .flat_map(|issue| others(&self.tracked_on, issue))
            .collect();
        for id in &sharing {
            let work = self.work[id];
            if !work.named {
                return false;
            }
            run.after.extend(work.all.iter().cloned());
        }
        run.others = sharing.into_iter().map(str::to_owned).collect();
        run.mine = mine;
        !run.close.is_empty()
    }
}

/// Run `id` as a [`Candidate`], if its record alone says it may be one.
fn candidate(id: &str, run: &IndexedRun, resumed: bool) -> Option<Candidate> {
    let (tracked, work) = run.superseding.unfinished()?;
    let kept = tracked.closed_work.as_ref();
    if !work.named || kept.is_some_and(|kept| kept.done) {
        return None;
    }
    let record = tracked.issue.clone()?;
    let project = if tracked.in_boards() {
        Some(BoardsProject::parse(tracked.repo.as_deref()?).ok()?)
    } else {
        None
    };
    let home_of = |issue: &IssueRef| at(issue).map(|(host, repo, _)| (host, repo));
    let home = home_of(&record)?;
    let ended = Ended {
        finished: false,
        resumed,
        work: &work.all,
        made: kept.map_or(&tracked.made, |kept| &kept.close),
    };
    let mut close = to_close(&ended, |_| State::Closed);
    close.retain(|issue| home_of(issue).as_ref() == Some(&home));
    // The run closed it as done: if it is open, a person reopened it.
    close.retain(|issue| !tracked.done_tasks.contains(&issue.url));
    (!close.is_empty()).then(|| Candidate {
        id: id.to_owned(),
        plan: run.summary.plan,
        tracked: tracked.clone(),
        project,
        record,
        work: work.all.clone(),
        close,
        mine: Vec::new(),
        others: BTreeSet::new(),
        after: Vec::new(),
    })
}

/// Whether the boss resumes the ended run `id`, or is about to: by itself, or as its owner asked.
/// With `kept_out`, the caller holds the lock a resume would.
fn waits_to_resume(profile: &Profile, id: &str, run: &IndexedRun, kept_out: bool) -> bool {
    use crate::resume::{automatic, queued};
    let automatic = !profile.config.auto_resume_off && {
        // The boss writes its ticket some time after it saves the run (see [`TICKET_WAIT`]).
        let ended = run.superseding.finished_unix();
        let just_ended = unix_now().saturating_sub(ended) < TICKET_WAIT.as_secs();
        automatic::pending(profile, id) || (just_ended && run.auto_resume.is_some())
    };
    automatic
        || !matches!(queued::queued(profile, id), Ok(None))
        || !kept_out && crate::resume::is_held(&profile.runs_dir(), id)
}

/// What a tracker is reached with.
#[async_trait]
pub(super) trait Accounts: Sync {
    async fn api(&self, config: &TrackerConfig) -> Result<Arc<dyn Api>>;

    async fn boards(&self, project: &BoardsProject) -> Result<boards::Look>;
}

#[async_trait]
impl Accounts for Profile {
    async fn api(&self, config: &TrackerConfig) -> Result<Arc<dyn Api>> {
        Ok(config.api(self).await?)
    }

    async fn boards(&self, project: &BoardsProject) -> Result<boards::Look> {
        boards::Look::connect(self, project).await
    }
}

/// Whether `a` and `b` call GitHub with one account.
fn same_account(a: &Arc<dyn Api>, b: &Arc<dyn Api>) -> bool {
    if Arc::ptr_eq(a, b) {
        return true;
    }
    match (a.account(), b.account()) {
        (Some(a), Some(b)) => {
            a.host.eq_ignore_ascii_case(&b.host)
                && a.user.eq_ignore_ascii_case(&b.user)
                && a.token == b.token
        }
        _ => false,
    }
}

/// Closes the issues that the ended run `run_id` of `profile` made, if it ended without finishing
/// and those it worked on are closed (see [`closed_work`](self)); how many it closed. What went
/// wrong with the tracker goes to `notify` and is tried again by [`close_ended_runs`].
pub async fn close_ended_run(
    profile: &Profile,
    run_id: &str,
    notify: &(dyn Fn(&str, String) + Sync),
) -> Result<usize> {
    pass(profile, profile, Some(run_id), notify).await
}

/// [`close_ended_run`] for `run`, which just ended in a terminal: what it says goes there.
pub async fn close_what_ended(profile: &Profile, run: &RunRecord) {
    if run.tracked.is_none() {
        return;
    }
    let notify = |_: &str, message: String| eprintln!("{message}");
    if let Err(e) = close_ended_run(profile, &run.id, &notify).await {
        eprintln!("Tracker: closing what run {} left: {e:#}", run.id);
    }
}

/// [`close_ended_run`] for every saved run of `profile`.
pub(crate) async fn close_ended_runs(profile: &Profile, notify: &Notify<'_>) -> Result<usize> {
    pass(profile, profile, None, notify).await
}

pub(super) async fn pass(
    profile: &Profile,
    accounts: &dyn Accounts,
    only: Option<&str>,
    notify: &Notify<'_>,
) -> Result<usize> {
    let index = RunIndex::open(&profile.runs_dir());
    let runs = find(profile, &index, only, Vec::new()).await?;
    if runs.is_empty() {
        return Ok(0);
    }
    let mut pass = Pass {
        profile,
        index,
        accounts,
        notify,
        apis: BTreeMap::new(),
        trackers: HashMap::new(),
        looks: HashMap::new(),
    };
    let in_boards = pass.board_states(&runs).await;
    let states = pass.states(&runs).await;
    let mut closed = 0;
    for (run, states) in runs.iter().zip(states) {
        let work: Vec<IssueRef> = run.waits_for().cloned().collect();
        let ended = Ended {
            finished: false,
            resumed: false,
            work: &work,
            made: &run.close,
        };
        let state = |issue: &IssueRef| {
            let known = at(issue).and_then(|at| states.get(&at).or(in_boards.get(&at)).copied());
            known.unwrap_or(State::Unread)
        };
        if to_close(&ended, state).is_empty() {
            continue;
        }
        match pass.act(run).await {
            Ok(n) => closed += n,
            Err(e) => eprintln!("Tracker: closing what run {} left: {e:#}", run.id),
        }
    }
    Ok(closed)
}

/// [`candidates`], off the async threads.
async fn find(
    profile: &Profile,
    index: &Arc<RunIndex>,
    only: Option<&str>,
    kept_out: Vec<String>,
) -> Result<Vec<Candidate>> {
    let (profile, index, only) = (profile.clone(), index.clone(), only.map(str::to_owned));
    tokio::task::spawn_blocking(move || candidates(&profile, &index, only.as_deref(), &kept_out))
        .await?
}

/// The issues one account reads the states of: its API, and where they are.
struct Asked {
    host: String,
    api: Arc<dyn Api>,
    issues: BTreeSet<Place>,
}

type TrackerKey = (String, String, Option<(String, u64)>);

/// One look at the ended runs, with what it connected to.
struct Pass<'a> {
    profile: &'a Profile,
    /// Held for the whole pass: without the web UI nothing else keeps it open, and each
    /// [`Pass::still`] would read every saved run again.
    index: Arc<RunIndex>,
    accounts: &'a dyn Accounts,
    notify: &'a Notify<'a>,
    /// By host and repository, in lower case: none if it can't be reached.
    apis: BTreeMap<(String, String), Option<Arc<dyn Api>>>,
    /// Or why it can't connect.
    trackers: HashMap<TrackerKey, Result<Tracker, String>>,
    /// By Azure DevOps project, in lower case: or why it can't connect.
    looks: HashMap<String, Result<Arc<boards::Look>, String>>,
}

impl Pass<'_> {
    fn config(&self, run: &Candidate) -> Result<TrackerConfig> {
        let (host, repo) = run.repo();
        let (_, mut config) = Slot::for_repo(self.profile, &repo, &host, Slot::Main)?;
        let board = run.tracked.board.as_deref();
        config.project = board.and_then(|url| parse_project(url, &host).ok());
        Ok(config)
    }

    /// The API of `run`'s tracker.
    async fn api(&mut self, run: &Candidate) -> Result<Arc<dyn Api>> {
        let config = self.config(run)?;
        let key = (config.host.clone(), config.repo.to_ascii_lowercase());
        if let Some(known) = self.apis.get(&key) {
            return known.clone().context("its account can't be reached");
        }
        let api = self.accounts.api(&config).await;
        self.apis.insert(key, api.as_ref().ok().cloned());
        api
    }

    /// The states of the issues each of `runs` waits for, by where they are: one request for all
    /// the runs of an account. Those it couldn't read are missing, and so are Azure Boards'.
    async fn states(&mut self, runs: &[Candidate]) -> Vec<HashMap<Place, State>> {
        let mut asked: Vec<Asked> = Vec::new();
        let mut elsewhere = HashMap::new();
        // Which of `asked` reads each issue, by run.
        let mut by_run: Vec<Vec<(usize, Place)>> = Vec::new();
        for run in runs {
            let mut places = Vec::new();
            if run.project.is_some() {
                by_run.push(places);
                continue;
            }
            let (host, home) = run.repo();
            match self.api(run).await {
                Ok(own) => {
                    let work = run.waits_for().filter_map(place);
                    for at in work.filter(|at| at.0 == host) {
                        let api = if at.1.eq_ignore_ascii_case(&home) {
                            Some(own.clone())
                        } else {
                            let key = (host.clone(), home.to_ascii_lowercase(), at.1.clone());
                            if !elsewhere.contains_key(&key) {
                                let other = own.of_repo(&at.1).await.ok();
                                let other = other.map(|o| o.unwrap_or_else(|| own.clone()));
                                elsewhere.insert(key.clone(), other);
                            }
                            elsewhere[&key].clone()
                        };
                        let Some(api) = api else { continue };
                        let known = asked
                            .iter()
                            .position(|a| a.host == host && same_account(&a.api, &api));
                        let index = known.unwrap_or_else(|| {
                            asked.push(Asked {
                                host: host.clone(),
                                api,
                                issues: BTreeSet::new(),
                            });
                            asked.len() - 1
                        });
                        asked[index].issues.insert(at.clone());
                        places.push((index, at));
                    }
                }
                Err(e) => eprintln!("Tracker: reading the issues of run {}: {e:#}", run.id),
            }
            by_run.push(places);
        }
        let mut read = Vec::new();
        for asked in &asked {
            read.push(asked.read().await);
        }
        by_run
            .into_iter()
            .map(|places| {
                let known =
                    |(index, at): (usize, Place)| Some((at.clone(), *read[index].get(&at)?));
                places.into_iter().filter_map(known).collect()
            })
            .collect()
    }

    /// `project`'s work items, connected to once.
    async fn look(&mut self, project: &BoardsProject) -> Result<Arc<boards::Look>> {
        let key = project.name().to_lowercase();
        if !self.looks.contains_key(&key) {
            let look = self.accounts.boards(project).await;
            let look = look.map(Arc::new).map_err(|e| format!("{e:#}"));
            self.looks.insert(key.clone(), look);
        }
        self.looks[&key].clone().map_err(|why| anyhow!(why))
    }

    /// The states of the work items those of `runs` in Azure Boards worked on, by where they
    /// are: one query for all the runs of a project. Those it couldn't read are missing.
    async fn board_states(&mut self, runs: &[Candidate]) -> HashMap<Place, State> {
        let mut asked: BTreeMap<String, (&BoardsProject, BTreeSet<Place>)> = BTreeMap::new();
        for run in runs {
            let Some(project) = &run.project else {
                continue;
            };
            let project = asked
                .entry(project.name().to_lowercase())
                .or_insert_with(|| (project, BTreeSet::new()));
            project.1.extend(run.waits_for().filter_map(boards::place));
        }
        let mut states = HashMap::new();
        for (project, places) in asked.into_values() {
            let ids: Vec<u64> = places.iter().map(|at| at.2).collect();
            let read = match self.look(project).await {
                Ok(look) => look.states(&ids).await,
                Err(e) => Err(e),
            };
            match read {
                Ok(read) => states.extend(places.into_iter().filter_map(|at| {
                    let state = read.get(&at.2)?.state;
                    Some((at, state))
                })),
                Err(e) => eprintln!(
                    "Tracker: reading the work items ended runs worked on in {project}: {e:#}"
                ),
            }
        }
        states
    }

    /// Closes what `run` left, as far as its tracker lets it now, and keeps what is left to do in
    /// its record; how many issues it closed.
    async fn act(&mut self, run: &Candidate) -> Result<usize> {
        let dir = self.profile.runs_dir();
        crate::profile::validate_name(&run.id)?;
        // A manual sync, the timer and the end of the run may see it at once.
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(&run.id).join("settling.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Ok(0),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        // Until the last change is made and saved: a resume that started between them would
        // reopen issues that a later one closes. So would one of another run that shares them.
        let mut kept_out = Vec::new();
        for id in run.sharing() {
            crate::profile::validate_name(id)?;
            // An earlier run whose record is gone can't be resumed.
            if !dir.join(id).is_dir() {
                continue;
            }
            let Some(hold) = ResumeHold::keep_out(&dir, id)? else {
                return Ok(0);
            };
            kept_out.push(hold);
        }
        let saved = RunRecord::load(&dir, &run.id)?.tracked;
        let saved = saved.context("no tracking record")?.closed_work;
        if saved.as_ref().is_some_and(|saved| saved.done) {
            return Ok(0);
        }
        let again = saved.is_some();
        let mut kept = saved.unwrap_or_else(|| ClosedWork {
            close: run.close.clone(),
            since: unix_now(),
            ..ClosedWork::default()
        });
        // A later run may have finished some of them since.
        kept.close.retain(|issue| run.close.contains(issue));
        if !again {
            // Kept before the tracker is told anything: a restart then looks for its comment.
            self.save(run, &kept, None).await?;
        }
        let before = kept.clone();
        let mut closed = Vec::new();
        let result = match &run.project {
            Some(project) => {
                self.close_tasks(run, project, &mut kept, again, &mut closed)
                    .await
            }
            None => self.close(run, &mut kept, again, &mut closed).await,
        };
        let mut note = None;
        match result {
            Ok(why) => {
                note = why;
                kept.problem = None;
            }
            Err(e) => {
                let why = safe(&format!("{e:#}"), 500);
                let left = run.names(&kept.close);
                if unix_now().saturating_sub(kept.since) >= RETRY.as_secs() {
                    kept.done = true;
                    note = Some(format!(
                        "Left {left} open after {} days of retries: {why}; close by hand what \
                         isn't planned any more",
                        RETRY.as_secs() / (24 * 60 * 60)
                    ));
                } else if !held_back(&e) && kept.problem.as_ref() != Some(&why) {
                    (self.notify)(
                        "warn",
                        format!(
                            "Tracker: run {}: closing {left} {}: {why}",
                            run.id,
                            run.closed_as()
                        ),
                    );
                    kept.problem = Some(why);
                }
            }
        }
        if let Some(note) = &note {
            (self.notify)("warn", format!("Tracker: run {}: {note}", run.id));
        }
        if !closed.is_empty() {
            (self.notify)(
                "info",
                format!(
                    "Tracker: run {} ended without finishing and what it worked on is closed, so \
                     {} closed {}",
                    run.id,
                    run.names(&closed),
                    run.closed_as()
                ),
            );
        }
        if kept != before || note.is_some() {
            self.save(run, &kept, note).await?;
        }
        Ok(closed.len())
    }

    /// Says on `run`'s issue why its issues close, then closes those still open; adds the ones it
    /// closed to `closed`. Answers why it gave up on them, if it did.
    async fn close(
        &mut self,
        run: &Candidate,
        kept: &mut ClosedWork,
        again: bool,
        closed: &mut Vec<IssueRef>,
    ) -> Result<Option<String>> {
        let tracker = self.tracker(run).await?;
        let numbers: Vec<u64> = kept
            .close
            .iter()
            .chain([&run.record])
            .map(|issue| issue.number)
            .collect();
        let (found, missing) = tracker
            .find_issues_in(&tracker.config.repo, &numbers)
            .await?;
        // Whether `read` has the number of an issue it made, but is another one.
        let another = |issue: &IssueRef, read: &Issue| {
            let made = run.tracked.made_ids.get(&issue.url);
            made.is_some_and(|id| *id != read.id)
        };
        let mut open = Vec::new();
        let mut taken_over = Vec::new();
        for issue in &kept.close {
            match found.get(&issue.number) {
                Some(read) => {
                    if another(issue, read) {
                        continue;
                    }
                    let accepted = run.tracked.accepted_reopens.get(&read.id);
                    if !read.open || read.reopened_since(accepted) {
                        continue;
                    }
                    if tracker.in_use(read) {
                        return Ok(None);
                    }
                    let by = run_of_step_issue(&read.body).filter(|_| *issue != run.record);
                    let known =
                        |by: &str| run.others.contains(by) || run.mine.iter().any(|id| id == by);
                    if let Some(by) = by.filter(|by| !known(by)) {
                        taken_over.push(format!("run `{by}` took {} over", reference(issue, None)));
                    }
                }
                None => {
                    let why = &missing[&issue.number];
                    if why.gone {
                        continue;
                    }
                    bail!("could not read {}: {why}", reference(issue, None));
                }
            }
            open.push(issue.clone());
        }
        kept.close = open;
        if kept.close.is_empty() {
            kept.done = true;
            return Ok(None);
        }
        if !taken_over.is_empty() {
            // What that run worked on isn't known here, as when it is another machine's.
            if unix_now().saturating_sub(kept.since) < RETRY.as_secs() {
                return Ok(None);
            }
            kept.done = true;
            return Ok(Some(format!(
                "Left {} open: {}, and has no record here; close by hand what isn't planned any \
                 more",
                run.names(&kept.close),
                taken_over.join(", ")
            )));
        }
        if !kept.said {
            let record = found.get(&run.record.number);
            let Some(record) = record.filter(|read| !another(&run.record, read)) else {
                if let Some(why) = missing.get(&run.record.number).filter(|why| !why.gone) {
                    bail!("could not read {}: {why}", reference(&run.record, None));
                }
                kept.done = true;
                return Ok(Some(format!(
                    "Left the issues it made open: {}, where it was tracked, no longer exists",
                    reference(&run.record, None)
                )));
            };
            let marker = format!("{CLOSED_WORK}{} -->", run.id);
            if !again || !tracker.has_comment(run.record.number, &marker).await? {
                if !self.still(run, kept).await? {
                    return Ok(None);
                }
                let body = format!("{}\n\n{marker}", comment(run, &kept.close));
                let said = vec![tracking_comment(&record.id, &body)];
                let said = tracker.run_ops("ClosedWork", said).await.pop();
                said.context("no reply to the comment")??;
            }
            kept.said = true;
            self.save(run, kept, None).await?;
        }
        // The comment may have waited for GitHub's limit.
        let taken = |issue: &IssueRef| tracker.in_use(&found[&issue.number]);
        if !self.still(run, kept).await? || kept.close.iter().any(taken) {
            return Ok(None);
        }
        // Its own issue last, after those under it.
        let mut order = kept.close.clone();
        order.sort_by_key(|issue| *issue == run.record);
        let (mut ops, mut on) = (Vec::new(), Vec::new());
        for issue in &order {
            let read = &found[&issue.number];
            ops.push(op(
                "closeIssue",
                "CloseIssueInput",
                json!({ "issueId": read.id, "stateReason": "NOT_PLANNED" }),
            ));
            on.push((issue, true));
            let item = read.item.as_deref();
            if let Some(done) = item.and_then(|item| tracker.status_op(item, Status::Done)) {
                ops.push(done);
                on.push((issue, false));
            }
        }
        let mut failed = Vec::new();
        let results = tracker.run_ops("CloseClosedWork", ops).await;
        for ((issue, closes), result) in on.into_iter().zip(results) {
            let error = result.err().map(|e| format!("{e:#}"));
            match (closes, error) {
                (true, Some(why)) if !why.to_lowercase().contains("already") => {
                    failed.push(format!("{}: {why}", reference(issue, None)));
                }
                (true, _) => {
                    kept.close.retain(|left| left != issue);
                    closed.push(issue.clone());
                }
                (false, Some(why)) => (self.notify)(
                    "warn",
                    format!(
                        "Tracker: updating {} on the board: {}",
                        reference(issue, None),
                        safe(&why, 500)
                    ),
                ),
                (false, None) => {}
            }
        }
        if !failed.is_empty() {
            bail!("{}", failed.join("; "));
        }
        kept.done = true;
        Ok(None)
    }

    /// [`Pass::close`] in Azure Boards' `project`: says on the work item `run`'s plan names why
    /// its Tasks close, then moves those still open to the state of work that won't be done.
    async fn close_tasks(
        &mut self,
        run: &Candidate,
        project: &BoardsProject,
        kept: &mut ClosedWork,
        again: bool,
        closed: &mut Vec<IssueRef>,
    ) -> Result<Option<String>> {
        let look = self.look(project).await?;
        let items = kept.close.iter().chain([&run.record]);
        let ids: Vec<u64> = items.map(|item| item.number).collect();
        let read = look.states(&ids).await?;
        let Some(record) = read
            .get(&run.record.number)
            .filter(|record| record.state == State::Closed)
        else {
            // Reopened since the pass read it.
            return Ok(None);
        };
        let closed_already =
            |task: &IssueRef| read.get(&task.number).map(|read| read.state) == Some(State::Closed);
        kept.close.retain(|task| !closed_already(task));
        // Its state changed since the first try, as when that closed it but its answer was lost,
        // and a person reopened it.
        let reopened = |task: &IssueRef| {
            let now = read.get(&task.number).and_then(|r| r.changed.as_ref());
            matches!((kept.changed.get(&task.url), now), (Some(then), Some(now)) if then != now)
        };
        kept.close.retain(|task| !reopened(task));
        let (mut open, mut missing) = (Vec::new(), Vec::new());
        for task in &kept.close {
            match read.get(&task.number) {
                Some(read) if read.state == State::Open => open.push(task.clone()),
                Some(read) => bail!(
                    "could not tell whether Task #{} is open in state {}",
                    task.number,
                    read.name
                ),
                None => missing.push(task.clone()),
            }
        }
        let gone = (!missing.is_empty()).then(|| {
            format!(
                "Left {} as it is: it isn't in {project} any more, or the account can't read it",
                run.names(&missing)
            )
        });
        if open.is_empty() {
            kept.close.clear();
            kept.done = true;
            return Ok(gone);
        }
        let left = look.left().await?;
        let noted = kept.changed.len();
        for task in &open {
            if let Some(changed) = &read[&task.number].changed {
                let known = kept.changed.entry(task.url.clone());
                known.or_insert_with(|| changed.clone());
            }
        }
        if kept.changed.len() > noted {
            self.save(run, kept, None).await?;
        }
        if !kept.said {
            let name = run_name_first(run.plan, &run.id);
            let on = run.record.number;
            if !again || !look.has_said(on, &name).await? {
                if !self.still(run, kept).await? {
                    return Ok(None);
                }
                look.say(on, &name, &record.name, &open, &left).await?;
            }
            kept.said = true;
            self.save(run, kept, None).await?;
        }
        let mut failed = Vec::new();
        for task in open {
            // Each change takes az a while: the run may be resumed meanwhile.
            if !self.still(run, kept).await? {
                return Ok(None);
            }
            match look.close(task.number, &left).await {
                Ok(()) => {
                    kept.close.retain(|other| *other != task);
                    closed.push(task);
                }
                Err(e) => failed.push(format!("Task #{}: {e:#}", task.number)),
            }
        }
        if !failed.is_empty() {
            bail!("{}", failed.join("; "));
        }
        kept.close.clear();
        kept.done = true;
        Ok(gone)
    }

    /// `run`'s tracker, on the board it was on.
    async fn tracker(&mut self, run: &Candidate) -> Result<Tracker> {
        let config = self.config(run)?;
        let key = (
            config.host.clone(),
            config.repo.to_ascii_lowercase(),
            config.project.as_ref().map(|p| (p.owner.clone(), p.number)),
        );
        if !self.trackers.contains_key(&key) {
            let connected = match self.api(run).await {
                Ok(api) => Tracker::connect(api, config).await,
                Err(e) => Err(e),
            };
            let connected = connected.map_err(|e| format!("{e:#}"));
            self.trackers.insert(key.clone(), connected);
        }
        self.trackers[&key].clone().map_err(|why| anyhow!(why))
    }

    /// Whether `run`'s issues still are to close, as far as this machine knows: nobody resumed it
    /// meanwhile, or took one of them up.
    async fn still(&self, run: &Candidate, kept: &ClosedWork) -> Result<bool> {
        let kept_out = run.sharing().cloned().collect();
        let now = find(self.profile, &self.index, Some(&run.id), kept_out).await?;
        let same = |now: &Candidate| {
            now.others == run.others && kept.close.iter().all(|issue| now.close.contains(issue))
        };
        Ok(now.first().is_some_and(same))
    }

    /// Keeps `kept` in `run`'s record, and `note` with its closing problems.
    async fn save(&self, run: &Candidate, kept: &ClosedWork, note: Option<String>) -> Result<()> {
        let (dir, id, kept) = (self.profile.runs_dir(), run.id.clone(), kept.clone());
        tokio::task::spawn_blocking(move || {
            RunRecord::update_saved(&dir, &id, |record| {
                let tracked = record.tracked.as_mut().context("no tracking record")?;
                tracked.closed_work = Some(kept);
                let new = note.filter(|note| !tracked.close_problems.contains(note));
                tracked.close_problems.extend(new);
                Ok(true)
            })
        })
        .await?
    }
}

impl Asked {
    /// The states of its issues, but for those GitHub didn't answer.
    async fn read(&self) -> HashMap<Place, State> {
        let mut states = HashMap::new();
        let issues: Vec<&Place> = self.issues.iter().collect();
        for chunk in issues.chunks(STATES) {
            let mut repos: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
            for (_, repo, number) in chunk {
                repos.entry(repo).or_default().push(*number);
            }
            let parts: Vec<String> = repos
                .iter()
                .enumerate()
                .map(|(i, (repo, numbers))| {
                    let (owner, name) = repo.split_once('/').unwrap_or_default();
                    let issues: Vec<String> = numbers
                        .iter()
                        .map(|n| format!("n{n}: issue(number: {n}) {{ state }}"))
                        .collect();
                    format!(
                        "r{i}: repository(owner: {}, name: {}) {{ {} }}",
                        json!(owner),
                        json!(name),
                        issues.join(" ")
                    )
                })
                .collect();
            let query = format!("query WorkStates {{ {} }}", parts.join(" "));
            let reply = match self.api.graphql(&query, json!({})).await {
                Ok(reply) => reply,
                Err(e) => {
                    eprintln!("Tracker: reading the issues ended runs worked on: {e:#}");
                    continue;
                }
            };
            for (i, (repo, numbers)) in repos.iter().enumerate() {
                for n in numbers {
                    let state = reply.data.pointer(&format!("/r{i}/n{n}/state"));
                    let state = match state.and_then(Value::as_str) {
                        Some("CLOSED") => State::Closed,
                        Some("OPEN") => State::Open,
                        _ => continue,
                    };
                    states.insert((self.host.clone(), (*repo).to_owned(), *n), state);
                }
            }
        }
        states
    }
}

impl Tracker {
    /// Whether a comment with `marker` is on issue `n` of the tracker's repository, by the
    /// account or someone who can push there. An error if it isn't among the latest
    /// [`MAX_COMMENT_PAGES`] pages and there are older ones.
    async fn has_comment(&self, n: u64, marker: &str) -> Result<bool> {
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let mut before = Value::Null;
        for _ in 0..MAX_COMMENT_PAGES {
            let vars = json!({ "owner": owner, "name": name, "number": n, "before": before });
            let data = self.api.graphql(CONTINUATION_QUERY, vars).await?.ok()?;
            let comments = data
                .pointer("/repository/issue/comments")
                .with_context(|| format!("GitHub didn't return the comments on #{n}"))?;
            let nodes = comments.get("nodes").and_then(Value::as_array);
            let found = nodes.into_iter().flatten().any(|c| {
                let trusted = c["viewerDidAuthor"] == true
                    || matches!(
                        c["authorAssociation"].as_str(),
                        Some("OWNER" | "MEMBER" | "COLLABORATOR")
                    );
                trusted && c["body"].as_str().is_some_and(|b| b.contains(marker))
            });
            if found {
                return Ok(true);
            }
            if comments["pageInfo"]["hasPreviousPage"] != true {
                return Ok(false);
            }
            before = comments["pageInfo"]["startCursor"].clone();
            if before.is_null() {
                break;
            }
        }
        bail!(
            "could not read all the comments on #{n}, so whether one says why already isn't known"
        )
    }
}

/// `issue` as a comment in the repository `home` names it: `#N`, or `owner/repo#N` elsewhere.
fn reference(issue: &IssueRef, home: Option<&str>) -> String {
    match issue.location() {
        Some((_, repo)) if home.is_none_or(|home| !home.eq_ignore_ascii_case(repo)) => {
            format!("{repo}#{}", issue.number)
        }
        _ => format!("#{}", issue.number),
    }
}

/// Why `run`'s issues `close` close, as the comment on its issue says it.
fn comment(run: &Candidate, close: &[IssueRef]) -> String {
    let (_, home) = run.repo();
    let names = |issues: &[IssueRef]| -> Vec<String> {
        let name = |issue| reference(issue, Some(&home));
        issues.iter().map(name).collect()
    };
    let work = match names(&run.work).as_slice() {
        [one] => format!("the issue it worked on, {one}, is closed"),
        [first @ .., last] => format!(
            "the issues it worked on, {} and {last}, are closed",
            first.join(", ")
        ),
        [] => "the issue it worked on is closed".to_owned(),
    };
    let made = match names(close).as_slice() {
        [one] => format!("The issue it made for that is closed as not planned: {one}."),
        many => format!(
            "The issues it made for that are closed as not planned: {}.",
            many.join(", ")
        ),
    };
    format!(
        "⏹️ {} ended without finishing, and {work}, so what it left won't be done. {made}",
        run_name_first(run.plan, &run.id)
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;
    use crate::tracker::testing::{
        Fake, FakeIssue, config, linked_profile, running, said_by_tracking,
    };
    use crate::tracker::tracking::{start_planned, take_up_with};

    /// GitHub, counting every request it gets.
    struct GitHub {
        fake: Arc<Fake>,
        requests: AtomicUsize,
        /// An issue's comments never end: each page has older ones, and none is the boss's.
        endless_comments: AtomicBool,
        /// The run a resume tries to start of at each change, after the folder of the runs, and
        /// what each came to.
        resumes_of: std::sync::Mutex<Option<(std::path::PathBuf, &'static str)>>,
        resumes: std::sync::Mutex<Vec<Result<(), String>>>,
    }

    #[async_trait]
    impl Api for GitHub {
        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            self.requests.fetch_add(1, Ordering::Relaxed);
            let resumed = self.resumes_of.lock().unwrap().clone();
            if let Some((runs, id)) = resumed.filter(|_| query.starts_with("mutation")) {
                let resume = ResumeHold::of(&runs, id);
                let resume = resume.map(drop).map_err(|e| format!("{e:#}"));
                self.resumes.lock().unwrap().push(resume);
            }
            let mut reply = self.fake.graphql(query, variables).await?;
            if query == CONTINUATION_QUERY && self.endless_comments.load(Ordering::Relaxed) {
                reply.data["repository"]["issue"]["comments"] = json!({
                    "pageInfo": { "hasPreviousPage": true, "startCursor": "older" },
                    "nodes": [],
                });
            }
            Ok(reply)
        }

        fn working(&self) -> &WorkingIssues {
            self.fake.working()
        }
    }

    struct Reached(Arc<GitHub>);

    #[async_trait]
    impl Accounts for Reached {
        async fn api(&self, _: &TrackerConfig) -> Result<Arc<dyn Api>> {
            Ok(self.0.clone())
        }

        async fn boards(&self, project: &BoardsProject) -> Result<boards::Look> {
            bail!("no Azure Boards {project} here")
        }
    }

    /// A boss whose runs are tracked in acme/app, on the board of [`config`].
    struct Boss {
        _dir: tempfile::TempDir,
        profile: Profile,
        github: Arc<GitHub>,
        /// The repository its runs claim their issues in: one for each test, as claims are per
        /// process and tests run at once.
        claims: &'static str,
        told: std::sync::Mutex<Vec<String>>,
    }

    impl Boss {
        /// With the open issues `open`, which people filed.
        fn new(claims: &'static str, open: &[u64]) -> Self {
            let filed = |number: &u64| FakeIssue {
                number: *number,
                title: format!("Issue {number}"),
                open: true,
                body: "To do.".into(),
                ..FakeIssue::default()
            };
            let dir = tempfile::tempdir().unwrap();
            Self {
                profile: linked_profile(dir.path()),
                _dir: dir,
                github: Arc::new(GitHub {
                    fake: Fake::with(&open.iter().map(filed).collect::<Vec<_>>()),
                    requests: AtomicUsize::new(0),
                    endless_comments: AtomicBool::new(false),
                    resumes_of: std::sync::Mutex::default(),
                    resumes: std::sync::Mutex::default(),
                }),
                claims,
                told: std::sync::Mutex::default(),
            }
        }

        fn fake(&self) -> &Fake {
            &self.github.fake
        }

        fn repo(&self) -> TrackerConfig {
            TrackerConfig {
                repo: self.claims.into(),
                ..config()
            }
        }

        async fn start(&self, id: &str, text: &str) -> Tracking {
            let plan = Plan::parse(text).unwrap();
            let info = PlanInfo::default();
            let api = self.github.fake.clone();
            start_planned(api, self.repo(), &plan, id, "boss", None, &info)
                .await
                .unwrap()
        }

        /// Ends run `id` of plan `text`, every step in `state`, and saves its record.
        async fn end(
            &self,
            id: &str,
            text: &str,
            tracking: Tracking,
            state: &StepState,
            resumes: Option<&str>,
        ) -> TrackedRun {
            let plan = Plan::parse(text).unwrap();
            let mut states = BTreeMap::new();
            for step in &plan.steps {
                tracking.update(&step.id, state);
                states.insert(step.id.clone(), state.clone());
            }
            let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
            record.id = id.into();
            record.resumes = resumes.map(str::to_owned);
            let tracked = tracking.finish(&record).await;
            record.tracked = Some(tracked.clone());
            record.save(&self.profile.runs_dir()).unwrap();
            tracked
        }

        /// Runs plan `text` as run `id`, whose every step ends in `state`.
        async fn run(&self, id: &str, text: &str, state: &StepState) -> TrackedRun {
            let tracking = self.start(id, text).await;
            self.end(id, text, tracking, state, None).await
        }

        /// A look at every ended run, or at `only` as when it ends: how many issues it closed.
        async fn look(&self, only: Option<&str>) -> usize {
            let notify = |_: &str, message: String| self.told.lock().unwrap().push(message);
            let reached = Reached(self.github.clone());
            pass(&self.profile, &reached, only, &notify).await.unwrap()
        }

        fn set_open(&self, number: u64, open: bool) {
            let mut issues = self.fake().issues.lock().unwrap();
            issues.get_mut(&number).unwrap().open = open;
        }

        fn saved(&self, id: &str) -> TrackedRun {
            let run = RunRecord::load(&self.profile.runs_dir(), id).unwrap();
            run.tracked.unwrap()
        }

        fn change(&self, id: &str, change: impl FnOnce(&mut TrackedRun)) {
            RunRecord::update_saved(&self.profile.runs_dir(), id, |record| {
                change(record.tracked.as_mut().unwrap());
                Ok(true)
            })
            .unwrap();
        }

        /// A look that closes `closes` issues while a resume of run `id` tries to start at each
        /// of its changes: each is refused, and once the look is done one can start.
        async fn look_refuses_resumes_of(&self, id: &'static str, closes: usize) {
            let runs = self.profile.runs_dir();
            *self.github.resumes_of.lock().unwrap() = Some((runs.clone(), id));
            assert_eq!(self.look(None).await, closes);
            let resumes = self.github.resumes.lock().unwrap().clone();
            assert!(resumes.len() >= 2, "the comment and the closing");
            for resume in &resumes {
                let why = resume.as_ref().unwrap_err();
                assert!(why.contains("are being closed now"), "{why}");
            }
            assert!(ResumeHold::of(&runs, id).is_ok());
        }

        /// The issues closed as not planned, in order.
        fn not_planned(&self) -> Vec<u64> {
            let closed = self.fake().calls("closeIssue");
            let closed = closed.iter().filter(|c| c["stateReason"] == "NOT_PLANNED");
            closed
                .map(|c| c["issueId"].as_str().unwrap()[1..].parse().unwrap())
                .collect()
        }

        /// The comments that say why a run's issues closed: the issue each is on, and its text.
        fn said(&self) -> Vec<(String, String)> {
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            let comments = self.fake().calls("addComment");
            comments
                .iter()
                .map(|c| (text(&c["subjectId"]), text(&c["body"])))
                .filter(|(_, body)| body.contains(CLOSED_WORK))
                .collect()
        }
    }

    fn cancelled() -> StepState {
        StepState::Cancelled {
            peer: Some("worker".into()),
            by: "boss".into(),
            why: None,
        }
    }

    fn failed(machine_stop: Option<&str>) -> StepState {
        StepState::Failed {
            peer: Some("worker".into()),
            error: "The fix doesn't build.".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: machine_stop.map(str::to_owned),
            judged: None,
        }
    }

    fn at(number: u64) -> IssueRef {
        IssueRef {
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
        }
    }

    /// A plan on #10, on an issue of its own (#11 here) with one for its first step (#12).
    const STEP: &str = "check @worker:app Find what broke\n\
                        fix after check @worker:app issue=#10 Fix it";
    /// A plan tracked on #10, with an issue for its step (#11 here).
    const TRACK: &str = "track: #10\ncheck @worker:app Find what broke";

    /// #4674: the decision alone: a run's own issues close only once it ended without
    /// finishing, nothing resumes it, and every issue it worked on is closed; never one it
    /// worked on, and none when it named no issue or one couldn't be read.
    #[test]
    fn what_a_run_made_closes_only_once_all_it_worked_on_is_closed() {
        let made = [at(11), at(12), at(10)];
        let decide = |finished, resumed, work: &[u64], twenty: State| {
            let work: Vec<IssueRef> = work.iter().copied().map(at).collect();
            let run = Ended {
                finished,
                resumed,
                work: &work,
                made: &made,
            };
            let state = |issue: &IssueRef| match issue.number {
                20 => twenty,
                _ => State::Closed,
            };
            to_close(&run, state)
        };
        assert_eq!(decide(false, false, &[10], State::Open), [at(11), at(12)]);
        let both = decide(false, false, &[10, 20], State::Closed);
        assert_eq!(both, [at(11), at(12)]);
        assert!(decide(false, false, &[10, 20], State::Open).is_empty());
        assert!(decide(false, false, &[10, 20], State::Unread).is_empty());
        assert!(decide(false, false, &[], State::Closed).is_empty());
        assert!(decide(true, false, &[10], State::Closed).is_empty());
        assert!(decide(false, true, &[10], State::Closed).is_empty());
    }

    /// #4674: the issue a step works on was closed while the run went on, and the run is then
    /// cancelled: the look when it ends closes the run's own issue and its step's as not
    /// planned, the run's last, with one comment on the run's issue that names the closed one.
    #[tokio::test]
    async fn a_run_cancelled_after_its_issue_closed_closes_the_issues_it_made() {
        let boss = Boss::new("acme/closed-first", &[10]);
        let tracking = boss.start("r1", STEP).await;
        boss.set_open(10, false);
        let tracked = boss.end("r1", STEP, tracking, &cancelled(), None).await;
        assert_eq!(tracked.made, [at(11), at(12)]);
        assert!(boss.fake().open(11) && boss.fake().open(12));

        assert_eq!(boss.look(Some("r1")).await, 2);
        assert_eq!(boss.not_planned(), [12, 11]);
        assert_eq!(boss.fake().status(11).as_deref(), Some("Done"));
        assert_eq!(boss.fake().status(12).as_deref(), Some("Done"));
        let why = "⏹️ Run `r1` ended without finishing, and the issue it worked on, #10, is \
                   closed, so what it left won't be done. The issues it made for that are closed \
                   as not planned: #11, #12.\n\n<!-- proofkin:closed-work run=r1 -->";
        assert_eq!(boss.said(), [("I11".to_owned(), said_by_tracking(why))]);
        assert_eq!(boss.told.lock().unwrap().len(), 1);
    }

    /// #4674: a run on `track: #10` is cancelled while #10 is open: its step issue stays open,
    /// back to do. Once #10 is closed, a later look closes the step issue and comments on #10,
    /// which it doesn't change. A step issue a person reopens after that stays open.
    #[tokio::test]
    async fn an_issue_closed_after_its_run_was_cancelled_closes_the_step_issues_once() {
        let boss = Boss::new("acme/closed-later", &[10]);
        boss.run("r1", TRACK, &cancelled()).await;
        assert_eq!(boss.look(Some("r1")).await, 0);
        assert_eq!(boss.look(None).await, 0);
        assert!(boss.fake().open(11) && boss.said().is_empty());
        assert_eq!(boss.fake().status(11).as_deref(), Some("Todo"));

        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 1);
        assert_eq!(boss.not_planned(), [11]);
        let said = boss.said();
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].0, "I10");
        assert!(boss.fake().calls("reopenIssue").is_empty());

        boss.fake().reopen(11);
        assert_eq!(boss.look(None).await, 0);
        assert!(boss.fake().open(11));
        assert_eq!(boss.said().len(), 1);
    }

    /// #4674: a failed run's issues close too.
    #[tokio::test]
    async fn a_failed_runs_issues_close_once_its_issue_is_closed() {
        let boss = Boss::new("acme/failed", &[10]);
        boss.run("r1", STEP, &failed(None)).await;
        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 2);
        assert_eq!(boss.not_planned(), [12, 11]);
    }

    /// #4674: only what the run noted as it made it closes. An issue a person put under the
    /// run's issue stays open, and so does one the owner's own account filed there with a step
    /// issue's title and text; a run saved before runs noted what they made closes nothing.
    #[tokio::test]
    async fn an_issue_the_run_didnt_make_stays_as_it_is() {
        let boss = Boss::new("acme/not-made", &[10]);
        boss.run("r1", STEP, &cancelled()).await;
        boss.run("r2", STEP, &cancelled()).await;
        {
            let mut issues = boss.fake().issues.lock().unwrap();
            let step = issues[&12].clone();
            for (number, author, like) in [
                (50, ("U2", "bob"), FakeIssue::default()),
                (51, ("U1", "alice"), step),
            ] {
                let filed = FakeIssue {
                    number,
                    open: true,
                    parent: Some(11),
                    author: Some(author),
                    ..like
                };
                issues.insert(number, filed);
            }
        }
        let r2 = boss.saved("r2");
        let r2_issue = r2.issue.as_ref().unwrap().number;
        assert!(r2.made.contains(&at(r2_issue)));
        boss.change("r2", |tracked| tracked.made.clear());

        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 2);
        assert_eq!(boss.not_planned(), [12, 11]);
        assert!(boss.fake().open(50) && boss.fake().open(51) && boss.fake().open(r2_issue));
    }

    /// #4674: while one of the issues a run worked on is open, or can't be read, its issues
    /// stay open, back to do.
    #[tokio::test]
    async fn a_runs_issues_stay_while_one_it_worked_on_is_open() {
        let boss = Boss::new("acme/still-open", &[10, 20]);
        let text = "check @worker:app Find what broke\n\
                    fix after check @worker:app issue=#10 Fix it\n\
                    bill after check @worker:app issue=#20 Fix the invoices";
        let tracked = boss.run("r1", text, &cancelled()).await;
        assert_eq!(tracked.made, [at(21), at(22)]);
        let stays = async |why: &str| {
            assert_eq!(boss.look(None).await, 0, "{why}");
            assert!(boss.fake().open(21) && boss.fake().open(22), "{why}");
            assert_eq!(boss.fake().status(22).as_deref(), Some("Todo"), "{why}");
            assert!(boss.said().is_empty(), "{why}");
        };
        stays("both are open").await;
        boss.set_open(10, false);
        stays("one of two is open").await;
        let gone = boss.fake().issues.lock().unwrap().remove(&20).unwrap();
        stays("one can't be read").await;

        let closed = FakeIssue {
            open: false,
            ..gone
        };
        boss.fake().issues.lock().unwrap().insert(20, closed);
        assert_eq!(boss.look(None).await, 2);
    }

    /// #4674: another run that failed worked on a step issue of the run (`issue=#12`): that one
    /// stays open, and the run's others close.
    #[tokio::test]
    async fn an_issue_another_ended_run_worked_on_stays_open() {
        let boss = Boss::new("acme/named-by-another", &[10]);
        boss.run("r1", STEP, &cancelled()).await;
        let text = "fix @worker:app issue=#12 Find it first";
        boss.run("r2", text, &failed(None)).await;
        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 1);
        assert_eq!(boss.not_planned(), [11]);
        assert!(boss.fake().open(12));
        assert_eq!(boss.look(None).await, 0);
    }

    /// #4674: a later run took the step issue over and failed too: the issue stays open until
    /// all that run worked on is closed as well.
    #[tokio::test]
    async fn a_step_issue_a_later_run_took_over_waits_for_that_runs_work_too() {
        let boss = Boss::new("acme/taken-over", &[10, 20]);
        let r1 = boss.run("r1", TRACK, &cancelled()).await;
        let text = format!("{TRACK}\nbill after check @worker:app issue=#20 Fix the invoices");
        let r2 = boss.run("r2", &text, &failed(None)).await;
        assert_eq!(r1.made, [at(21)]);
        assert_eq!(r2.steps["check"], at(21));
        assert!(r2.made.is_empty());

        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 0);
        assert!(boss.fake().open(21));
        boss.set_open(20, false);
        assert_eq!(boss.look(None).await, 1);
        assert_eq!(boss.not_planned(), [21]);
    }

    /// #4674: the run that took the step issue over has no record here, as another machine's:
    /// the issue stays open, and after 7 days the feed says why, once. With that run's record,
    /// it closes.
    #[tokio::test]
    async fn a_step_issue_an_unknown_run_took_over_stays_open() {
        let boss = Boss::new("acme/taken-over-elsewhere", &[10]);
        boss.run("r1", TRACK, &cancelled()).await;
        boss.run("r2", TRACK, &cancelled()).await;
        let here = boss.profile.runs_dir().join("r2");
        let elsewhere = boss.profile.runs_dir().with_file_name("r2-elsewhere");
        std::fs::rename(&here, &elsewhere).unwrap();
        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 0);
        assert!(boss.fake().open(11) && boss.said().is_empty());
        assert!(!boss.saved("r1").closed_work.unwrap().done);
        assert!(boss.told.lock().unwrap().is_empty());

        boss.change("r1", |tracked| {
            tracked.closed_work.as_mut().unwrap().since -= RETRY.as_secs();
        });
        assert_eq!(boss.look(None).await, 0);
        assert_eq!(boss.look(None).await, 0);
        assert!(boss.fake().open(11) && boss.said().is_empty());
        let told = boss.told.lock().unwrap().clone();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains("run `r2` took acme/app#11 over"),
            "{told:?}"
        );

        std::fs::rename(&elsewhere, &here).unwrap();
        boss.change("r1", |tracked| tracked.closed_work = None);
        assert_eq!(boss.look(None).await, 1);
        assert_eq!(boss.not_planned(), [11]);
    }

    /// #4674: an issue that has the number of one the run made but another ID, as in a repository
    /// made again under the same name, stays open.
    #[tokio::test]
    async fn another_issue_with_the_number_of_one_the_run_made_stays_open() {
        let boss = Boss::new("acme/made-again", &[10]);
        let tracked = boss.run("r1", STEP, &cancelled()).await;
        let ids = [(at(11).url, "I11".to_owned()), (at(12).url, "I12".into())];
        assert_eq!(tracked.made_ids, BTreeMap::from(ids));
        boss.change("r1", |tracked| {
            tracked.made_ids.insert(at(12).url, "I12-before".into());
        });
        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 1);
        assert_eq!(boss.not_planned(), [11]);
        assert!(boss.fake().open(12));
    }

    /// #4674: a run the boss is about to resume is left alone: by itself, before and after its
    /// ticket is written, or as its owner queued; and so is one a terminal resumes.
    #[tokio::test]
    async fn a_run_waiting_to_be_resumed_is_left_alone() {
        let boss = Boss::new("acme/waiting", &[10]);
        boss.run("r1", STEP, &failed(Some("the worker went away")))
            .await;
        boss.set_open(10, false);
        assert_eq!(boss.look(Some("r1")).await, 0, "its ticket comes next");
        let ended_earlier = |secs: u64| {
            RunRecord::update_saved(&boss.profile.runs_dir(), "r1", |record| {
                record.finished_unix -= secs;
                Ok(true)
            })
            .unwrap();
        };
        // The models that write its retrospective and its lessons have 5 minutes each.
        ended_earlier(11 * 60);
        assert_eq!(boss.look(None).await, 0, "its ticket still comes");

        ended_earlier(2 * TICKET_WAIT.as_secs());
        let queued = json!({ "run": "r1", "ask": {}, "queued_unix": 1 });
        for (file, text) in [
            ("auto-resume.pending", String::new()),
            ("queued-resume.json", queued.to_string()),
        ] {
            let path = boss.profile.runs_dir().join("r1").join(file);
            std::fs::write(&path, text).unwrap();
            assert_eq!(boss.look(None).await, 0, "{file}");
            assert!(boss.not_planned().is_empty() && boss.said().is_empty());
            std::fs::remove_file(path).unwrap();
        }
        // As a resume in a terminal holds it, while another process looks.
        let hold = boss.profile.runs_dir().join("r1").join("resuming.lock");
        let hold = std::fs::File::create(hold).unwrap();
        hold.lock_shared().unwrap();
        assert_eq!(boss.look(None).await, 0, "a terminal resumes it");
        hold.unlock().unwrap();
        // Nothing resumes it after all.
        assert_eq!(boss.look(None).await, 2);
    }

    /// #4674: GitHub fails to close one issue: the next look closes it without a second
    /// comment, and the one after asks GitHub nothing. A boss that stopped right after it
    /// commented finds its comment again, and still closes the issues.
    #[tokio::test]
    async fn a_repeated_look_and_a_retry_post_no_second_comment() {
        let boss = Boss::new("acme/retried", &[10]);
        boss.run("r1", STEP, &cancelled()).await;
        boss.set_open(10, false);
        boss.fake().fail_closes.lock().unwrap().push(12);
        assert_eq!(boss.look(None).await, 1);
        assert!(boss.fake().open(12) && !boss.fake().open(11));
        assert_eq!(boss.saved("r1").closed_work.unwrap().close, [at(12)]);
        let told = boss.told.lock().unwrap().join("\n");
        assert!(told.contains("HTTP 502"), "{told}");

        assert_eq!(boss.look(None).await, 1);
        assert!(!boss.fake().open(12));
        assert_eq!(boss.said().len(), 1);
        let requests = boss.github.requests.load(Ordering::Relaxed);
        assert_eq!(boss.look(None).await, 0);
        assert_eq!(boss.github.requests.load(Ordering::Relaxed), requests);

        // As a boss that stopped between its comment and the closing left it.
        boss.set_open(11, true);
        boss.set_open(12, true);
        boss.change("r1", |tracked| {
            tracked.closed_work = Some(ClosedWork {
                close: vec![at(11), at(12)],
                since: unix_now(),
                ..ClosedWork::default()
            });
        });
        assert_eq!(boss.look(None).await, 2);
        assert_eq!(boss.said().len(), 1);
        assert!(boss.saved("r1").closed_work.unwrap().done);
    }

    /// #4674: a resume that would start while a look comments on and closes a run's issues is
    /// refused at each of its changes, so none closes what the resume reopened. Once the look is
    /// done, the run can be resumed.
    #[tokio::test]
    async fn a_resume_doesnt_start_while_a_look_closes_the_runs_issues() {
        let boss = Boss::new("acme/resumed-meanwhile", &[10]);
        boss.run("r1", STEP, &cancelled()).await;
        boss.set_open(10, false);
        boss.look_refuses_resumes_of("r1", 2).await;
    }

    /// #4674: so is a resume of a later run that took the step issue over, which would take that
    /// issue up again.
    #[tokio::test]
    async fn a_resume_of_a_run_that_took_an_issue_over_doesnt_start_while_a_look_closes_it() {
        let boss = Boss::new("acme/taken-over-resumed", &[10]);
        let r1 = boss.run("r1", TRACK, &cancelled()).await;
        let r2 = boss.run("r2", TRACK, &failed(None)).await;
        assert_eq!((r1.made, r2.made), (vec![at(11)], Vec::new()));
        assert_eq!(r2.steps["check"], at(11));
        boss.set_open(10, false);
        boss.look_refuses_resumes_of("r2", 1).await;
        assert_eq!(boss.not_planned(), [11]);
    }

    /// #4674: so is a second resume, as from a terminal, of the run that the ended one resumed:
    /// both are tracked on the same issues.
    #[tokio::test]
    async fn a_second_resume_of_an_earlier_run_doesnt_start_while_a_look_closes_its_issues() {
        let boss = Boss::new("acme/resumed-twice", &[10]);
        let r1 = boss.run("r1", TRACK, &cancelled()).await;
        let tracking = boss.start("r2", TRACK).await;
        boss.end("r2", TRACK, tracking, &cancelled(), Some("r1"))
            .await;
        // As a resume keeps what the run it resumes made.
        boss.change("r2", |tracked| tracked.made = r1.made);
        boss.set_open(10, false);
        boss.look_refuses_resumes_of("r1", 1).await;
        assert_eq!(boss.not_planned(), [11]);
    }

    /// #4674: a boss that stopped right after it commented can't read all the comments on the
    /// run's issue: it neither comments again nor closes anything, says so, and tries again.
    #[tokio::test]
    async fn an_unfinished_search_for_the_comment_posts_no_second_one() {
        let boss = Boss::new("acme/many-comments", &[10]);
        boss.run("r1", STEP, &cancelled()).await;
        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 2);
        boss.set_open(11, true);
        boss.set_open(12, true);
        boss.change("r1", |tracked| {
            tracked.closed_work = Some(ClosedWork {
                close: vec![at(11), at(12)],
                since: unix_now(),
                ..ClosedWork::default()
            });
        });
        boss.github.endless_comments.store(true, Ordering::Relaxed);
        assert_eq!(boss.look(None).await, 0);
        assert!(boss.fake().open(11) && boss.fake().open(12));
        assert_eq!(boss.said().len(), 1);
        let told = boss.told.lock().unwrap().join("\n");
        assert!(told.contains("could not read all the comments"), "{told}");

        boss.github.endless_comments.store(false, Ordering::Relaxed);
        assert_eq!(boss.look(None).await, 2);
        assert_eq!(boss.said().len(), 1);
    }

    /// #4674: a look asks GitHub as much for eight ended runs, each waiting for another issue,
    /// as for one: the states of all their issues come in one request.
    #[tokio::test]
    async fn a_look_asks_github_no_more_for_more_ended_runs() {
        let work: Vec<u64> = (10..18).collect();
        let boss = Boss::new("acme/many", &work);
        let mut asked = Vec::new();
        for (i, number) in work.iter().enumerate() {
            let text = format!("track: #{number}\ncheck @worker:app Find what broke");
            boss.run(&format!("r{i}"), &text, &cancelled()).await;
            let before = boss.github.requests.load(Ordering::Relaxed);
            assert_eq!(boss.look(None).await, 0);
            asked.push(boss.github.requests.load(Ordering::Relaxed) - before);
        }
        assert_eq!(asked, [1; 8]);
        let states = boss.fake().calls("WorkStates");
        let last = states.last().unwrap().as_str().unwrap();
        for number in work {
            assert!(last.contains(&format!("issue(number: {number})")), "{last}");
        }
    }

    /// #4674: resuming a run whose issues were closed reopens them, and they stay open while
    /// the resumed run goes. When that run ends the same way, its end closes them again, with a
    /// comment of its own.
    #[tokio::test]
    async fn resuming_the_run_afterwards_reopens_its_issues() {
        let boss = Boss::new("acme/resumed", &[10]);
        let tracked = boss.run("r1", STEP, &cancelled()).await;
        boss.set_open(10, false);
        assert_eq!(boss.look(None).await, 2);

        let info = PlanInfo {
            resumes: Some(Resumed {
                run: "r1".into(),
                ..Resumed::default()
            }),
            ..PlanInfo::default()
        };
        let plan = Plan::parse(STEP).unwrap();
        let resumed = take_up_with(
            boss.github.fake.clone(),
            boss.repo(),
            &plan,
            "r2",
            "boss",
            None,
            &tracked,
            &info,
        )
        .await
        .unwrap();
        let going = boss.profile.runs_in_progress_dir();
        std::fs::create_dir_all(&going).unwrap();
        let progress = json!({
            "run_id": "r2",
            "resumes": { "run": "r1" },
            "tracked": resumed.tracked,
        });
        std::fs::write(going.join("2.json"), progress.to_string()).unwrap();
        resumed.update("check", &running("worker"));
        assert_eq!(boss.look(None).await, 0);

        let ended = boss
            .end("r2", STEP, resumed, &cancelled(), Some("r1"))
            .await;
        assert_eq!(ended.made, [at(11), at(12)]);
        assert_eq!(boss.look(None).await, 0, "it still goes");
        let reopened = boss.fake().calls("reopenIssue");
        for id in ["I11", "I12"] {
            assert!(reopened.iter().any(|c| c["issueId"] == id), "{reopened:?}");
        }
        assert!(boss.fake().open(11) && boss.fake().open(12));

        std::fs::remove_file(going.join("2.json")).unwrap();
        assert_eq!(boss.look(None).await, 2);
        let said = boss.said();
        assert_eq!(said.len(), 2);
        assert!(said[1].1.contains("run=r2 -->"), "{}", said[1].1);
    }
}
