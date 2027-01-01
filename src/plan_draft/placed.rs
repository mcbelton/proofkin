//! Which issue a draft is for, and where its plan may be tracked (#4430). The issue is the one
//! [`IssueResolver`] says, on its host, and the drafted plan names that same one: a reference the
//! plan check would read as another repository's issue is written again with its repository and
//! host. A private repository's issue never gets a plan tracked where more people can read it:
//! the plan goes to a tracker its text may go to ([`IssueRead::may_go_to_tracker`]), else to the
//! issue's own repository, else it says `track: off` and why.

use anyhow::Result;

use super::related::OpenIssue;
use super::{Ask, Available, Request, Subject, clip, one_line};
use crate::agent::PeerInfo;
use crate::plan::{NamedIssue, Plan, Problem, Target, Track, step_text_at};
use crate::profile::Profile;
use crate::project::Project;
use crate::repo_account::{Cli, RepoRef};
use crate::tracker::{
    self, IssueForDraft, IssueRead, IssueResolver, RepoTrackers, ResolvedIssue, Slot,
    TrackerConfig, TrackerRef,
};
use crate::work_guard::WorkAccounts;

/// The comment of a plan that isn't tracked because its issue's text may go to no tracker starts
/// with this.
const NOT_TRACKED: &str = "// Not tracked on GitHub: ";

/// What a draft reads of the issue or work item it is for (see [`super::read_issue`]).
#[derive(Debug, Clone)]
pub struct Found {
    pub read: IssueForDraft,
    /// Which issue it is and where its plan may be tracked; none for a work item.
    pub placed: Option<Placement>,
}

/// The issue a plan is for, and where the plan may be tracked.
#[derive(Debug, Clone)]
pub struct Placement {
    pub(super) issue: ResolvedIssue,
    /// How the plan names it (see [`IssueResolver::name`]).
    pub(super) reference: NamedIssue,
    private: bool,
    /// Whether its repository is a work repository, whose text stays on managed machines (see
    /// [`crate::work_guard`]).
    work: bool,
    /// The trackers a private issue's plan may be in, its own repository among them.
    allowed: Vec<RepoRef>,
    /// Where the plan goes when its own tracker may not track it, or why nowhere.
    tracked: Result<RepoRef, String>,
    /// Where a plan that names no tracker is tracked, in its project if it has one.
    default: Option<RepoRef>,
    /// The linked tracker, whose open issues the drafter is told.
    main: Option<RepoRef>,
    /// The profile's GitHub host, which a tracker named without a host is on.
    own_host: String,
}

fn same_repo(a: &RepoRef, b: &RepoRef) -> bool {
    a.host.eq_ignore_ascii_case(&b.host) && a.slug.eq_ignore_ascii_case(&b.slug)
}

fn linked(profile: &Profile, slot: Slot) -> Option<RepoRef> {
    let config = TrackerConfig::load(&slot.path(profile)).ok().flatten()?;
    Some(RepoRef {
        host: config.host,
        slug: config.repo,
    })
}

/// The repositories `words`, the owner's, name after `tracker:` or `track:`, on `own` unless
/// they name a host.
fn trackers_in(words: &str, own: &str) -> Vec<RepoRef> {
    ["tracker:", "track:"]
        .into_iter()
        .flat_map(|key| words.split(key).skip(1))
        .filter_map(|after| after.split_whitespace().next())
        .map(|word| word.split('#').next().unwrap_or_default())
        .map(|word| word.trim_matches(|c: char| "`'\".,;:()".contains(c)))
        .filter(|word| crate::plan::valid_tracker_repo(word))
        .map(|word| {
            let (host, slug) = crate::plan::split_tracker_host(word);
            RepoRef {
                host: host.unwrap_or(own).to_ascii_lowercase(),
                slug: slug.to_owned(),
            }
        })
        .collect()
}

