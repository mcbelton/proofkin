//! Tracked work: a profile's plan runs as GitHub issues, on a GitHub Project's board.
//!
//! A profile links a tracker (`proofkin tracker link`): the repository its issues go
//! to and, optionally, a GitHub Project. A run with a tracker is tracked
//! (unless its plan says `track: off`). Repositories can also map to trackers of their own
//! (`proofkin tracker link <tracker> --repo <repository>`, see [`mapping`]): their own issues,
//! a tracker several share on any host the owner has an account on, Azure Boards, or off. A
//! run in a repository on another host than the linked tracker's, with no mapping, isn't
//! tracked. Each tracker acts with the account of its repository on its host. A privacy guard
//! (see [`guard`]) refuses a run whose tracker more people can read than one of the
//! repositories it works in, or that is on another host than one's that the owner didn't map
//! it to: at the plan check, as an error, and again when the run starts or resumes. Then:
//!
//! - the run gets an issue (`track: #N` works on an existing one, `track: <title>`
//!   names a new one), and each step a sub-issue (`issue=#N` uses an existing issue;
//!   a later run on the same issue takes up an earlier run's open sub-issue for a step
//!   of the same name, giving it the step's title and text and saying so on it).
//!   A step's issue is "blocked by" the issues of the steps it runs after, assigned to
//!   the profile's GitHub account, and on the board with the agent that does it (the
//!   board's `Agent` text field, added if it has none);
//! - the board's Status follows the run: In progress while a step runs, In review while
//!   its work waits for a pull request (or a person's sign-off), Done when it is
//!   closed. A step that changed no files is closed when it is done; a failed or
//!   skipped one goes back to Todo. Results, failures and the run's verdict are
//!   commented on the issues. In progress on the run's issue means a plan works on it now
//!   (#2813): a run that ends leaving its issue open, with no other run working on it, sets
//!   it back to the status it had before the run (kept with the run for a restart; Ready if
//!   it had none), clears its Agent field and says what merged and what is left (see
//!   [`Tracker::return_to_earlier_status`]);
//! - each step's task carries its issue and those of the steps whose work it applies
//!   ([`crate::plan::RunContext::issues`], as they are when it is sent): the worker's
//!   commit references them (`Refs: owner/repo#N`) and a pull request from its branch closes
//!   them, so the issues show the pull request. A run that passed once its pull request
//!   steps' pull requests merged closes its own step issues they left open, even those its
//!   saved state lost, which it finds by their step markers (see [`Run::close_merged`]). It
//!   closes as not planned the step issues still open that earlier ended runs left when they
//!   didn't pass, once the issue each step was for (the run's `track: #N`, else every issue of
//!   the run's work) was closed as completed, naming the plan that did their work; a plan that
//!   leaves an issue open supersedes nothing on it (#2975, see [`superseded_runs`] and
//!   [`close_superseded`]). When a run ended without finishing, nothing resumes it and every
//!   issue it worked on is closed, whoever closed it, the issues that run made close as not
//!   planned (#4674, see [`closed_work`]).
//!   The
//!   issue of a run that passed stays open while some of its sub-issues are (waiting for pull
//!   requests, or other work) and is closed by [`Tracker::settle`] once all of them are. Only
//!   an issue a run made is closed so (`track: <title>`, or no `track:`): one a person named
//!   with `track: #N` may hold other work, so it goes back where it was on the board (Todo if
//!   that was Done, which would have the board close it) and stays open;
//! - the issues a run makes say what kind of work its plan is (`kind:`): they get the
//!   kind's label (made if the repository has none) and, where the repository has issue
//!   types, a type: the run's issue the kind's (Bug, Feature or Task), each step's issue
//!   Task. The run's issue holds the plan's description (`about:`) in its About section,
//!   and its title is the description's first line unless `track:` names one. Issues a
//!   person named keep their labels and type;
//! - the run's issue gets the run's plan record when the run starts: one comment with the
//!   plan's ID (see [`crate::runs::RunRecord::plan`]) and the run's, its kind, effort and
//!   the issues it works on, a table of its steps (where each runs, its provider and
//!   model, effort, checks, attempts, timeout, what it runs after or applies, its issue
//!   and its status), its description, each step's instructions and the plan's text (left
//!   out if the tracker's `--plan-details off` says so), cut to fit a comment. Proofkin
//!   edits it in place as the run goes on (at most once every [`RECORD_EDIT_GAP`]):
//!   each step's status, when it started and ended, its result, its pull request and
//!   merge commit, the run it resumes and the verdict. When a step starts, its issue gets
//!   a comment naming the plan and linking the record;
//! - everything posted is redacted: secrets, local paths and endpoint IDs (see
//!   [`scrub`]), and what may hold Microsoft 365 content stays in the run record;
//! - an issue has at most [`MAX_SUB_ISSUES`] sub-issues. When GitHub refuses a step's
//!   issue because the run's issue has that many, the run goes on in the issue that
//!   continues it: the one a comment on it names (`<!-- proofkin:continued-in #M -->`,
//!   by the account or someone who can push to the repository), and so on, else a new
//!   one titled like it with "(continued)", with its labels, issue type and status on
//!   the board, which such a comment then names. A later run on the full issue follows
//!   those comments before it makes any issue. An issue GitHub refused is none: the
//!   run's problems say why the step has no issue.
//!
//! Everything goes through GitHub's GraphQL API with the GitHub CLI (`gh api graphql`,
//! the request on stdin and the profile's token in `GH_TOKEN`). Issues need the
//! account's `repo` scope and the board its `project` scope: without it, tracking keeps
//! to the issues and says how to grant it. What tracking creates there (issues, links,
//! comments, labels) is spaced across the plans of a GitHub account, within GitHub's limits
//! for creating content (see [`Pacer`]). Tracking never fails a plan or holds up its
//! steps: what goes wrong is reported with the run. A run's steps don't wait for their
//! issues: when the run starts, the step issues the pacer would hold back or GitHub refuses
//! for a secondary rate limit, and what else the pacer would hold back (the plan record,
//! links), are left for later, and the run's problems say so once. The tracker does them in
//! the background once GitHub's limit allows it (see [`Run::catch_up`]), and the issues it
//! makes then follow their steps from where they are. The tasks sent from then on carry them,
//! and the run keeps them for a restart with the steps whose issues are still to make, which
//! a run that goes on after one makes then (see [`Tracking::set_keep`]). What still waits
//! when the run ends is given up after a minute at most, naming the steps that have no issue.
//! GitHub may have made some of the step issues it didn't answer for (see [`Unanswered`]), so
//! the run looks among the sub-issues of the issues it asked for them under (its issue, and
//! those continuing it) for those it made before it makes any again, and makes only the
//! missing ones; when GitHub still doesn't answer, or the pacer holds them back, they are left
//! for later too, and looked for again first. None is made twice, or again without its
//! assignee, labels or type.
//!
//! A run can be tracked in an Azure DevOps project's Azure Boards instead (#1891, see
//! [`boards`]): `tracker: ado:<organization>/<project>` in its plan, or a tracker link to such a
//! project, gives it a work item there and each step a Task under it, through the Azure CLI
//! with the account of a repository connected in that project.
//! `track: ado:<organization>/<project>#N` puts the Tasks under that existing work item instead.
//! A pull request step's pull request links its Task (see [`IssueRefs::work_item`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::agent::PeerInfo;
use crate::evidence::Evidence;
use crate::github::GithubCredentials;
use crate::plan::{
    Edit, Fix, Kind, NamedIssue, NamedWorkItem, Plan, Problem, SquadStore, Step, StepState, Target,
    Track,
};
use crate::profile::{GithubAuth, Profile};
use crate::runs::RunRecord;
use crate::store::{FileLock, write_atomic};

mod api;
mod board;
mod boards;
mod cache;
mod cleanup;
mod closed_work;
pub(crate) mod comments;
mod continuations;
mod filing;
mod guard;
mod issue_refs;
mod issues;
mod items;
mod linking;
mod mapping;
mod marks;
mod new_issues;
mod pace;
mod record;
mod run;
mod settings;
mod settling;
mod source;
mod suggest;
mod superseding;
#[cfg(test)]
pub(crate) mod testing;
mod texts;
mod tracking;

pub use api::{Api, GhApi, GqlError, Reply};
pub use board::{AddItems, AddPreview, AddResult, Added, BoardAdd, BoardAdds};
pub use boards::{
    BOARDS_PREFIX, BoardsInfo, BoardsLink, BoardsProject, LinkedBoards, boards_link, boards_status,
    is_work_item_url, names_boards, prepare_boards_link, work_item_for_draft,
};
pub(crate) use boards::{link_pull_request, work_item_text};
pub use cache::{BoardLink, CacheKey, CacheTiming, CachedItems, Connect, ItemCache, item_cache};
pub use cleanup::{Cleaned, clean_up};
pub use closed_work::{ClosedWork, close_what_ended};
pub(crate) use closed_work::{close_ended_run, close_ended_runs};
use comments::{
    cell, clip, default_title, defused, done_comment, evidence_line, failed_comment, fenced,
    issue_refs, plural, pull_result, run_body, run_comment, runs_on, safe, step_body, step_title,
    unmarked, with_model,
};
pub use filing::{Filed, IssueToFile};
pub use guard::{PrivacyRefusal, REFUSED_BY, Readers, problems as guard_problems, refused};
pub(crate) use guard::{UNRESOLVED as REPO_UNKNOWN, own_tracker, trackers_written};
pub use issue_refs::{
    ISSUE_FORMS, IssuePlaces, IssueRead, IssueResolver, ResolvedIssue, parse_issue_ref,
};
pub(crate) use issue_refs::{
    SavedIssue, issues_api, issues_in_run, issues_may_go_to_peer, issues_of_plan, named_on,
    repo_of_issue, repo_on, saved_issues,
};
pub use issues::{BoardInfo, IssueSummary, TrackerInfo};
pub use items::{
    IssueDetail, Item, ItemState, Items, ItemsRead, Need, SubIssue, SubIssueTree, TREE_DEPTH,
};
pub use linking::{
    Destination, check, check_plan, link, open, open_for, open_for_run, open_repo,
    plans_repository, prepare_link, run_repository, unlink, work_repo_warning,
};
pub(crate) use linking::{check_issue_destination, plans_tracker, run_tracker, unnamed_tracker};
pub use mapping::{
    DefinedTracker, ListedRepo, ListedTracker, MappedRepo, RepoLinked, RepoTrackers, TRACKERS_FILE,
    TrackerList, TrackerRef, WorkRepos, link_repo, list, parse_repository, project_tracked_in,
    work_repositories,
};
pub(crate) use mapping::{
    TrackerAccount, account_on, first_hosts, own_host, parse_named_repository, wait_credentials,
};
use new_issues::add_new_to;
pub use new_issues::{NewIssueFilter, NewIssues, NewIssuesAdded, add_new_issues, set_new_issues};
pub use pace::Pacer;
use pace::{HeldBack, Wait};
pub(crate) use run::{all_pulls_merged, pulls_merged_by};
use settings::OpenRuns;
pub(crate) use settings::github_host;
pub use settings::{ProjectRef, Slot, TrackerConfig, closing_lines, parse_project, valid_ref};
use settling::settle_tracker;
pub use settling::{
    Closing, RepositoryRuns, SyncResult, Synced, WaitingRun, WaitingSub, settle, settle_other,
    sync, waiting_other,
};
pub(crate) use settling::{settle_other_with, settle_with, sync_with};
pub(crate) use suggest::suggest_next;
pub use suggest::{
    Context as SuggestContext, FailedRun, ReadyItem, Suggested, Suggestion, failed_runs,
    ready_items,
};
pub use superseding::{
    ClosedSteps, DoneBy, RunFacts, Superseded, SupersededBy, close_superseded, keep_finished,
    settle_superseded, superseded_by, superseded_in, superseded_runs,
};
pub use texts::IssueTexts;
pub(crate) use texts::issues_given;
pub(crate) use tracking::holds_m365;
pub use tracking::{IssueRefs, PauseNotice, Tracking, resume, start, take_up};
use tracking::{Kept, Msg, stays_off};

// Development lessons go on GitHub too, in a lessons pull request.
pub(crate) use comments::scrub;
#[cfg(doc)]
use tracking::follow;

/// The board's text field that says which agent does an item.
pub const AGENT_FIELD: &str = "Agent";
/// The longest step text put in its issue, and result in a comment.
const MAX_TEXT: usize = 6_000;
const MAX_RESULT: usize = 2_000;
/// Mutations sent in one request.
const BATCH: usize = 20;
/// Board adds sent in one request when they are tried again: GitHub answers big batches
/// of them with a 502 at times (having carried out some, or all, of them).
const RETRY_BATCH: usize = 5;
/// How long GitHub is given to show adds it answered with an error before they are
/// looked up on the board.
const LOOKUP_PAUSE: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 1500 });
/// The longest one GitHub call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest the end of a run waits for its tracking to catch up.
const FINISH_TIMEOUT: Duration = Duration::from_secs(180);
/// The longest the end of a run waits for GitHub's limit for creating content to allow what
/// its tracking still has to do before it gives up on it (see [`Run::end_late`]): what
/// follows has the rest of [`FINISH_TIMEOUT`].
const LATE_WAIT: Duration = Duration::from_secs(60);
/// How long a run's tracking waits to make its step issues again when it couldn't read the
/// run's issue to look for them first, GitHub didn't answer while making them (see
/// [`Unanswered`]), or GitHub refused them for a secondary rate limit without saying how long
/// and there is no pacer to wait for.
const LATE_RETRY: Duration = Duration::from_secs(60);
/// The most problems a run keeps.
const MAX_PROBLEMS: usize = 50;
/// The most sub-issues GitHub lets an issue have.
const MAX_SUB_ISSUES: u64 = 100;
/// The most issues a run follows from the one it is tracked on to the one that continues
/// it, and so on (see [`Tracker::continuation`]).
const MAX_CONTINUATIONS: usize = 20;
/// The most pages of an issue's comments read for the one naming its continuation.
const MAX_COMMENT_PAGES: usize = 10;
/// The most times issues GitHub refused under a full issue are made again under the one
/// that continues it.
const PLACING_ROUNDS: usize = 3;
/// The start of the marker in a comment on a full issue that names the issue continuing
/// it (`<!-- proofkin:continued-in #M -->`), and of the one in that issue's body.
const CONTINUED_IN: &str = "<!-- proofkin:continued-in #";
const CONTINUES: &str = "<!-- proofkin:continues #";
/// The most characters GitHub takes in a comment: a plan record is cut to fit.
const MAX_COMMENT: usize = 65_536;
/// Room kept in a plan record for saying what was cut, and for its marker.
const CUT_ROOM: usize = 1_000;
/// The least time between two edits of a run's plan record while it runs: later changes
/// go in the next edit.
const RECORD_EDIT_GAP: Duration = Duration::from_secs(30);
/// The start of the marker that ends a run's plan record (see [`Run::record_text`]).
const PLAN_RECORD_MARKER: &str = "<!-- proofkin:plan-record run=";
/// The start of the marker that ends a step issue's comment saying its step started.
const STEP_START_MARKER: &str = "<!-- proofkin:step-start ";
/// The marker that ends each other comment a run's tracking posts (see [`tracking_comment`]):
/// a step's issue text leaves such comments out, and keeps those people wrote (see
/// [`texts`]), whichever account wrote them.
const TRACKING_COMMENT: &str = "<!-- proofkin:tracking -->";
const MERGE_COMMIT_QUERY: &str = "query MergeCommit($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { mergeCommit { oid } } } }";