/// Whether the owner mapped `project`'s first repository to off, so that its runs aren't
/// tracked.
fn project_off(trackers: &RepoTrackers, project: Option<&Project>) -> bool {
    let Some(first) = project.and_then(Project::tracked_as) else {
        return false;
    };
    trackers.repos.iter().any(|mapped| {
        mapped.tracker == TrackerRef::Off
            && mapped.repo.slug.eq_ignore_ascii_case(&first.slug)
            && first
                .host
                .as_ref()
                .is_none_or(|host| host.eq_ignore_ascii_case(&mapped.repo.host))
    })
}

/// Reads the issue or work item `ask` names, if it names one, for `profile`'s draft in `project`
/// with `peers` connected: an issue where [`IssueResolver`] says it is, which asks which one when
/// it could be several. `given` is it as an Inbox handler read it, and isn't read again.
pub(super) async fn read(
    profile: &Profile,
    ask: &Ask,
    project: Option<&Project>,
    peers: &[PeerInfo],
    given: Option<IssueForDraft>,
) -> Result<Option<Found>> {
    let named = match &ask.issue {
        None => return Ok(None),
        Some(Subject::Issue(named)) => named,
        Some(Subject::WorkItem(item)) => {
            let read = match given {
                Some(read) => read,
                None => tracker::work_item_for_draft(profile, item).await?,
            };
            return Ok(Some(Found { read, placed: None }));
        }
    };
    let cli = Cli::gh();
    let resolver = IssueResolver::new(profile, project, peers)?;
    let read = match given {
        Some(given) => resolver.place(named)?.given(profile, &cli, given).await,
        None => resolver.resolve(named)?.read(profile, &cli).await?,
    };
    let words = [ask.goal(), ask.note(), ask.plan()].join("\n");
    let placed = Placement::of(&read, &resolver, profile, project, peers, &words, &cli).await?;
    Ok(Some(Found {
        placed: Some(placed),
        read: IssueForDraft {
            parent: read.parent.as_ref().map(|parent| resolver.name(parent)),
            text: read.text,
            labels: read.labels,
        },
    }))
}

impl Placement {
    async fn of(
        read: &IssueRead,
        resolver: &IssueResolver<'_>,
        profile: &Profile,
        project: Option<&Project>,
        peers: &[PeerInfo],
        words: &str,
        cli: &Cli,
    ) -> Result<Self> {
        let issue = read.issue.clone();
        let own = issue.repo.clone();
        let own_host = tracker::github_host(profile)
            .unwrap_or_else(|_| crate::profile::DEFAULT_GITHUB_HOST.to_owned());
        let trackers = RepoTrackers::load(profile)?;
        let default = tracker::unnamed_tracker(profile, project, peers)
            .ok()
            .flatten();
        let mapped = match trackers.of_repo(&own) {
            Some(TrackerRef::Github { host, repo }) => Some(RepoRef {
                host: host.clone(),
                slug: repo.clone(),
            }),
            _ => None,
        };
        // A run's issues are all on its tracker's host, so no other host's tracker will do.
        let mut candidates: Vec<RepoRef> = Vec::new();
        let named = default
            .iter()
            .chain(&mapped)
            .cloned()
            .chain(linked(profile, Slot::Tasks).filter(|_| project.is_none()))
            .chain(read.parent.as_ref().map(|parent| parent.repo.clone()))
            .chain(trackers_in(words, &own_host));
        for repo in named {
            if repo.host.eq_ignore_ascii_case(&own.host)
                && !same_repo(&repo, &own)
                && !candidates.iter().any(|known| same_repo(known, &repo))
            {
                candidates.push(repo);
            }
        }
        let mut allowed = vec![own.clone()];
        for repo in candidates {
            let place = TrackerRef::Github {
                host: repo.host.clone(),
                repo: repo.slug.clone(),
            };
            if !read.private() || read.may_go_to_tracker(profile, &place, cli).await.is_ok() {
                allowed.push(repo);
            }
        }
        let may = |repo: &Option<RepoRef>| {
            repo.clone()
                .filter(|repo| allowed.iter().any(|a| same_repo(a, repo)))
        };
        let off = trackers.of_repo(&own) == Some(&TrackerRef::Off);
        let tracked = match (project, may(&default), may(&mapped)) {
            (Some(_), Some(default), _) => Ok(default),
            _ if project_off(&trackers, project) => {
                Err("the owner mapped its project's repository to no tracker (off)".to_owned())
            }
            _ if off => Err(format!("the owner mapped {own} to no tracker (off)")),
            (_, _, Some(mapped)) => Ok(mapped),
            // The owner mapped the repository to its own issues.
            _ if trackers.of_repo(&own) == Some(&TrackerRef::Own) => Ok(own),
            (_, Some(default), None) => Ok(default),
            (_, None, None) => Ok(own),
        };
        Ok(Self {
            reference: resolver.name(&issue),
            private: read.private(),
            work: WorkAccounts::or_strict(profile)
                .reason_of(&issue.repo)
                .is_some(),
            allowed,
            tracked,
            default,
            main: linked(profile, Slot::Main),
            own_host,
            issue,
        })
    }