/// Looking for a full issue's continuation and making one, one run at a time, so runs at
/// the same time don't make one each.
static CONTINUING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The issue a comment's [`CONTINUED_IN`] marker names, if it has one.
fn continued_in(body: &str) -> Option<u64> {
    let (_, rest) = body.split_once(CONTINUED_IN)?;
    rest.split_once("-->")?.0.trim().parse().ok()
}

/// Where an item is on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    Todo,
    InProgress,
    InReview,
    Done,
}

impl Status {
    /// Option names boards give it (lowercase letters and digits only), most usual
    /// first.
    fn names(self) -> &'static [&'static str] {
        match self {
            Status::Todo => &["todo", "ready", "backlog", "new", "open", "planned"],
            Status::InProgress => &["inprogress", "doing", "started", "active", "wip", "working"],
            Status::InReview => &[
                "inreview",
                "review",
                "reviewing",
                "readyforreview",
                "waitingforreview",
                "toreview",
            ],
            Status::Done => &[
                "done",
                "complete",
                "completed",
                "closed",
                "shipped",
                "finished",
            ],
        }
    }
}

/// `name` in lowercase letters and digits ("👀 In review" -> "inreview").
fn norm(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Debug, Clone)]
struct SelectField {
    id: String,
    name: String,
    options: Vec<(String, String)>,
}

impl SelectField {
    /// The option for `status` (In review falls back to In progress).
    fn option(&self, status: Status) -> Option<&str> {
        self.exact(status).or_else(|| {
            (status == Status::InReview)
                .then(|| self.exact(Status::InProgress))
                .flatten()
        })
    }

    /// The option for `status` itself, with no fallback.
    fn exact(&self, status: Status) -> Option<&str> {
        status.names().iter().find_map(|wanted| {
            self.options
                .iter()
                .find(|(_, name)| norm(name) == *wanted)
                .map(|(id, _)| id.as_str())
        })
    }

    fn named(&self, name: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(_, n)| n == name)
            .map(|(id, _)| id.as_str())
    }

    /// The name of the option for `status`.
    fn option_name(&self, status: Status) -> Option<String> {
        let id = self.option(status)?;
        self.options
            .iter()
            .find(|(o, _)| o == id)
            .map(|(_, name)| name.clone())
    }
}

/// The GitHub Project the tracker puts items on.
#[derive(Debug, Clone)]
pub struct Board {
    pub id: String,
    pub title: String,
    pub url: String,
    status: Option<SelectField>,
    agent: Option<String>,
}

/// An issue as tracking needs it.
#[derive(Debug, Clone, Default)]
struct Issue {
    id: String,
    repo: String,
    number: u64,
    title: String,
    url: String,
    open: bool,
    /// Closed as completed, not as not planned or a duplicate (#2975).
    completed: bool,
    reopened: bool,
    /// The event that last reopened it, while it counts as reopened (sub-issues are read
    /// without it).
    last_reopen: Option<String>,
    body: String,
    parent: Option<u64>,
    parent_repo: Option<String>,
    /// Its item on the board, and the item's status.
    item: Option<String>,
    status: Option<String>,
    subs: Vec<Issue>,
    /// Closed and all sub-issues.
    summary: (u64, u64),
    /// Its labels' names (the sub-issues of an issue are read without them).
    labels: Vec<String>,
}

impl Issue {
    /// Whether someone reopened it after the reopen `accepted` (an event's ID). GitHub keeps
    /// saying an issue was reopened, even when the run did it before working on it.
    fn reopened_since(&self, accepted: Option<&String>) -> bool {
        self.reopened && (self.last_reopen.is_none() || self.last_reopen.as_ref() != accepted)
    }
}

/// What a plan draft reads from GitHub about its issue.
#[derive(Debug, Clone, Default)]
pub struct IssueForDraft {
    pub text: String,
    /// The parent, relative to the issue's repository.
    pub parent: Option<NamedIssue>,
    /// Its labels' names: its priority label gives the plan's priority, its severity label
    /// goes to the drafter as context (#1879).
    pub labels: Vec<String>,
}

/// An issue's number and URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRef {
    pub number: u64,
    pub url: String,
}

impl IssueRef {
    pub(crate) fn location(&self) -> Option<(&str, &str)> {
        let (scheme, address) = self.url.split_once(':')?;
        if !matches!(scheme, "http" | "https") {
            return None;
        }
        let (host, path) = address.trim_start_matches('/').split_once('/')?;
        let (repo, _) = path.rsplit_once("/issues/")?;
        crate::github::valid_repo_slug(repo).then_some((host, repo))
    }
}

/// One mutation of a batch: `field(input: $m) { select }`.
#[derive(Clone)]
struct Op {
    field: &'static str,
    input_type: &'static str,
    input: Value,
    select: &'static str,
}

/// An issue to make: its title and text, the id of the issue it is a sub-issue of, and
/// the ids of its labels and issue type.
#[derive(Debug, Clone, Default)]
struct NewIssue {
    title: String,
    body: String,
    parent: Option<String>,
    labels: Vec<String>,
    issue_type: Option<String>,
}

/// What [`Tracker::place`] did: the issues it made, by position, why GitHub refused their
/// labels and types, and the links the account's pacer held back (by position), which
/// weren't sent: of the issues to link (`held`), and of the issues it made that GitHub left
/// without their parent (`held_made`, see [`Unlinked`]). The issues GitHub refused as their
/// parent is full are left to make again under the issue that continues it, which the chain
/// ends with when `continued` (see [`refused_as_full`]).
struct Placed {
    made: Vec<Result<Issue>>,
    refused: Option<String>,
    held: Vec<usize>,
    held_made: Vec<usize>,
    continued: bool,
}

fn op(field: &'static str, input_type: &'static str, input: Value) -> Op {
    Op {
        field,
        input_type,
        input,
        select: "clientMutationId",
    }
}

/// [`op`], answering with the issue's last reopen (see [`Run::note_reopen`]).
fn issue_op(field: &'static str, input_type: &'static str, input: Value) -> Op {
    Op {
        select: "issue { id timelineItems(last: 1, itemTypes: [REOPENED_EVENT]) { nodes { ... on ReopenedEvent { id } } } }",
        ..op(field, input_type, input)
    }
}

/// The event that last reopened issue `v`, if it was read with it.
fn last_reopen(v: &Value) -> Option<String> {
    let id = v.pointer("/timelineItems/nodes/0/id")?.as_str()?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// The comment `body` on issue `subject` (its id) that a run's tracking posts, marked as its
/// own with [`TRACKING_COMMENT`] unless another marker of Proofkin's says so already.
fn tracking_comment(subject: &str, body: &str) -> Op {
    let body = if marked_comment(body) {
        body.to_owned()
    } else {
        format!("{body}\n\n{TRACKING_COMMENT}")
    };
    op(
        "addComment",
        "AddCommentInput",
        json!({ "subjectId": subject, "body": body }),
    )
}

/// Whether comment `body` has a line that starts with one of the markers of the comments a
/// run's tracking posts: [`TRACKING_COMMENT`], a plan record's, a step start's or a
/// continuation's. Text quoted from elsewhere in such a comment is [`defused`], so it can't
/// pass for one.
fn marked_comment(body: &str) -> bool {
    const MARKERS: [&str; 4] = [
        TRACKING_COMMENT,
        PLAN_RECORD_MARKER,
        STEP_START_MARKER,
        CONTINUED_IN,
    ];
    body.lines()
        .map(str::trim_start)
        .any(|line| MARKERS.iter().any(|marker| line.starts_with(marker)))
}

/// What GitHub answered to one mutation of a batch: its data (null if it failed) and the
/// error that names it, if it failed.
struct Answer {
    data: Value,
    error: String,
    /// Whether the error is the mutation's own (its path names it): GitHub answered that
    /// mutation with it, rather than failing the whole request or saying nothing of it.
    own: bool,
}

/// GitHub refused to make an issue, in its words: it answered no issue, with an error of the
/// issue's own.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GitHub refused it: {}", self.0)
    }
}

impl std::error::Error for Refused {}

/// GitHub didn't answer whether it made an issue, and why (#1658): the request failed as a
/// whole (a transport error such as a TLS handshake timeout, a timeout, or an error for the
/// whole request), GitHub answered nothing for the issue, or only that it failed (see
/// [`github_failed`]). It may have made it all the same, so it is looked for before it is
/// made again, and never made again without its assignee, labels or type (see
/// [`Tracker::create_by`]).
#[derive(Debug)]
struct Unanswered(String);

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unanswered {}

/// Whether GitHub didn't answer whether it made the issue `e` failed to make (see
/// [`Unanswered`]).
fn unanswered(e: &anyhow::Error) -> bool {
    e.is::<Unanswered>()
}

/// Whether GitHub's error for one change (`said`) says GitHub failed while making it rather
/// than refused it: its "Something went wrong while executing your query", or a timeout or a
/// server error (see [`crate::github::Transient`]). It may have made the change all the same.
fn github_failed(said: &str) -> bool {
    use crate::github::Transient;
    said.to_lowercase().contains("something went wrong")
        || Transient::of(said).is_some_and(|t| t != Transient::SecondaryRateLimit)
}

/// Why `e` failed, in GitHub's words when it refused an issue.
fn refusal(e: &anyhow::Error) -> String {
    match e.downcast_ref::<Refused>() {
        Some(Refused(why)) => why.clone(),
        None => format!("{e:#}"),
    }
}

/// Whether GitHub said no because the parent issue has its [`MAX_SUB_ISSUES`] ("Parent
/// cannot have more than 100 sub-issues").
fn parent_is_full(why: &str) -> bool {
    let why = why.to_lowercase().replace("sub issue", "sub-issue");
    why.contains("sub-issue") && why.contains(&MAX_SUB_ISSUES.to_string())
}

/// GitHub made an issue, but answered that its parent is full (#1774): it is without that
/// parent, and goes under the issue that continues it (see [`Tracker::place`]) rather than
/// being made again.
#[derive(Debug)]
struct Unlinked(Issue);

impl std::fmt::Display for Unlinked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "GitHub made #{} without its parent, which is full",
            self.0.number
        )
    }
}

impl std::error::Error for Unlinked {}

/// Whether GitHub refused the issue `e` failed to make because its parent is full. GitHub
/// may have made it all the same, as it may the one that gives a parent its 100th sub-issue
/// (#1774): it is looked for under that parent before it is made again under the issue that
/// continues it.
fn refused_as_full(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refused>()
        .is_some_and(|Refused(why)| parent_is_full(why))
}

/// Whether what `e` failed to make or change wasn't because GitHub's limit for creating
/// content was reached: the account's pacer held its request back ([`HeldBack`]), or GitHub
/// refused it for a secondary rate limit ([`api::RateLimited`]). GitHub made none of it, so
/// it can be tried again later.
fn held_back(e: &anyhow::Error) -> bool {
    e.is::<HeldBack>() || e.is::<api::RateLimited>()
}

/// A tracker connected to GitHub with an account.
#[derive(Clone)]
pub struct Tracker {
    api: Arc<dyn Api>,
    /// What spaces the content it creates with the other trackers of its account (see
    /// [`Pacer`]); none: it isn't spaced.
    pacer: Option<Arc<Pacer>>,
    pub config: TrackerConfig,
    /// The account's login (issues are assigned to it).
    pub login: String,
    viewer: String,
    repo_id: String,
    pub repo_url: String,
    /// Who can see the repository's issues: `public`, `private` or `internal` (none if
    /// GitHub didn't say).
    pub visibility: Option<String>,
    pub board: Option<Board>,
    /// Why the board isn't used, e.g. the account lacks the `project` scope.
    pub board_problem: Option<String>,
    /// The scope the account's token lacks for the board, when that is the problem.
    pub board_scope: Option<String>,
    /// The issues it read of other repositories, by node id, which say with which account they
    /// are changed (see [`Tracker::other_api`]).
    elsewhere: Arc<std::sync::Mutex<HashMap<String, Elsewhere>>>,
}

/// An issue of another repository than the tracker's.
#[derive(Debug, Clone)]
struct Elsewhere {
    repo: String,
    /// The node id of the account it was read with, when that isn't the tracker's.
    viewer: Option<String>,
}

/// The account's token lacks the scope the board needs.
#[derive(Debug)]
struct MissingScope {
    login: String,
    host: String,
    scope: &'static str,
}

impl std::fmt::Display for MissingScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the GitHub account {login} can't use projects yet: its token lacks the {scope} scope. \
             Grant it with `proofkin github grant {scope}` or Grant access in the web UI (or run \
             `gh auth refresh --hostname {host} --scopes {scope}` while {login} is the GitHub CLI's active account)",
            login = self.login,
            host = self.host,
            scope = self.scope
        )
    }
}

impl std::error::Error for MissingScope {}

const REPO_QUERY: &str = "query Repo($owner: String!, $name: String!) { viewer { id login } repository(owner: $owner, name: $name) { id url visibility } }";

const BOARD_QUERY: &str = "query Board($login: String!, $number: Int!) { repositoryOwner(login: $login) { ... on ProjectV2Owner { projectV2(number: $number) { id title url fields(first: 50) { nodes { ... on ProjectV2FieldCommon { id name dataType } ... on ProjectV2SingleSelectField { options { id name } } } } } } } }";

const AGENT_FIELD_MUTATION: &str = "mutation AgentField($input: CreateProjectV2FieldInput!) { createProjectV2Field(input: $input) { projectV2Field { ... on ProjectV2Field { id } } } }";