    pub(super) fn private(&self) -> bool {
        self.private
    }

    /// Whether the issue's plan may be tracked in `repo`.
    fn allows(&self, repo: &RepoRef) -> bool {
        repo.host.eq_ignore_ascii_case(&self.issue.repo.host)
            && (!self.private || self.allowed.iter().any(|a| same_repo(a, repo)))
    }

    /// `repo` as `tracker:` names it.
    fn named(&self, repo: &RepoRef) -> String {
        if repo.host.eq_ignore_ascii_case(&self.own_host) {
            repo.slug.clone()
        } else {
            repo.to_string()
        }
    }

    /// Whether a plan that names no tracker is tracked where this issue's goes.
    fn by_default(&self) -> bool {
        matches!(
            (&self.tracked, &self.default),
            (Ok(tracked), Some(default)) if same_repo(tracked, default)
        )
    }

    /// The line that says where the plan is tracked, or that it isn't; none when it needs none.
    pub(super) fn line(&self) -> Option<String> {
        match &self.tracked {
            Ok(_) if self.by_default() => None,
            Ok(repo) => Some(format!("tracker: {}", self.named(repo))),
            Err(_) => Some("track: off".to_owned()),
        }
    }

    /// What the drafter is told of where the plan is tracked, and of the numbers in the issue's
    /// text.
    pub(super) fn tracking_text(&self) -> String {
        let Self {
            issue, reference, ..
        } = self;
        let repo = &issue.repo;
        let mut text = match (&self.tracked, self.line()) {
            (Err(why), _) => format!(
                "The run isn't tracked on GitHub: {why}. Write `track: off`, not `track: \
                 {reference}`, and start the plan with a comment that says why. Still put \
                 `issue={reference}` on the step that does the work. No step gets the issue's \
                 text then: say in each step's own words what it needs of it."
            ),
            (Ok(tracked), Some(line)) => format!(
                "Write `{line}`: the run is tracked in {tracked}, on the issue's host, and not \
                 where a plan without that line would be."
            ),
            (Ok(tracked), None) if same_repo(tracked, repo) => format!(
                "Leave `tracker:` out: the run is tracked in {tracked}, the issue's repository."
            ),
            (Ok(tracked), None) => {
                let own = self.named(repo);
                format!(
                    "A plan without a `tracker:` line is tracked in {tracked}. Write `tracker: \
                     {own}` for work in {repo}. If the run is tracked elsewhere, name this issue \
                     on its step as `issue={reference}`."
                )
            }
        };
        if self.work && self.tracked.is_err() {
            text += &format!(
                " {repo} is a work repository, and any step's words may tell of its issue: send \
                 the plan's steps only to members on managed machines."
            );
        }
        if self.private {
            text += &format!(
                " {repo} is private: never track the plan in a repository more people can read, \
                 and never name one in `tracker:` or `track:`."
            );
        }
        text += &format!(
            "\n\nA number alone in the issue's text or among its sub-issues, such as #12, is in \
             {repo}: write it with that repository, as {reference} is.\n\n"
        );
        text
    }