const LABELS_QUERY: &str = "query Labels($owner: String!, $name: String!, $label: String!) { repository(owner: $owner, name: $name) { labels(first: 100, query: $label) { nodes { id name } } } }";

const ISSUE_TYPES_QUERY: &str = "query IssueTypes($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { issueTypes(first: 25) { nodes { id name } } } }";

const CONTINUATION_QUERY: &str = "query Continuation($owner: String!, $name: String!, $number: Int!, $before: String) { repository(owner: $owner, name: $name) { issue(number: $number) { comments(last: 100, before: $before) { pageInfo { hasPreviousPage startCursor } nodes { body viewerDidAuthor authorAssociation } } } } }";

const ISSUE_MARKS_QUERY: &str = "query IssueMarks($id: ID!) { node(id: $id) { ... on Issue { labels(first: 100) { nodes { id } } issueType { id } } } }";

/// The label of a plan of `kind`'s issues: its name, and the colour and description it
/// is made with where the repository has none.
fn kind_label(kind: Kind) -> (&'static str, &'static str, &'static str) {
    match kind {
        Kind::Bug => ("bug", "d73a4a", "Something works wrong"),
        Kind::Feature => ("feature", "0e8a16", "Something new"),
        Kind::Enhancement => ("enhancement", "a2eeef", "Something that works, made better"),
        Kind::Docs => ("documentation", "0075ca", "Documentation only"),
        Kind::Task => (
            "task",
            "c5def5",
            "Not a change to the repository: a document, research, a decision or an event",
        ),
    }
}

/// The issue type of a plan of `kind`'s run issue (its step issues are Tasks).
fn kind_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Bug => "Bug",
        Kind::Feature | Kind::Enhancement => "Feature",
        Kind::Docs | Kind::Task => "Task",
    }
}

/// The issue type of the step issues a run makes.
const STEP_TYPE: &str = "Task";

/// What a run labels and types the issues it makes with (ids): its plan's kind's label,
/// and the issue types of its run issue and of its step issues.
#[derive(Debug, Clone, Default)]
struct Marks {
    label: Option<String>,
    run_type: Option<String>,
    step_type: Option<String>,
}

async fn repository(api: &dyn Api, config: &TrackerConfig) -> Result<Value> {
    let (owner, name) = config
        .repo
        .split_once('/')
        .with_context(|| format!("{:?} is not owner/repo", config.repo))?;
    let data = api
        .graphql(REPO_QUERY, json!({ "owner": owner, "name": name }))
        .await?
        .ok()
        .with_context(|| format!("reading {} on GitHub", config.repo))?;
    if data["repository"].is_null() {
        bail!(
            "{} isn't on {}, or the account can't see it",
            config.repo,
            config.host
        );
    }
    Ok(data)
}

fn visibility(repo: &Value) -> Option<String> {
    let value = repo.get("visibility")?.as_str()?.to_ascii_lowercase();
    ["public", "private", "internal"]
        .contains(&value.as_str())
        .then_some(value)
}

/// The issues a tracked run is on, kept with the run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedRun {
    /// The repository it was tracked in (`owner/repo`), or for a run tracked in Azure Boards,
    /// the Azure DevOps project (`ado:<organization>/<project>`, see [`TrackedRun::in_boards`]).
    /// Older runs have only the issue URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The run's issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<IssueRef>,
    /// The issue the run's issue continues, by number: the one the plan named
    /// (`track: #N`), which has GitHub's maximum of sub-issues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<u64>,
    /// Each step's issue, by step.
    #[serde(default)]
    pub steps: BTreeMap<String, IssueRef>,
    /// The board the issues are on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<String>,
    /// What went wrong while tracking it (the run went on).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// The run's plan record: the comment on its issue that Proofkin keeps up to date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<CommentRef>,
    /// The step issues it still had to make when its issues were last kept (see
    /// [`Run::catch_up`]): a run that goes on after a restart makes them then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub late: Option<LateIssues>,
    /// The run issue's board status just before the run set it In progress, by name (empty if
    /// it had none): it goes back there when the run ends with the issue open, after a restart
    /// too (#2813). Older runs have none, and go back to the status their issue has, unless
    /// that is In progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_before: Option<String>,
    /// Issues confirmed completed when it passed with merged pull requests, including its
    /// own step and run issues. None only for runs saved before #2975.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<Vec<IssueRef>>,
    /// When each of `completed` that was confirmed only after the run ended was, by the issue's
    /// URL, in seconds since the Unix epoch: a retried close, or an incident Fix main first
    /// resolved. The others were as the run ended.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub completed_late: BTreeMap<String, u64>,
    /// Each close skipped or refused, naming the issue and why, even if a retry worked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub close_problems: Vec<String>,
    /// Unconfirmed closes of a passed, merged run, by GitHub node ID. Unlike the
    /// history in `close_problems`, these are removed once settled.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_closes: BTreeMap<String, IssueRef>,
    /// When each of `pending_closes` started, in seconds since the Unix epoch, so retries
    /// stop after a time however often the agent restarts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_since: BTreeMap<String, u64>,
    /// The reopens the run accepted, by its issues' GitHub node IDs: the event that last
    /// reopened each before the run worked on it. Any later one is a person's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accepted_reopens: BTreeMap<String, String>,
    /// The issues the run itself made, noted as GitHub made each: its own issue and its steps',
    /// with those the run it resumes made; in Azure Boards its work item, if it made one, and its
    /// Tasks. Neither an issue a plan names, nor a step issue taken
    /// over from an earlier run or found by its text after GitHub didn't answer, nor an issue
    /// that continues a full one. Runs saved before #4674 have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<IssueRef>,
    /// The GitHub node ID of each of `made`, by its URL: an issue that has the number of one now
    /// but another ID, as in a repository made again under the same name, isn't the run's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub made_ids: BTreeMap<String, String>,
    /// The Tasks of `made` in Azure Boards that the run closed as done, by URL: one that is open
    /// again was reopened by a person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done_tasks: Vec<String>,
    /// What closing `made` as not planned came to, once the run ended without finishing and the
    /// issues it worked on were closed (see [`closed_work`]). None until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_work: Option<ClosedWork>,
}

/// The step issues a tracked run still has to make once GitHub's limit for creating content
/// allows it (see [`Late`]), kept with its issues so it makes them after a restart (#1695).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LateIssues {
    /// Their steps, in the plan's order.
    pub steps: Vec<String>,
    /// What the run's problems said of them when it started, and how many were made since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub made: usize,
    /// Why GitHub didn't answer while making them when the run started, which the note says
    /// (none: GitHub's limit held them back).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unanswered: Option<String>,
    /// The issues besides the run's that they were asked for under (see [`Late::under`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub under: Vec<u64>,
}

/// A comment on GitHub: its node id and its URL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentRef {
    pub id: String,
    pub url: String,
}