    /// The tracker's open issues of `open` a plan for this issue can take in, each named so that
    /// it is the same one wherever the plan is tracked: none when they are on another host.
    fn open_issues(&self, open: &[OpenIssue], in_project: bool) -> Vec<OpenIssue> {
        let Some(main) = &self.main else {
            return open.to_vec();
        };
        if !main.host.eq_ignore_ascii_case(&self.issue.repo.host) {
            return Vec::new();
        }
        let there = matches!(&self.tracked, Ok(repo) if same_repo(repo, main));
        if there && !in_project {
            return open.to_vec();
        }
        let full = |one: &OpenIssue| {
            let repo = RepoRef {
                host: main.host.clone(),
                slug: one.issue.repo().unwrap_or(&main.slug).to_owned(),
            };
            let number = one.issue.number();
            let issue = if repo.host.eq_ignore_ascii_case(&self.own_host) {
                let repo = repo.slug;
                NamedIssue::Qualified { repo, number }
            } else {
                ResolvedIssue { repo, number }.hosted()
            };
            OpenIssue {
                issue,
                ..one.clone()
            }
        };
        open.iter().map(full).collect()
    }

    /// Plan `text` with its references to the issue written so that the plan check takes them for
    /// it, and tracked only where its text may go. The model's own `track: off` stays.
    pub(super) fn settled(&self, text: &str, available: &Available) -> String {
        let Some(profile) = &available.profile else {
            return text.to_owned();
        };
        let ours = self.references(profile, text, available);
        // Without its repository or host, the model's reference can name another repository's
        // issue of that number: it was told to name this one.
        let alike = |issue: &NamedIssue| {
            issue.number() == self.issue.number
                && issue.host().is_none()
                && issue
                    .repo()
                    .is_none_or(|repo| repo.eq_ignore_ascii_case(&self.issue.repo.slug))
        };
        let mut bare = false;
        let text = renamed(text, |line, issue| {
            let is = if ours.is_empty() {
                alike(issue)
            } else {
                ours.contains(&(line, issue.clone()))
            };
            bare |= is && issue.repo().is_none();
            is.then(|| self.issue.hosted())
        });
        let text = self.where_allowed(profile, text, available);
        if !self.issue.repo.host.eq_ignore_ascii_case(&self.own_host) {
            return text;
        }
        // The shortest form that still names it, as the model may have written it.
        let named = self.references(profile, &text, available).len();
        let hosted = self.issue.hosted();
        let short = NamedIssue::Qualified {
            repo: self.issue.repo.slug.clone(),
            number: self.issue.number,
        };
        let forms = bare.then_some(NamedIssue::Local(self.issue.number));
        for form in forms.into_iter().chain([short]) {
            let shorter = renamed(&text, |_, issue| (*issue == hosted).then(|| form.clone()));
            if self.references(profile, &shorter, available).len() == named {
                return shorter;
            }
        }
        text
    }

    /// Plan `text`'s references to the issue, each with whether it is the run's own (`track:`),
    /// as the plan check resolves them.
    fn references(
        &self,
        profile: &Profile,
        text: &str,
        available: &Available,
    ) -> Vec<(Line, NamedIssue)> {
        let plan = Plan::parse_lines(text).0;
        let repos = tracker::work_repositories(profile, &plan, &available.peers, &available.squads);
        let steps = IssueResolver::for_steps(profile, &plan, &repos).ok();
        let run = IssueResolver::for_run_issue(profile, &plan, &repos).ok();
        let mut found = Vec::new();
        renamed(text, |line, issue| {
            let resolver = match line {
                Line::Run => run.as_ref(),
                Line::Step => steps.as_ref(),
            };
            let placed = resolver.and_then(|resolver| resolver.place(issue).ok());
            if placed.is_some_and(|placed| placed.same(&self.issue)) {
                found.push((line, issue.clone()));
            }
            None
        });
        found
    }

    /// Plan `text`, tracked where the issue's text may go: where it says, else where it would be
    /// without the lines that say so, else in the tracker decided for the issue, or not at all.
    fn where_allowed(&self, profile: &Profile, text: String, available: &Available) -> String {
        let allowed = |text: &str| {
            let plan = Plan::parse_lines(text).0;
            let repos =
                tracker::work_repositories(profile, &plan, &available.peers, &available.squads);
            let tracked = match tracker::run_tracker(profile, &plan, &repos) {
                Ok(None) => tracker::plans_tracker(profile, &plan, &repos),
                tracked => tracked,
            };
            matches!(tracked, Ok(Some(repo)) if self.allows(&repo))
        };
        let plan = Plan::parse_lines(&text).0;
        if plan.track == Some(Track::Off) || allowed(&text) {
            return text;
        }
        let repo = match &self.tracked {
            Ok(repo) => repo,
            Err(why) => return self.untracked(&text, why),
        };
        let mut text = without_line(&text, "tracker:");
        if !allowed(&text) && matches!(plan.track, Some(Track::Issue(_) | Track::WorkItem(_))) {
            text = without_line(&text, "track:");
        }
        if allowed(&text) {
            return text;
        }
        with_lines(&text, &[format!("tracker: {}", self.named(repo))])
    }

    /// Plan `text` with `track: off`, and a comment that says that it is for the issue and `why`
    /// it isn't tracked.
    pub(super) fn untracked(&self, text: &str, why: &str) -> String {
        let text = without_line(&without_line(text, "tracker:"), "track:");
        let text = without_line(&text, NOT_TRACKED);
        let why = clip(&one_line(why), 400);
        with_lines(
            &text,
            &[
                format!("{NOT_TRACKED}the plan is for {}, and {why}", self.reference),
                "track: off".to_owned(),
            ],
        )
    }

    /// Why drafted plan `text` doesn't name the issue; none when it does, or when it couldn't be
    /// tracked and says which issue it is for. A work repository's issue is named on a step even
    /// then, unless the plan is all the owner's own sign-offs: by that the plan check and the run
    /// keep the plan's words on managed machines (see [`crate::plan::preflight`]).
    pub(super) fn unnamed(&self, text: &str, available: &Available) -> Option<Problem> {
        let profile = available.profile.as_ref()?;
        if !self.references(profile, text, available).is_empty() {
            return None;
        }
        let reference = &self.reference;
        if text.lines().any(|line| line.starts_with(NOT_TRACKED)) {
            let steps = Plan::parse_lines(text).0.steps;
            let goes_out = steps
                .iter()
                .any(|step| !matches!(&step.target, Target::Peer(name) if name == "me"));
            return (self.work && goes_out).then(|| {
                error(format!(
                    "the plan doesn't name the issue it is for, a work repository's, whose text \
                     stays on managed machines: put issue={reference} on the step that does its \
                     work"
                ))
            });
        }
        Some(error(format!(
            "the plan doesn't name the issue it is for: put issue={reference} on the step that \
             does its work, or write track: {reference} when its sub-issues are the plan's steps"
        )))
    }