/// What a run's plan record says beyond its plan's steps: the plan's ID (see
/// [`RunRecord::plan`]) and text, when the run started, the run it resumes, and the steps
/// that had ended before tracking started (those reused from the run it resumes, or those
/// that ended before its agent restarted).
#[derive(Debug, Clone, Default)]
pub struct PlanInfo {
    pub plan: Option<u64>,
    pub text: Option<String>,
    /// Seconds since the Unix epoch.
    pub started: Option<u64>,
    pub resumes: Option<Resumed>,
    pub ended: BTreeMap<String, StepState>,
    /// What its owner paused of it (#1035): the record says so while it runs.
    pub paused: crate::plan::Paused,
    /// The repositories the run works in (see [`work_repositories`]): when its plan names no
    /// tracker, its project's or the one its one repository maps to tracks it (see
    /// [`Slot::for_run`]). The privacy guard refuses
    /// a tracker more people can read than one of them, or on another host than one's that the
    /// owner didn't map it to, and tracks it only in a private one when some of its folders'
    /// repositories are unknown (see [`guard`]).
    pub repos: WorkRepos,
    /// The folder of the profile's saved runs (see [`crate::profile::Profile::runs_dir`]), where
    /// a run that passed finds the ended runs on its issue that it superseded (see
    /// [`superseded_runs`]). Tracking sets it when the run starts or resumes.
    pub runs: Option<PathBuf>,
}

/// The stopped run a run resumes: its ID, its plan's ID, and the steps it reuses.
#[derive(Debug, Clone, Default)]
pub struct Resumed {
    pub run: String,
    pub plan: Option<u64>,
    pub reused: Vec<String>,
}

/// "plan 136 (run `r1`)", or "run `r1`" for a run without a plan ID.
fn run_name(plan: Option<u64>, run_id: &str) -> String {
    match plan {
        Some(plan) => format!("plan {plan} (run `{run_id}`)"),
        None => format!("run `{run_id}`"),
    }
}

/// [`run_name`] at the start of a sentence.
fn run_name_first(plan: Option<u64>, run_id: &str) -> String {
    match plan {
        Some(plan) => format!("Plan {plan} (run `{run_id}`)"),
        None => format!("Run `{run_id}`"),
    }
}

impl TrackedRun {
    /// Whether the run is tracked in Azure Boards (see [`boards`]): on a work item with a Task
    /// per step, rather than on a GitHub issue.
    pub fn in_boards(&self) -> bool {
        self.repo.as_deref().is_some_and(names_boards)
    }

    /// Where the run is tracked, as a sentence says it: on GitHub, or in Azure Boards.
    pub fn place(&self) -> &'static str {
        if self.in_boards() {
            "in Azure Boards"
        } else {
            "on GitHub"
        }
    }

    /// Where the run is tracked: its issue (and the full one it continues), with a
    /// sub-issue per step; in Azure Boards, its work item, with a Task per step.
    pub fn issue_line(&self) -> Option<String> {
        let issue = self.issue.as_ref()?;
        if self.in_boards() {
            return Some(format!(
                "work item {} ({}), a Task per step",
                issue.number, issue.url
            ));
        }
        Some(match self.continues {
            Some(n) => format!(
                "issue #{}, which continues #{n} (full), a sub-issue per step ({})",
                issue.number, issue.url
            ),
            None => format!(
                "issue #{} ({}), a sub-issue per step",
                issue.number, issue.url
            ),
        })
    }

    /// Lines saying where the run is tracked, and what didn't work.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(line) = self.issue_line() {
            lines.push(format!(
                "tracked {}: {line}{}",
                self.place(),
                self.board
                    .as_ref()
                    .map(|b| format!(", on the board {b}"))
                    .unwrap_or_default()
            ));
        }
        lines.extend(self.warnings(0).map(|p| format!("tracker: {p}")));
        lines
    }

    /// Keeps when each pending close started: `now` for a new one, none for one settled.
    fn date_pending(&mut self, now: u64) {
        self.pending_since
            .retain(|node, _| self.pending_closes.contains_key(node));
        for node in self.pending_closes.keys() {
            self.pending_since.entry(node.clone()).or_insert(now);
        }
    }

    /// Problems since tracking started, including close decisions made at the end.
    pub(crate) fn warnings(&self, known: usize) -> impl Iterator<Item = &String> {
        self.problems.iter().skip(known).chain(&self.close_problems)
    }
}

/// A step's issue during a run.
#[derive(Debug, Clone)]
struct StepIssue {
    id: String,
    repo: String,
    number: u64,
    url: String,
    item: Option<String>,
    open: bool,
    /// Already reopened when we took it up, or reopened by this run.
    reopened: bool,
    /// The event of that reopen.
    last_reopen: Option<String>,
}

impl From<&Issue> for StepIssue {
    fn from(i: &Issue) -> Self {
        StepIssue {
            id: i.id.clone(),
            repo: i.repo.clone(),
            number: i.number,
            url: i.url.clone(),
            item: i.item.clone(),
            open: i.open,
            reopened: i.reopened,
            last_reopen: i.last_reopen.clone(),
        }
    }
}

/// The issues GitHub made for a run, and their node IDs by URL (see [`TrackedRun::made`]).
#[derive(Clone, Default)]
struct Made {
    issues: Vec<IssueRef>,
    ids: BTreeMap<String, String>,
}

impl Made {
    fn note(&mut self, issue: &Issue) {
        let issue = StepIssue::from(issue);
        self.issues.push(issue.reference());
        self.ids.insert(issue.url, issue.id);
    }
}

/// A run being tracked.
struct Run {
    tracker: Tracker,
    run_id: String,
    /// The agent that runs the plan.
    agent: String,
    issue: StepIssue,
    /// The run issue's status on the board before the run set it In progress, by name: where
    /// it goes back to once no run works on it (see [`Working::hold`]).
    previous: Option<String>,
    /// Its hold on the run's issue, which says whether another run works on it too.
    working: Working,
    /// Whether a run made the run's issue (see [`made_by_a_run`]): only then does this run
    /// close it, or set it In review or Done.
    own_issue: bool,
    /// The full issue the run's issue continues (see [`TrackedRun::continues`]).
    continues: Option<u64>,
    steps: BTreeMap<String, StepIssue>,
    /// The issues it made itself.
    made: Made,
    problems: Vec<String>,
    /// Each step's last status and agent on the board.
    last: HashMap<String, (Status, String)>,
    open_runs: Option<OpenRuns>,
    /// The step issues it works on, so a run at the same time doesn't share them.
    claim: Claim,
    /// The text of the plan's issues each step gets, by step (see [`texts::PlanIssues::texts`]),
    /// shared with the run's tasks.
    texts: IssueTexts,
    /// The plan's issues and their comments as last read, to read again when one gets a
    /// comment (#2522).
    plan_issues: texts::PlanIssues,
    /// The subscriptions to the comments on the plan's issues, made before they were first
    /// read, until the run's tracking follows them (see [`texts::PlanIssues::subscribe`]).
    comments: Vec<texts::Commented>,
    /// The run's plan record on GitHub.
    record: Record,
    /// What it does once GitHub's limit for creating content allows it.
    late: Late,
    /// The issue references its steps' tasks carry, and its issues as kept for a restart:
    /// both change as the step issues it makes late are made (see [`Run::share`]).
    refs: IssueRefs,
    kept: Kept,
    /// The issues it worked on that it finished, as [`TrackedRun::completed`] says, once it
    /// passed and read them: none until then.
    completed: Vec<IssueRef>,
    close_problems: Vec<String>,
    /// Set only while finishing a passed run with all its pull requests merged.
    pending_closes: Option<BTreeMap<String, IssueRef>>,
}

/// What a run's tracking does once GitHub's limit for creating content allows it (see
/// [`Run::catch_up`]): what the account's pacer held back when the run started, which its
/// steps don't wait for, the step issues GitHub refused then for a secondary rate limit, and
/// those GitHub didn't answer for (see [`Unanswered`]), which are looked for before they are
/// made again.
#[derive(Default)]
struct Late {
    /// The plan record, to post.
    record: bool,
    /// Changes to make: their request's name, the changes, and what they do.
    ops: Vec<(String, Vec<Op>, String)>,
    /// The step issues to make, by step, in the plan's order.
    issues: Vec<(String, NewIssue)>,
    /// Issues steps name, and step issues GitHub made without their parent (see
    /// [`Unlinked`]), to link as sub-issues of the run's issue, by step.
    links: Vec<(String, Issue)>,
    /// The last state of each step whose issue is still to make, and whether what it ended
    /// with may hold Microsoft 365 content: its issue follows it from there once made.
    states: HashMap<String, (StepState, bool)>,
    /// Not before then: the run's issue couldn't be read to look for them, GitHub didn't
    /// answer while making them, or GitHub refused them with no pacer to wait for.
    at: Option<tokio::time::Instant>,
    /// Why they weren't made the last time, when it wasn't GitHub's limit.
    why: Option<String>,
    /// What the run's problems said of them when it started, and how many were made since.
    note: Option<String>,
    made: usize,
    /// Why GitHub didn't answer while making them when the run started, which the note says
    /// (none: GitHub's limit held them back).
    unanswered: Option<String>,
    /// The issues besides the run's issue that they were asked for under: those continuing an
    /// issue that was full (see [`Tracker::continue_chain`]). GitHub may have made some there,
    /// so they are looked for there too.
    under: Vec<u64>,
}

impl Late {
    fn is_empty(&self) -> bool {
        !self.record && self.ops.is_empty() && self.issues.is_empty() && self.links.is_empty()
    }

    /// What the run keeps of its step issues still to make for a restart (see
    /// [`TrackedRun::late`]): none once there are none.
    fn kept(&self) -> Option<LateIssues> {
        (!self.issues.is_empty()).then(|| LateIssues {
            steps: self.issues.iter().map(|(step, _)| step.clone()).collect(),
            note: self.note.clone(),
            made: self.made,
            unanswered: self.unanswered.clone(),
            under: self.under.clone(),
        })
    }
}

/// A run's plan record: one comment on its issue with the plan's structure, text and
/// progress (see [`Run::record_text`]), edited in place as the run goes on, at most once
/// every [`RECORD_EDIT_GAP`] while it runs, and when it ends.
struct Record {
    comment: Option<CommentRef>,
    plan: Plan,
    info: PlanInfo,
    /// Each step's progress, by step, once it started or ended.
    steps: BTreeMap<String, StepRecord>,
    /// Once the run ended: whether it passed, and its verdict.
    verdict: Option<(bool, String)>,
    ended: Option<u64>,
    /// When it was last posted or edited, and whether it changed since.
    edited: tokio::time::Instant,
    changed: bool,
    /// The steps whose issue was told they started, with who does them.
    announced: HashSet<(String, String)>,
}

impl Record {
    fn new(plan: &Plan, info: &PlanInfo, comment: Option<CommentRef>) -> Self {
        let mut info = info.clone();
        info.started.get_or_insert_with(crate::runs::unix_now);
        Self {
            comment,
            plan: plan.clone(),
            info,
            steps: BTreeMap::new(),
            verdict: None,
            ended: None,
            edited: tokio::time::Instant::now(),
            changed: false,
            announced: HashSet::new(),
        }
    }
}

/// A step's progress in its run's plan record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct StepRecord {
    /// In words: running, done, failed…
    status: String,
    /// Seconds since the Unix epoch.
    started: Option<u64>,
    ended: Option<u64>,
    /// What it ended with, in a sentence: who did it and its evidence, why it failed…
    result: Option<String>,
    /// What the outbound filter removed from the step's words in `result` (#2711): why it
    /// failed.
    removed: crate::outbound::Removed,
    /// Its pull request (number and URL), and the commit that merged it.
    pull: Option<(u64, String)>,
    merge: Option<String>,
    /// Reused from the run this one resumes.
    reused: bool,
}

/// The most of an issue's text a step's task gets: room for a detailed spec.
const MAX_ISSUE_TEXT: usize = 20_000;

/// What a step working on `issue` (of `repo`) gets to read of it: its title and body,
/// without Proofkin's own markers, secrets redacted, cut at [`MAX_ISSUE_TEXT`]
/// characters (saying how much is left out, and where the whole issue is). People wrote
/// it: the task gets it as external content.
fn issue_text(repo: &str, issue: &Issue) -> String {
    let body: Vec<&str> = issue
        .body
        .lines()
        .filter(|l| !l.trim_start().starts_with("<!-- proofkin:"))
        .collect();
    let text = format!(
        "{repo}#{} {}\n\n{}",
        issue.number,
        issue.title.trim(),
        body.join("\n").trim()
    );
    read_text(&text, "issue", &issue.url)
}

/// `text`, which people wrote in an issue or a work item (`what`) at `url`, as a model reads
/// it: secrets redacted, cut at [`MAX_ISSUE_TEXT`] characters, saying how much is left out
/// and where the whole of it is. The Inbox's assigned-work handler reads an issue so too (see
/// [`crate::inbox::actions::assigned_work`]).
pub(crate) fn read_text(text: &str, what: &str, url: &str) -> String {
    let text = crate::redact::redact(text.trim_end()).0;
    match text.char_indices().nth(MAX_ISSUE_TEXT) {
        Some((at, _)) => format!(
            "{}\n[... cut: {} more characters; the whole {what} is {url}]",
            &text[..at],
            text[at..].chars().count()
        ),
        None => text,
    }
}

/// The title of the issue in `text`, as [`issue_text`] wrote it (`owner/repo#N Title` on
/// its first line), if it has one.
pub fn issue_title(text: &str) -> Option<&str> {
    let (reference, title) = text.lines().next()?.split_once(' ')?;
    let title = title.trim();
    (valid_ref(reference) && !title.is_empty()).then_some(title)
}

/// The marker in a step issue's body, so a later run on the same issue finds it.
fn step_marker(step: &str) -> String {
    format!("<!-- proofkin:step={step} -->")
}

/// Whether `issue` is the one run `run_id` made (or took over) for step `step`: its body has
/// the step's marker and names the run, as each step issue's body does (see [`step_body`]).
fn made_for_step(issue: &Issue, run_id: &str, step: &str) -> bool {
    issue.body.contains(&step_marker(step)) && issue.body.contains(&format!("run `{run_id}`"))
}

/// The run a step issue's text (`body`) is of, as its first words name it (see [`step_body`]):
/// the one that made it, or the last that took it over. None once a person rewrote them.
fn run_of_step_issue(body: &str) -> Option<&str> {
    let mut lines = body.lines().filter(|line| line.starts_with("Step `"));
    let (_, rest) = lines.find_map(|line| line.split_once("run `"))?;
    Some(rest.split_once('`')?.0)
}

/// The start of the marker in the body of a run's issue that a run made (see [`run_body`]).
const RUN_MARKER: &str = "<!-- proofkin:run=";

/// Whether `issue` is a run's issue that a Proofkin run made (`track: <title>`, or no
/// `track:`): only such an issue is closed when its run's work is done. An issue a person
/// named with `track: #N` (an epic, a bucket of findings) may hold other work, so a run
/// leaves it open.
fn made_by_a_run(issue: &Issue) -> bool {
    issue.body.contains(RUN_MARKER)
}