    /// The plan check's errors in the issues and the tracker plan `text` names (see
    /// [`tracker::check_plan`]).
    pub(super) fn problems(&self, text: &str, available: &Available) -> Vec<Problem> {
        let (Some(profile), Ok(plan)) = (&available.profile, Plan::parse(text)) else {
            return Vec::new();
        };
        let repos = tracker::work_repositories(profile, &plan, &available.peers, &available.squads);
        let checked = tracker::check_plan(profile, &plan, &repos).err();
        checked
            .map(|e| error(format!("{e:#}")))
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
impl Placement {
    /// Issue `number` of work repository `slug` on github.com, with no tracker linked: its plan
    /// isn't tracked, and still names it on a step (see [`Placement::unnamed`]).
    pub(super) fn of_work(slug: &str, number: u64) -> Self {
        let repo = RepoRef {
            host: "github.com".into(),
            slug: slug.into(),
        };
        Self {
            issue: ResolvedIssue { repo, number },
            reference: NamedIssue::Qualified {
                repo: slug.into(),
                number,
            },
            private: false,
            work: true,
            allowed: Vec::new(),
            tracked: Err("no tracker is linked".into()),
            default: None,
            main: None,
            own_host: "github.com".into(),
        }
    }
}

/// The open issues the drafter of `request` is told (see [`Placement::open_issues`]).
pub(super) fn open_issues(request: &Request) -> Vec<OpenIssue> {
    match &request.placed {
        Some(placed) => placed.open_issues(&request.open_issues, request.project.is_some()),
        None => request.open_issues.clone(),
    }
}

fn error(message: String) -> Problem {
    Problem {
        step: None,
        claim: None,
        code: None,
        error: true,
        info: false,
        details: Vec::new(),
        message,
        fixes: Vec::new(),
    }
}

/// Where a plan names an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    /// In its `track:` line.
    Run,
    /// In a step's `issue=`.
    Step,
}

/// Plan `text` with each issue its `track:` line and its steps' `issue=` options name written as
/// `name` says; none leaves it as it is. A step's task text is never read for them.
fn renamed(text: &str, mut name: impl FnMut(Line, &NamedIssue) -> Option<NamedIssue>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let blocks = super::tidy::blocks(&lines);
    let mut read = |line, value: &str| {
        let issue = tracker::parse_issue_ref(value).ok().flatten()?;
        name(line, &issue)
    };
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for (at, line) in lines.iter().enumerate() {
        let block = blocks
            .iter()
            .find(|(start, end)| (*start..*end).contains(&at));
        let written = match block {
            None => line
                .trim_start()
                .strip_prefix("track:")
                .and_then(|value| read(Line::Run, value))
                .map(|issue| format!("track: {issue}")),
            Some((start, _)) if *start == at && !line.trim_start().starts_with("about:") => {
                let options = step_text_at(line).unwrap_or(line.len());
                let mut written = String::with_capacity(line.len());
                for word in line[..options].split_inclusive(char::is_whitespace) {
                    let value = word.trim_end();
                    match value
                        .strip_prefix("issue=")
                        .and_then(|issue| read(Line::Step, issue))
                    {
                        Some(issue) => {
                            written += &format!("issue={issue}{}", &word[value.len()..]);
                        }
                        None => written += word,
                    }
                }
                Some(written + &line[options..])
            }
            Some(_) => None,
        };
        out.push(written.unwrap_or_else(|| (*line).to_owned()));
    }
    joined(out, text)
}

/// Plan `text` without its header's lines that start with `key`.
fn without_line(text: &str, key: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let blocks = super::tidy::blocks(&lines);
    let kept = lines.iter().enumerate().filter(|(at, line)| {
        !line.trim_start().starts_with(key)
            || blocks
                .iter()
                .any(|(start, end)| (*start..*end).contains(at))
    });
    joined(kept.map(|(_, line)| (*line).to_owned()).collect(), text)
}

/// Plan `text` with `more` after its first comment lines.
fn with_lines(text: &str, more: &[String]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let at = lines
        .iter()
        .take_while(|line| line.trim_start().starts_with("//"))
        .count();
    lines.splice(at..at, more.iter().cloned());
    joined(lines, text)
}

/// `lines` as one text, which ends as `text` did.
fn joined(lines: Vec<String>, text: &str) -> String {
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}