type IssueKey = (String, String, u64);

/// A run's claim on its step issues, given up when the run is dropped:
/// when it has ended, or was cancelled.
struct Claim {
    api: Arc<dyn Api>,
    host: String,
    issues: HashSet<IssueKey>,
}

impl Claim {
    fn new(tracker: &Tracker) -> Self {
        Self {
            api: tracker.api.clone(),
            host: tracker.config.host.clone(),
            issues: HashSet::new(),
        }
    }

    /// Only take over a free sub-issue. Explicitly named or resumed issues, on the
    /// other hand, can be shared and must count every live run.
    fn take(&mut self, issue: &Issue) -> bool {
        self.register(issue, false)
    }

    fn register(&mut self, issue: &Issue, shared: bool) -> bool {
        let key = (
            self.host.clone(),
            issue.repo.to_ascii_lowercase(),
            issue.number,
        );
        if self.issues.contains(&key) {
            return true;
        }
        let mut used = self.api.working().steps();
        let count = used.entry(key.clone()).or_default();
        if *count > 0 && !shared {
            return false;
        }
        *count += 1;
        self.issues.insert(key);
        true
    }

    /// Whether another run in this process works on issue `repo#number` as one of its steps'
    /// issues.
    fn others_use(&self, repo: &str, number: u64) -> bool {
        let key = (self.host.clone(), repo.to_ascii_lowercase(), number);
        let used = self.api.working().steps();
        used.get(&key).copied().unwrap_or(0) > usize::from(self.issues.contains(&key))
    }

    fn release(&mut self) {
        let mut used = self.api.working().steps();
        for key in self.issues.drain() {
            if let Some(count) = used.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    used.remove(&key);
                }
            }
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.release();
    }
}

/// The issues runs work on now (each run's issue), by host, repository and number: how many
/// runs work on each, and the board status it goes back to once none does (see [`Working`]).
/// Those of every run in this process are in [`WORKING`]; a fake GitHub in tests has its own.
#[derive(Default)]
pub struct WorkingIssues {
    runs: std::sync::Mutex<WorkingMap>,
    steps: std::sync::Mutex<BTreeMap<IssueKey, usize>>,
}

/// Each issue runs work on, by host, repository and number: how many, and the status to go
/// back to.
type WorkingMap = BTreeMap<IssueKey, (usize, Option<String>)>;

/// The issues the runs in this process work on now.
static WORKING: WorkingIssues = WorkingIssues {
    runs: std::sync::Mutex::new(BTreeMap::new()),
    steps: std::sync::Mutex::new(BTreeMap::new()),
};

impl WorkingIssues {
    fn lock(&self) -> std::sync::MutexGuard<'_, WorkingMap> {
        self.runs.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn steps(&self) -> std::sync::MutexGuard<'_, BTreeMap<IssueKey, usize>> {
        self.steps.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn step_in_use(&self, host: &str, repo: &str, number: u64) -> bool {
        let key = (host.to_owned(), repo.to_ascii_lowercase(), number);
        self.steps().contains_key(&key)
    }

    /// How many runs work on issue `repo#number` on `host` now.
    fn runs(&self, host: &str, repo: &str, number: u64) -> usize {
        let key = (host.to_owned(), repo.to_ascii_lowercase(), number);
        self.lock().get(&key).map_or(0, |(runs, _)| *runs)
    }
}

/// A run's hold on its issue in [`WorkingIssues`], given up when the run is dropped: when it
/// has ended, or was cancelled. "In progress" on the board means a plan works on the issue now
/// (#2813): a run that ends while another still works on its issue leaves it In progress, and
/// a run that starts on it meanwhile keeps the status the first found it in, to go back to.
struct Working {
    api: Arc<dyn Api>,
    key: (String, String, u64),
    /// Given up already, as its run ended (see [`Working::release`]).
    released: bool,
}

impl Working {
    /// Holds `issue` for a run of `tracker`'s that found it in board status `before`: the
    /// hold, and the status the issue goes back to once no run works on it, `before` unless
    /// another run works on it already, which found it first.
    fn hold(tracker: &Tracker, issue: &Issue, before: Option<String>) -> (Self, Option<String>) {
        let key = (
            tracker.config.host.clone(),
            issue.repo.to_ascii_lowercase(),
            issue.number,
        );
        let api = tracker.api.clone();
        let earlier = {
            let mut working = api.working().lock();
            let (runs, earlier) = working.entry(key.clone()).or_insert((0, before));
            *runs += 1;
            earlier.clone()
        };
        (
            Self {
                api,
                key,
                released: false,
            },
            earlier,
        )
    }

    /// Gives up the hold as its run ends: whether another run still works on its issue. In
    /// one step, so of runs on the issue that end at once, only the last finds none.
    fn release(&mut self) -> bool {
        let mut working = self.api.working().lock();
        if !std::mem::replace(&mut self.released, true)
            && let Some((runs, _)) = working.get_mut(&self.key)
        {
            *runs -= 1;
            if *runs == 0 {
                working.remove(&self.key);
            }
        }
        working.get(&self.key).is_some_and(|(runs, _)| *runs > 0)
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_issue_comes_whole_and_one_past_the_limit_says_what_was_cut() {
        let issue = |body: String| Issue {
            id: "I_160".into(),
            number: 160,
            title: "Spec".into(),
            url: "https://github.com/acme/app/issues/160".into(),
            open: true,
            completed: false,
            reopened: false,
            last_reopen: None,
            body,
            parent: None,
            parent_repo: None,
            repo: "acme/app".into(),
            item: None,
            status: None,
            subs: Vec::new(),
            summary: (0, 0),
            labels: Vec::new(),
        };
        // A detailed spec of several thousand characters comes whole.
        let spec = "x".repeat(15_000);
        assert_eq!(
            issue_text("acme/app", &issue(spec.clone())),
            format!("acme/app#160 Spec\n\n{spec}")
        );
        // Past the limit, the cut says how much is left out and where the whole issue is.
        let text = issue_text("acme/app", &issue("y".repeat(MAX_ISSUE_TEXT)));
        let (kept, cut) = text.split_once("\n[... cut: ").unwrap();
        assert_eq!(kept.chars().count(), MAX_ISSUE_TEXT);
        assert_eq!(
            cut,
            "19 more characters; the whole issue is https://github.com/acme/app/issues/160]"
        );
    }

    #[test]
    fn an_issue_steps_title_is_read_back_from_its_text() {
        let issue = Issue {
            id: "I_13".into(),
            number: 13,
            title: " Add the orders API ".into(),
            url: "https://github.com/acme/app/issues/13".into(),
            open: true,
            completed: false,
            reopened: false,
            last_reopen: None,
            body: "GET /orders".into(),
            parent: None,
            parent_repo: None,
            repo: "acme/app".into(),
            item: None,
            status: None,
            subs: Vec::new(),
            summary: (0, 0),
            labels: Vec::new(),
        };
        assert_eq!(
            issue_title(&issue_text("acme/app", &issue)),
            Some("Add the orders API")
        );
        for other in [
            "",
            "Add the orders API",
            "#13 Add it",
            "acme/app#13 ",
            "acme/app#x Add it",
        ] {
            assert_eq!(issue_title(other), None, "{other:?}");
        }
    }
}
