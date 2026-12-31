use std::collections::BTreeMap;

use super::*;
use proofkin::audit::{InboxDeleteEvent, InboxDoneEvent, InboxFrom};
use proofkin::inbox::actions::{
    self, ActionKind, ActionPolicy, AutoWhen, Budget, Follow, Followed, Follows, Handler,
    HandlerChange, Handlers, Mode, Policy, Until, Where, assigned_work, builtin, follows,
};
use proofkin::inbox::{
    self, ChannelRef, InboxRepos, RepoChange, Requests, State, WorkItems, digest, repos, view,
};
use proofkin::owner_keeps::{KeepsChange, OwnerKeeps};
use proofkin::repo_account::{RepoAccounts, RepoRef};
use proofkin::repo_settings::{RepoKeeps, UNREADABLE, change_keeps, describe_keeps, same_repo};
use proofkin::settings_history::Origin;

#[derive(Subcommand)]
pub(super) enum InboxCommand {
    /// List the Inbox's requests: those waiting for you first, then those not triaged yet,
    /// then the rest. Newest first per state, by when you marked it done for done requests,
    /// or when it was last asked otherwise. Nothing acts on them.
    #[command(after_help = "\
examples:
  proofkin inbox list --profile alice
  proofkin inbox list --state waiting --profile alice
  proofkin inbox list --state done --profile alice
  proofkin inbox list --state done-elsewhere --profile alice
  proofkin inbox list --all --json --profile alice")]
    List {
        /// Only the requests in this state.
        #[arg(long, value_enum)]
        state: Option<StateArg>,
        /// Include ignored, archived and done requests, including those done elsewhere.
        #[arg(long)]
        all: bool,
        /// Print the requests, and how often triage was right per kind, as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show a request: each place it was asked with its link there, what triage said and why,
    /// your grade of it, and its messages.
    Show {
        /// The request's ID, as `proofkin inbox list` shows it.
        id: String,
        /// Print it as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ignore a request. Chatter about it doesn't bring it back, but a new direct ask does: an
    /// @mention, a review request, a message to you alone or an assignment. `proofkin inbox
    /// unignore` brings it back too.
    Ignore {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop ignoring a request: it goes back to where its triage put it, or is triaged again
    /// when it changed since. Brings back a request done elsewhere the same way; it stays back
    /// until something new happens to the pull request, issue or work item it is about.
    Unignore {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Have a request triaged again, ignored or not: the agent triages it at its next look.
    Retriage {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark requests done. They leave the counts but stay in `proofkin inbox list --state done`.
    Done {
        /// The requests' IDs, as `proofkin inbox list` shows them.
        #[arg(required = true)]
        ids: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Undo marking requests done: each goes back to the state it had.
    Undone {
        /// The requests' IDs, as `proofkin inbox list --state done` shows them.
        #[arg(required = true)]
        ids: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Archive requests: each leaves every other list and count, and `proofkin inbox list
    /// --state archived` lists it, until you unarchive it or someone asks you directly again.
    #[command(after_help = "\
examples:
  proofkin inbox archive 1a2b3c4d --profile alice
  proofkin inbox archive 1a2b3c4d 5e6f7a8b --profile alice")]
    Archive {
        /// The requests' IDs, as `proofkin inbox list` shows them.
        #[arg(required = true)]
        ids: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Unarchive requests: each goes back to the state it had when you archived it.
    #[command(after_help = "\
examples:
  proofkin inbox unarchive 1a2b3c4d --profile alice")]
    Unarchive {
        /// The archived requests' IDs, as `proofkin inbox list --state archived` shows them.
        #[arg(required = true)]
        ids: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Delete requests, or all the ignored, done-elsewhere or archived ones: each leaves every
    /// list and count at once, and `proofkin inbox undelete` brings it back until its Undo
    /// window ends, as the delete prints; after that it is gone for good, with its handlers'
    /// runs, follows and answers. A request a handler's run or a follow still works on isn't
    /// deleted, and says why. The audit log notes each delete by the requests' IDs only.
    #[command(after_help = "\
examples:
  proofkin inbox delete 1a2b3c4d 5e6f7a8b --profile alice
  proofkin inbox delete --state ignored --profile alice")]
    Delete {
        /// The requests' IDs, as `proofkin inbox list` shows them.
        #[arg(required_unless_present = "state", conflicts_with = "state")]
        ids: Vec<String>,
        /// Delete all the requests in this state: ignored, done-elsewhere or archived.
        #[arg(long, value_enum)]
        state: Option<StateArg>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Undo deleting requests, until the delete's Undo window ends: each is back as it was.
    #[command(after_help = "\
examples:
  proofkin inbox undelete 1a2b3c4d 5e6f7a8b --profile alice")]
    Undelete {
        /// The deleted requests' IDs, as `proofkin inbox delete` printed them.
        #[arg(required = true)]
        ids: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The Inbox's daily digest: what it would hold now, where it goes and where the last one
    /// went; or turn it on or off. It goes each morning through your sign-off notices
    /// (proofkin workiq notices mail|teams): by mail in full, in Teams only its counts.
    #[command(after_help = "\
examples:
  proofkin inbox digest --profile alice
  proofkin inbox digest --daily off --profile alice")]
    Digest {
        /// Turn the daily digest on (the default) or off.
        #[arg(long, value_enum)]
        daily: Option<Switch>,
        /// Print the digest as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Each connected repository's Inbox settings: the Inbox looks only while one is on.
    #[command(subcommand)]
    Repo(InboxRepoCommand),
    /// The Inbox's handlers: each runs on the requests triage gives its kind and proposes what
    /// to do, each action going by its policy (off, practice, ask or auto), and can follow
    /// what a request names until it is done.
    #[command(subcommand)]
    Action(InboxActionCommand),
    /// The built-in assigned-work handler's settings (inbox/assigned-work.json): whether it
    /// takes work only in work repositories, your own names on each host, and the members that
    /// may run the plans of each repository's work; and the work it follows through.
    #[command(subcommand)]
    AssignedWork(InboxAssignedWorkCommand),
    /// The handlers' follows: list them, stop one, or give one more hours or runs.
    #[command(subcommand)]
    Follow(InboxFollowCommand),
}

#[derive(Subcommand)]
pub(super) enum InboxAssignedWorkCommand {
    /// Show its settings, and the issues and work items it follows through with their plans'
    /// pull requests.
    #[command(after_help = "\
examples:
  proofkin inbox assigned-work show --profile alice
  proofkin inbox assigned-work show --json --profile alice")]
    Show {
        /// Print them as JSON, as the web UI's API answers them.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change its settings: what you leave out stays as it is.
    #[command(after_help = "\
examples:
  proofkin inbox assigned-work set --members github.com/contoso-labs/widgets=devbox1,#work --profile alice
  proofkin inbox assigned-work set --me github.com=alice-gh --me dev.azure.com=alice@contoso.com --profile alice
  proofkin inbox assigned-work set --work-repositories-only on --no-members github.com/contoso-labs/widgets --profile alice
Without members for a repository, no plan is drafted for its work. Name a repository as
proofkin inbox repo list shows it, or by its URL; a peer by its name on your allowlist, a squad
as #squad, and #any for every peer. The handler reads its settings again at each run, and each
plan drafted or started.")]
    Set {
        /// Take work only in work repositories (proofkin inbox repo set <repo> --work), or, off,
        /// in every repository on for the Inbox.
        #[arg(long, value_enum)]
        work_repositories_only: Option<Switch>,
        /// Your own names on a host, as HOST=NAME,NAME: GitHub logins, or Azure DevOps user
        /// names; replaces that host's (repeat for more hosts).
        #[arg(long = "me", value_name = "HOST=NAMES")]
        me: Vec<String>,
        /// Forget your names on a host (repeat for more).
        #[arg(long = "no-me", value_name = "HOST")]
        no_me: Vec<String>,
        /// The members that may run the plans of a repository's work, as REPO=MEMBER,MEMBER:
        /// peers and #squads; replaces that repository's (repeat for more repositories).
        #[arg(long = "members", value_name = "REPO=MEMBERS")]
        members: Vec<String>,
        /// No member may run the plans of a repository's work any more (repeat for more).
        #[arg(long = "no-members", value_name = "REPO")]
        no_members: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum InboxFollowCommand {
    /// List the follows, newest first: what each follows and until when, where it stands, its
    /// runs and looks, and when it looks next and stops at the latest.
    #[command(after_help = "\
examples:
  proofkin inbox follow list --profile alice
  proofkin inbox follow list --json --profile alice")]
    List {
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop a follow: it looks no more. Its handler goes on running on its request's triages.
    Stop {
        /// The follow's ID, as `proofkin inbox follow list` shows it.
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Give a follow more hours or runs: never past 14 days from when it started, nor 100 runs.
    #[command(after_help = "\
examples:
  proofkin inbox follow extend 3f9a1c07 --hours 24 --profile alice
  proofkin inbox follow extend 3f9a1c07 --runs 5 --profile alice")]
    Extend {
        /// The follow's ID, as `proofkin inbox follow list` shows it.
        id: String,
        /// The hours to add.
        #[arg(long, value_name = "HOURS", default_value_t = 0)]
        hours: u32,
        /// The runs to add.
        #[arg(long, value_name = "N", default_value_t = 0)]
        runs: u32,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum InboxActionCommand {
    /// List the handlers, each with its kind and what it covers, whether it is on, its actions
    /// with their policies (each repository's own in brackets), when auto acts, the start of
    /// its instructions, its skills, tools, follow and budget.
    #[command(after_help = "\
examples:
  proofkin inbox action list --profile alice
  proofkin inbox action list --json --profile alice")]
    List {
        /// Print them as JSON, with the actions and policies a handler can have.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add a handler for a kind of request: triage gives the kind to the requests it covers,
    /// and the handler runs on each one that waits for you, proposing only the actions it may
    /// take. Each goes by its policy.
    #[command(after_help = "\
examples:
  proofkin inbox action add review --about \"Someone asks you to review a pull request\" --action review --action approve --profile alice
  proofkin inbox action add review --about \"Someone asks you to review a pull request\" --instructions \"Look at the tests first.\" --skills code-review --mcp tickets=get_ticket --action review=ask --action approve@github.com/contoso-labs/widgets=auto --auto always --until pull-request-approved --every-mins 10 --profile alice
  proofkin inbox action add release --about \"Someone asks when a release ships\" --action reply --until-condition \"the release date is posted\" --for-hours 48 --places one-on-one,mail --profile alice
  proofkin inbox action add pr-review --builtin pr-review --setting max_lines=800 --setting tone=friendly --profile alice
A policy is off (it doesn't take the action), practice (the default: it drafts the exact change
it would make, for you to grade), ask (the exact change waits for your sign-off) or auto (it
makes it at once, within the handler's limits, only while you are away unless --auto always).
In practice (--mode practice), every change it proposes is drafted for you to grade, whatever
its policy; live, each goes by its policy. A handler of your own kind starts live, and one made
from a built-in handler in practice, until you take it live (--mode live).
Approving a pull request asks unless you say otherwise. It approves on its own only in the
repositories you opt in, one by one (--action approve@<repo>=auto), while automatic approvals
aren't forbidden (proofkin share approve-auto): your organization may require a human reviewer,
and an automatic approval isn't one. Name a repository as proofkin inbox repo list shows it, or
by its URL. The skills (proofkin skill list) and MCP servers (proofkin mcp list) must be the
profile's: name each server's tools one by one, and pick ones that only read; Work IQ can't be
one. With --until or --until-condition, it follows what each request names (a pull request, a
work item or issue, a mail or Teams thread) until that is done, looking every 15 minutes, for 72
hours and 10 runs at most unless you say otherwise. A built-in handler's own settings are
--setting NAME=VALUE: pr-review's max_lines, max_files, max_reviews_per_day, squad and tone, and
repo-question's send_conversation=true, which sends what was said around a question to the task
that answers it, only on a squad member that is your own peer, on a company-managed machine.")]
    Add {
        /// The kind of request it handles, as triage names it: letters, digits, '-', '_' and
        /// '.'.
        kind: String,
        /// Make it from this built-in handler, which brings what its kind covers and its
        /// actions with their policies until you change them.
        #[arg(long, value_name = "NAME")]
        builtin: Option<String>,
        /// Add it turned off: it doesn't run until you turn it on (proofkin inbox action set
        /// <kind> --on).
        #[arg(long)]
        off: bool,
        #[command(flatten)]
        settings: HandlerArgs,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change a handler: what you leave out stays as it is.
    #[command(after_help = "\
examples:
  proofkin inbox action set review --action approve@github.com/contoso-labs/widgets=auto --profile alice
  proofkin inbox action set review --action review=ask --no-action plan --profile alice
  proofkin inbox action set review --until pull-request-merged --max-runs 20 --profile alice
  proofkin inbox action set pr-review --mode live --setting max_reviews_per_day=2 --profile alice
  proofkin inbox action set review --off --profile alice
--action changes only the actions it names, and --no-action takes one away, or with @<repo> only
that repository's own policy of it. --skills, --mcp and --places replace the lists. A new
--until keeps the follow's bounds. --setting changes only the settings it names, and NAME= puts
one back at its default. Opting a repository in to approving on its own prints that your
organization may require a human reviewer, and is refused while automatic approvals are
forbidden. The agent uses the change from its next look.")]
    Set {
        /// The handler's kind, as `proofkin inbox action list` shows it.
        kind: String,
        /// Turn it on.
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// Turn it off: it doesn't run, and its follows stop.
        #[arg(long)]
        off: bool,
        #[command(flatten)]
        settings: HandlerArgs,
        /// Remove its skills.
        #[arg(long, conflicts_with = "skills")]
        no_skills: bool,
        /// Remove its MCP tools.
        #[arg(long, conflicts_with = "mcp")]
        no_mcp: bool,
        /// Take an action away from it, or with @REPO only that repository's own policy of it
        /// (repeat for more).
        #[arg(long = "no-action", value_name = "ACTION[@REPO]", value_parser = dropped_action)]
        no_actions: Vec<Dropped>,
        /// Stop following: its follows stop, and it starts no more.
        #[arg(
            long,
            conflicts_with_all = ["until", "until_condition", "every_mins", "for_hours", "max_runs"]
        )]
        no_follow: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a handler: its follows stop, and its runs stay in the Inbox until they expire.
    Remove {
        /// The handler's kind, as `proofkin inbox action list` shows it.
        kind: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The handlers' follows: list them, each with where it stands, its next look and its
    /// deadline; stop one; or give one more time or runs.
    #[command(subcommand)]
    Follows(InboxFollowsCommand),
}

#[derive(Subcommand)]
pub(super) enum InboxFollowsCommand {
    /// List the follows, newest first: what each follows and until when; where it stands, with
    /// its runs and looks, and why it waits or ended; and while it follows, when it looks next
    /// and when it stops at the latest.
    #[command(after_help = "\
examples:
  proofkin inbox action follows list --profile alice
  proofkin inbox action follows list --json --profile alice
A pull request review handler's follow (pr-review) makes a run of each review of a new head: it
stops after its last, past its deadline, or once the pull request is approved, merged or closed.")]
    List {
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop a follow: it looks no more, and its handler goes on running on its request's
    /// triages.
    Stop {
        /// The follow's ID, as `proofkin inbox action follows list` shows it.
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Give a follow more time or more runs: never past 14 days from when it started, nor 100
    /// runs.
    #[command(after_help = "\
examples:
  proofkin inbox action follows extend 0a1b2c3d --hours 24 --profile alice
  proofkin inbox action follows extend 0a1b2c3d --runs 2 --profile alice")]
    Extend {
        /// The follow's ID, as `proofkin inbox action follows list` shows it.
        id: String,
        /// The hours to add to its deadline.
        #[arg(long, value_name = "HOURS")]
        hours: Option<u32>,
        /// The runs to add to its most runs.
        #[arg(long, value_name = "N")]
        runs: Option<u32>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// A handler's settings, as `proofkin inbox action add` and `set` take them.
#[derive(ClapArgs)]
pub(super) struct HandlerArgs {
    /// What its kind covers, in one line: triage reads it to give requests the kind. A built-in
    /// handler's kind has its built-in's unless you give one.
    #[arg(long, value_name = "TEXT")]
    about: Option<String>,
    /// Whether it practices, drafting every change for you to grade whatever its policy, or
    /// is live, each change going by its policy.
    #[arg(long, value_enum)]
    mode: Option<ModeArg>,
    /// Where it takes requests, separated by commas: one-on-one (your 1:1 chats in Teams),
    /// group-chats, channels, mail, github and azure-devops; or everywhere (the default).
    #[arg(long, value_name = "PLACES", value_parser = places_named)]
    places: Option<Places>,
    /// Your instructions to its model, at most 4000 characters; "" for none.
    #[arg(long, value_name = "TEXT")]
    instructions: Option<String>,
    /// The skills its model uses, separated by commas; replaces its skills.
    #[arg(long, value_name = "SKILLS", value_delimiter = ',')]
    skills: Option<Vec<String>>,
    /// An MCP server of the profile's and the read-only tools its model may use from it, named
    /// one by one: SERVER=TOOL1,TOOL2 (repeat for more); replaces its tools.
    #[arg(long, value_name = "SERVER=TOOLS")]
    mcp: Vec<String>,
    /// An action it may take with its policy where no repository has its own: ACTION=POLICY,
    /// or ACTION for its default (practice; ask for approve); or a connected repository's own
    /// policy of it: ACTION@REPO=POLICY (repeat for more). The actions: reply, reply-mail,
    /// comment, review, approve, plan and file. The policies: off, practice, ask and auto.
    #[arg(
        long = "action",
        value_name = "ACTION[@REPO][=POLICY]",
        value_parser = action_policy
    )]
    actions: Vec<ActionArg>,
    /// When auto acts: only while you are away (the default), or always.
    #[arg(long, value_enum)]
    auto: Option<AutoArg>,
    /// Follow what each request names until this is done.
    #[arg(long, value_enum, conflicts_with = "until_condition")]
    until: Option<UntilArg>,
    /// Follow what each request names until a condition of your own, in a line, which its model
    /// checks with evidence.
    #[arg(long, value_name = "TEXT")]
    until_condition: Option<String>,
    /// How often the follow looks, in minutes: 5 to 1440 (15 by default).
    #[arg(long, value_name = "MINUTES")]
    every_mins: Option<u32>,
    /// How long the follow lasts at most, in hours: 1 to 336, which is 14 days (72 by
    /// default).
    #[arg(long, value_name = "HOURS")]
    for_hours: Option<u32>,
    /// The most runs the follow makes: 1 to 100 (10 by default).
    #[arg(long, value_name = "N")]
    max_runs: Option<u32>,
    /// The most model calls it makes a day: 1 to 1000 (50 by default).
    #[arg(long, value_name = "N")]
    model_calls_per_day: Option<u32>,
    /// The most Work IQ calls it makes a day, on the stand-in's daily Work IQ budget (50 by
    /// default).
    #[arg(long, value_name = "N")]
    workiq_calls_per_day: Option<u32>,
    /// The most looks its follows make a day: 1 to 5000 (300 by default).
    #[arg(long, value_name = "N")]
    looks_per_day: Option<u32>,
    /// One of a built-in handler's own settings, NAME=VALUE (repeat for more), such as
    /// max_lines=800 or tone=friendly for pr-review; NAME= puts it back at its default.
    #[arg(long = "setting", value_name = "NAME=VALUE", value_parser = setting_of)]
    setting: Vec<SettingArg>,
}

/// Whether a handler practices or is live, as `--mode` takes it.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum ModeArg {
    /// Every change it proposes is drafted for you to grade, whatever its policy.
    Practice,
    /// Each change goes by its policy.
    Live,
}

impl ModeArg {
    fn mode(self) -> Mode {
        match self {
            Self::Practice => Mode::Practice,
            Self::Live => Mode::Live,
        }
    }
}

/// Where a handler takes requests, as `--places` takes them: none for everywhere.
#[derive(Clone)]
pub(super) struct Places(Vec<Where>);

/// `--places`' value: `everywhere`, or places separated by commas, each named once or more.
fn places_named(given: &str) -> Result<Places, String> {
    if given.trim().eq_ignore_ascii_case("everywhere") {
        return Ok(Places(Vec::new()));
    }
    let named = given
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let places = named
        .map(|name| {
            Where::named(name).ok_or_else(|| {
                let known = Where::ALL.map(Where::name).join(", ");
                format!("{name:?} isn't a place (they are {known}, or everywhere)")
            })
        })
        .collect::<Result<Vec<Where>, String>>()?;
    if places.is_empty() {
        return Err("name the places it takes requests in, or everywhere".to_owned());
    }
    Ok(Places(places))
}

/// A built-in handler's own setting, as `--setting` takes it: its name, and its value, none
/// for its default.
#[derive(Clone)]
pub(super) struct SettingArg {
    name: String,
    value: serde_json::Value,
}

/// `--setting`'s value: `NAME=VALUE`, a whole number or true or false as such and anything
/// else as text; `NAME=` for its default.
fn setting_of(given: &str) -> Result<SettingArg, String> {
    let Some((name, value)) = given.split_once('=') else {
        return Err(format!("give the setting as NAME=VALUE, not {given:?}"));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(format!("name the setting before the = of {given:?}"));
    }
    let value = value.trim();
    let value = match serde_json::from_str::<serde_json::Value>(value) {
        _ if value.is_empty() => serde_json::Value::Null,
        Ok(plain @ (serde_json::Value::Number(_) | serde_json::Value::Bool(_))) => plain,
        _ => serde_json::Value::String(value.to_owned()),
    };
    Ok(SettingArg {
        name: name.to_owned(),
        value,
    })
}

/// When a handler's auto acts, as `--auto` takes it.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum AutoArg {
    /// Only while you are away: while your Outlook automatic replies are on, as the stand-in
    /// reads them, or while proofkin standin away on says so.
    Away,
    /// Whether you are away or not.
    Always,
}

impl AutoArg {
    fn when(self) -> AutoWhen {
        match self {
            Self::Away => AutoWhen::Away,
            Self::Always => AutoWhen::Always,
        }
    }
}

/// What a handler's follow waits for, as `--until` takes it.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum UntilArg {
    /// The pull request the request names is approved.
    PullRequestApproved,
    /// It is merged.
    PullRequestMerged,
    /// It is closed, merged or not.
    PullRequestClosed,
    /// The work item or issue the request names is resolved.
    WorkItemResolved,
    /// The mail the request was asked in is answered.
    MailAnswered,
}

impl UntilArg {
    fn until(self) -> Until {
        match self {
            Self::PullRequestApproved => Until::PullRequestApproved,
            Self::PullRequestMerged => Until::PullRequestMerged,
            Self::PullRequestClosed => Until::PullRequestClosed,
            Self::WorkItemResolved => Until::WorkItemResolved,
            Self::MailAnswered => Until::MailAnswered,
        }
    }
}

/// An action and its policy, as `--action` takes them: `ACTION`, `ACTION=POLICY` or
/// `ACTION@REPO=POLICY`.
#[derive(Clone)]
pub(super) struct ActionArg {
    action: ActionKind,
    /// The repository whose own policy it is, as given.
    repo: Option<String>,
    policy: Option<Policy>,
}

/// An action taken away, as `--no-action` takes it: `ACTION`, or `ACTION@REPO` for only a
/// repository's own policy of it.
#[derive(Clone)]
pub(super) struct Dropped {
    action: ActionKind,
    /// The repository, as given.
    repo: Option<String>,
}

/// The action called `name`, in any case.
fn action_named(name: &str) -> Result<ActionKind, String> {
    ActionKind::named(name).ok_or_else(|| {
        let known = ActionKind::ALL.map(ActionKind::name).join(", ");
        format!("{:?} isn't an action (they are {known})", name.trim())
    })
}

/// The policy called `name`, in any case.
fn policy_named(name: &str) -> Result<Policy, String> {
    let name = name.trim();
    let policy = Policy::ALL
        .into_iter()
        .find(|policy| policy.name().eq_ignore_ascii_case(name));
    policy.ok_or_else(|| {
        let known = Policy::ALL.map(Policy::name).join(", ");
        format!("{name:?} isn't a policy (they are {known})")
    })
}

/// The action `given` names (`ACTION` or `ACTION@REPO`), and its repository if it names one.
fn action_in(given: &str) -> Result<(ActionKind, Option<String>), String> {
    let Some((name, repo)) = given.split_once('@') else {
        return Ok((action_named(given)?, None));
    };
    let repo = repo.trim();
    if repo.is_empty() {
        return Err(format!("name the repository after the @ of {given:?}"));
    }
    Ok((action_named(name)?, Some(repo.to_owned())))
}

/// `--action`'s value: `ACTION`, `ACTION=POLICY` or `ACTION@REPO=POLICY`. Approving on its own
/// is only for the repositories opted in one by one, so `approve=auto` is refused.
fn action_policy(given: &str) -> Result<ActionArg, String> {
    let (named, policy) = match given.rsplit_once('=') {
        Some((named, policy)) => (named, Some(policy_named(policy)?)),
        None => (given, None),
    };
    let (action, repo) = action_in(named)?;
    if repo.is_some() && policy.is_none() {
        return Err(format!(
            "give the repository's own policy, as {action}@REPO=POLICY"
        ));
    }
    if action == ActionKind::Approve && repo.is_none() && policy == Some(Policy::Auto) {
        return Err(
            "approving on its own is only for the repositories you opt in, one by one, as \
             approve@REPO=auto: an approval is in your name"
                .to_owned(),
        );
    }
    Ok(ActionArg {
        action,
        repo,
        policy,
    })
}

/// `--no-action`'s value: `ACTION`, or `ACTION@REPO`.
fn dropped_action(given: &str) -> Result<Dropped, String> {
    if given.contains('=') {
        return Err("--no-action takes ACTION or ACTION@REPO, without a policy".to_owned());
    }
    let (action, repo) = action_in(given)?;
    Ok(Dropped { action, repo })
}

#[derive(Subcommand)]
pub(super) enum InboxRepoCommand {
    /// List each connected repository's Inbox settings, and whether merges and sign-offs stay
    /// with the owner in it and in any other repository set so.
    List {
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change a connected repository's Inbox settings, or whether a repository's merges and
    /// sign-offs stay with you: what you leave out stays as it is.
    #[command(after_help = "\
examples:
  proofkin inbox repo set github.com/contoso-labs/widgets --merge owner --delegate off --profile alice
  proofkin inbox repo set github.com/contoso-labs/widgets --on --description \"The widget service\" --profile alice
  proofkin inbox repo set github.com/contoso-labs/widgets --keyword widget --keyword gizmo --channel Widgets/General --profile alice
  proofkin inbox repo set https://dev.azure.com/fabrikam-dev/Gadgets/_git/app --boards fabrikam-dev/Gadgets --area-path \"Gadgets\\App\" --work --profile alice
  proofkin inbox repo set github.com/contoso-labs/widgets --off --profile alice
Triage names only the repositories on for the Inbox. It knows each by its description, keywords,
work items and Teams channels. The Inbox reads a channel once the stand-in has looked it up
(proofkin standin channel add <team> <channel>).
--merge and --delegate hold for every plan that works in the repository, in a project or not,
and need no connected repository. `default` goes back to the boss's setting.")]
    Set {
        /// The connected repository: as `proofkin inbox repo list` shows it (host/slug), or
        /// its URL. With only --merge and --delegate, also a linked repository's folder or
        /// any host/owner/repo.
        repo: String,
        /// Turn it on for the Inbox.
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// Turn it off for the Inbox.
        #[arg(long)]
        off: bool,
        /// What it is, in one line, for triage.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// A word that names it (repeat for more); replaces its keywords.
        #[arg(long = "keyword", value_name = "WORD")]
        keywords: Vec<String>,
        /// Remove its keywords.
        #[arg(long, conflicts_with = "keywords")]
        no_keywords: bool,
        /// A Teams channel about it, as TEAM/CHANNEL, CHANNEL or the channel's ID (19:...);
        /// repeat for more; replaces its channels.
        #[arg(long = "channel", value_name = "TEAM/CHANNEL")]
        channels: Vec<String>,
        /// Remove its Teams channels.
        #[arg(long, conflicts_with = "channels")]
        no_channels: bool,
        /// Its work items are in this Azure Boards project.
        #[arg(long, value_name = "ORGANIZATION/PROJECT", conflicts_with_all = ["issues", "own_work_items"])]
        boards: Option<String>,
        /// An area path of the --boards project that is its (repeat for more).
        #[arg(long = "area-path", value_name = "PATH", requires = "boards")]
        area_paths: Vec<String>,
        /// Its work items are this GitHub repository's issues (owner/repo).
        #[arg(long, value_name = "OWNER/REPO", conflicts_with = "own_work_items")]
        issues: Option<String>,
        /// Its work items are its own again: its project's on Azure Repos, its issues on GitHub.
        #[arg(long)]
        own_work_items: bool,
        /// It is a work repository.
        #[arg(long, conflicts_with = "not_work")]
        work: bool,
        /// It isn't a work repository.
        #[arg(long)]
        not_work: bool,
        #[command(flatten)]
        keeps: KeepsChange,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// A request's state, as `--state` takes it.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum StateArg {
    Waiting,
    New,
    Triaged,
    Done,
    DoneElsewhere,
    Ignored,
    Archived,
}

impl StateArg {
    fn state(self) -> State {
        match self {
            Self::Waiting => State::Waiting,
            Self::New => State::New,
            Self::Triaged => State::Triaged,
            Self::Done => State::Done,
            Self::DoneElsewhere => State::DoneElsewhere,
            Self::Ignored => State::Ignored,
            Self::Archived => State::Archived,
        }
    }
}

/// Prints each of `each` done as `done` says it, and each refused, with why, on stderr; fails
/// when any was refused.
fn print_each(each: &inbox::Each, done: impl Fn(&str) -> String) -> Result<()> {
    let mut refused = 0;
    for (id, result) in each {
        match result {
            Ok(()) => println!("{}", done(id)),
            Err(e) => {
                refused += 1;
                eprintln!("{e:#}");
            }
        }
    }
    if refused > 0 {
        bail!("{refused} of {} requests refused", each.len());
    }
    Ok(())
}

/// `name`'s profile, refused if it is a digital worker's: the Inbox is its owner's alone.
fn owners_profile(name: &str) -> Result<Profile> {
    let profile = Profile::open(name)?;
    inbox::owners_only(&profile)?;
    Ok(profile)
}

/// Adds to each of `repos`, as [`view::repos_json`] gives them, what it keeps with its owner as
/// `keeps`: `{"merge", "delegate"}` with the options' values, or null when `kept` can't be read.
fn add_keeps(repos: &mut serde_json::Value, kept: Option<&RepoKeeps>) {
    for row in repos.as_array_mut().into_iter().flatten() {
        let repo = serde_json::from_value::<RepoRef>(row.clone()).ok();
        row["keeps"] = match kept.zip(repo) {
            Some((kept, repo)) => kept.get(&repo).shown(),
            None => serde_json::Value::Null,
        };
    }
}

/// The Teams channel `given` names: a channel's ID (`19:...`), `TEAM/CHANNEL`, or a channel's
/// name.
fn channel_of(given: &str) -> ChannelRef {
    let given = given.trim();
    if given.starts_with("19:") {
        return ChannelRef {
            channel_id: Some(given.to_owned()),
            ..ChannelRef::default()
        };
    }
    match given.split_once('/') {
        Some((team, channel)) => ChannelRef {
            team: team.to_owned(),
            channel: channel.to_owned(),
            ..ChannelRef::default()
        },
        None => ChannelRef {
            channel: given.to_owned(),
            ..ChannelRef::default()
        },
    }
}

pub(super) fn run_inbox(command: InboxCommand) -> Result<()> {
    match command {
        InboxCommand::List {
            state,
            all,
            json,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let requests = Requests::load(&profile)?;
            let listed: Vec<_> = view::sorted(&requests.requests)
                .into_iter()
                .filter(|r| match state {
                    Some(state) => r.state == state.state(),
                    None => all || !r.put_away(),
                })
                .collect();
            if json {
                let domain = proofkin::inbox::sources::mail::domain(&profile);
                let listed: Vec<_> = listed
                    .iter()
                    .map(|request| view::request_json(request, false, domain.as_deref()))
                    .collect();
                let tallies = proofkin::inbox::triage::tallies(&requests);
                let out = serde_json::json!({ "requests": listed, "tallies": tallies });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            if listed.is_empty() {
                let accounts = RepoAccounts::load(&profile.dir)?;
                if InboxRepos::load(&profile)?.on(&accounts).is_empty() {
                    println!(
                        "profile '{}': the Inbox is off: it looks only while a connected repository is on for it (proofkin inbox repo set <repo> --on --profile {})",
                        profile.name, profile.name
                    );
                } else {
                    println!("profile '{}': no requests to show", profile.name);
                }
                return Ok(());
            }
            for request in listed {
                println!("{}", view::line(request, &chrono::Local));
            }
        }
        InboxCommand::Show { id, json, profile } => {
            let profile = owners_profile(&profile.name)?;
            let requests = Requests::load(&profile)?;
            let Some(request) = requests.get(id.trim()) else {
                bail!("there is no request {:?} in the Inbox", id.trim());
            };
            if json {
                let domain = proofkin::inbox::sources::mail::domain(&profile);
                let out = view::request_json(request, true, domain.as_deref());
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print!("{}", view::describe(request, &chrono::Local));
            }
        }
        InboxCommand::Ignore { id, profile } => {
            let profile = owners_profile(&profile.name)?;
            Requests::update(&profile, |requests| requests.ignore(id.trim()))?;
            println!(
                "request {} is ignored until someone asks you directly again; stop ignoring it \
                 with: proofkin inbox unignore {} --profile {}",
                id.trim(),
                id.trim(),
                profile.name
            );
        }
        InboxCommand::Unignore { id, profile } => {
            let profile = owners_profile(&profile.name)?;
            let mut was = None;
            let requests = Requests::update(&profile, |requests| {
                was = requests.get(id.trim()).map(|request| request.state);
                requests.unignore(id.trim())?;
                Ok(requests.clone())
            })?;
            let state = requests
                .get(id.trim())
                .map_or("gone", |request| view::state_name(request.state));
            if was == Some(State::DoneElsewhere) {
                println!(
                    "request {} is back from done elsewhere: {state}; only a new change to what \
                     it is about moves it again",
                    id.trim()
                );
            } else {
                println!("request {} is no longer ignored: {state}", id.trim());
            }
        }
        InboxCommand::Retriage { id, profile } => {
            let profile = owners_profile(&profile.name)?;
            Requests::update(&profile, |requests| requests.retriage(id.trim()))?;
            println!(
                "request {} is triaged again at the agent's next look, within {} minutes",
                id.trim(),
                inbox::triage::EVERY.as_secs() / 60
            );
        }
        InboxCommand::Done { ids, profile } => {
            let profile = owners_profile(&profile.name)?;
            let each = inbox::requests::set_done(
                &profile,
                &ids,
                InboxDoneEvent::Done,
                InboxFrom::CommandLine,
            )?;
            print_each(&each, |id| {
                format!(
                    "request {id} is done; undo with: proofkin inbox undone {id} --profile {}",
                    profile.name
                )
            })?;
        }
        InboxCommand::Undone { ids, profile } => {
            let profile = owners_profile(&profile.name)?;
            let each = inbox::requests::set_done(
                &profile,
                &ids,
                InboxDoneEvent::Undone,
                InboxFrom::CommandLine,
            )?;
            print_each(&each, |id| format!("request {id} is no longer marked done"))?;
        }
        InboxCommand::Archive { ids, profile } => {
            let profile = owners_profile(&profile.name)?;
            let ids: Vec<String> = ids.iter().map(|id| id.trim().to_owned()).collect();
            let now = proofkin::runs::unix_now();
            let each = Requests::update(&profile, |requests| Ok(requests.archive(&ids, now)))?;
            print_each(&each, |id| {
                format!(
                    "request {id} is archived; unarchive it with: proofkin inbox unarchive {id} \
                     --profile {}",
                    profile.name
                )
            })?;
        }
        InboxCommand::Unarchive { ids, profile } => {
            let profile = owners_profile(&profile.name)?;
            let ids: Vec<String> = ids.iter().map(|id| id.trim().to_owned()).collect();
            let (each, requests) = Requests::update(&profile, |requests| {
                let each = requests.unarchive(&ids);
                Ok((each, requests.clone()))
            })?;
            print_each(&each, |id| {
                let state = requests
                    .get(id)
                    .map_or("gone", |request| view::state_name(request.state));
                format!("request {id} is no longer archived: {state}")
            })?;
        }
        InboxCommand::Delete {
            ids,
            state,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let now = proofkin::runs::unix_now();
            let state = state.map(StateArg::state);
            let each = match state {
                Some(state) => inbox::requests::delete_in(&profile, state, now)?,
                None => inbox::requests::delete(&profile, &ids, now)?,
            };
            let (deleted, from) = (InboxDeleteEvent::Deleted, InboxFrom::CommandLine);
            inbox::requests::audit_deletes(&profile, deleted, from, state, &each);
            if let Some(state) = state
                && each.is_empty()
            {
                println!("no {} requests to delete", view::state_name(state));
            }
            let done: Vec<&str> = (each.iter())
                .filter(|(_, result)| result.is_ok())
                .map(|(id, _)| id.as_str())
                .collect();
            let undo = (!done.is_empty()).then(|| {
                format!(
                    "undo within {} minutes with: proofkin inbox undelete {} --profile {}",
                    inbox::UNDO_MS / 60_000,
                    done.join(" "),
                    profile.name
                )
            });
            let printed = print_each(&each, |id| format!("request {id} is deleted"));
            if let Some(undo) = undo {
                println!("{undo}");
            }
            printed?;
        }
        InboxCommand::Undelete { ids, profile } => {
            let profile = owners_profile(&profile.name)?;
            let ids: Vec<String> = ids.iter().map(|id| id.trim().to_owned()).collect();
            let now = proofkin::runs::unix_now();
            let each = inbox::requests::undo_delete(&profile, &ids, now)?;
            let (undone, from) = (InboxDeleteEvent::Undone, InboxFrom::CommandLine);
            inbox::requests::audit_deletes(&profile, undone, from, None, &each);
            print_each(&each, |id| format!("request {id} is back"))?;
        }
        InboxCommand::Digest {
            daily,
            json,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            if let Some(daily) = daily {
                digest::set_daily(&profile, daily == Switch::On)?;
            }
            let (now, state) = digest::now(&profile)?;
            if json {
                let out = serde_json::json!({
                    "daily": state.daily,
                    "setting": digest::describe_setting(&profile, &state),
                    "last": state.last.as_ref().map(digest::Sent::to_json),
                    "digest": now.to_json(),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            println!(
                "profile '{}': {}",
                profile.name,
                digest::describe_setting(&profile, &state)
            );
            if daily.is_none() {
                println!();
                print!("{}", now.describe(&profile.name, &chrono::Local));
            }
        }
        InboxCommand::Repo(InboxRepoCommand::List { json, profile }) => {
            let profile = owners_profile(&profile.name)?;
            let settings = InboxRepos::load(&profile)?;
            let accounts = RepoAccounts::load(&profile.dir)?;
            let kept = RepoKeeps::load(&profile.dir);
            // Those that only keep their merges or sign-offs with the owner.
            let shown = |repo: &RepoRef| {
                let inbox = settings.repos.iter().map(|settings| &settings.repo);
                let connected = accounts.accounts.iter().map(|connected| &connected.repo);
                inbox.chain(connected).any(|other| same_repo(other, repo))
            };
            let only_kept: Vec<(&RepoRef, OwnerKeeps)> = kept
                .iter()
                .flat_map(RepoKeeps::all)
                .filter(|(repo, _)| !shown(repo))
                .collect();
            if json {
                let mut all = settings.clone();
                all.repos.extend(
                    only_kept
                        .iter()
                        .map(|(repo, _)| inbox::RepoSettings::new((*repo).clone())),
                );
                let mut out = view::repos_json(&all, &accounts);
                add_keeps(&mut out, kept.as_ref().ok());
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            if accounts.accounts.is_empty() && settings.repos.is_empty() {
                println!(
                    "profile '{}' has no connected repository; connect one with: proofkin repo connect <url> --profile {}",
                    profile.name, profile.name
                );
                if kept.is_err() {
                    println!("{UNREADABLE}");
                }
            }
            let keeps = |repo: &RepoRef| match &kept {
                Ok(kept) => kept.get(repo).describe(),
                Err(_) => UNREADABLE.to_owned(),
            };
            for connected in &accounts.accounts {
                let shown = settings
                    .get(&connected.repo)
                    .cloned()
                    .unwrap_or_else(|| inbox::RepoSettings::new(connected.repo.clone()));
                println!(
                    "{}; {}",
                    view::describe_repo(&shown, true),
                    keeps(&shown.repo)
                );
            }
            for left in &settings.repos {
                if accounts.get(&left.repo).is_none() {
                    println!(
                        "{}; {}",
                        view::describe_repo(left, false),
                        keeps(&left.repo)
                    );
                }
            }
            for (repo, keeps) in only_kept {
                println!("{repo}: not connected; {}", keeps.describe());
            }
        }
        InboxCommand::Repo(InboxRepoCommand::Set {
            repo,
            on,
            off,
            description,
            keywords,
            no_keywords,
            channels,
            no_channels,
            boards,
            area_paths,
            issues,
            own_work_items,
            work,
            not_work,
            keeps,
            profile,
        }) => {
            let profile = owners_profile(&profile.name)?;
            let name = repo;
            let work_items = match (boards, issues) {
                (Some(boards), _) => {
                    let Some((organization, project)) = boards.trim().split_once('/') else {
                        bail!("--boards takes ORGANIZATION/PROJECT, not {boards:?}");
                    };
                    Some(Some(WorkItems::AzureBoards {
                        organization: organization.to_owned(),
                        project: project.to_owned(),
                        area_paths,
                    }))
                }
                (None, Some(issues)) => Some(Some(WorkItems::Github { repo: issues })),
                (None, None) => own_work_items.then_some(None),
            };
            let change = RepoChange {
                on: (on || off).then_some(on),
                description,
                work_items,
                channels: if no_channels {
                    Some(Vec::new())
                } else {
                    (!channels.is_empty()).then(|| channels.iter().map(|c| channel_of(c)).collect())
                },
                keywords: if no_keywords {
                    Some(Vec::new())
                } else {
                    (!keywords.is_empty()).then_some(keywords)
                },
                work: (work || not_work).then_some(work),
            };
            if change == RepoChange::default() && !keeps.is_empty() {
                let changed = change_keeps(&profile, &name, keeps)?;
                println!(
                    "profile '{}': {}: {}",
                    profile.name,
                    changed.repo,
                    changed.keeps.describe()
                );
                if !changed.known {
                    println!(
                        "note: profile '{}' has no connected or linked repository {}: check its name",
                        profile.name, changed.repo
                    );
                }
                return Ok(());
            }
            let accounts = RepoAccounts::load(&profile.dir)?;
            let set = repos::set(&profile, &repos::named(&accounts, &name)?, change)?;
            if !keeps.is_empty() {
                change_keeps(&profile, &set.repo.to_string(), keeps)?;
            }
            println!(
                "profile '{}': {}; {}",
                profile.name,
                view::describe_repo(&set, true),
                describe_keeps(&profile, &set.repo)
            );
        }
        InboxCommand::Action(command) => run_inbox_action(command)?,
        InboxCommand::AssignedWork(command) => run_assigned_work(command)?,
        InboxCommand::Follow(command) => run_follow(command)?,
    }
    Ok(())
}

/// `secs`, seconds since the Unix epoch, in the machine's time zone, to the minute.
fn local(secs: u64) -> String {
    let at = i64::try_from(secs)
        .ok()
        .and_then(|secs| chrono::TimeZone::timestamp_opt(&chrono::Local, secs, 0).single());
    at.map_or_else(
        || secs.to_string(),
        |at| at.format("%Y-%m-%d %H:%M").to_string(),
    )
}

/// `follow` in a line, as `proofkin inbox follow list` prints it: its ID, its handler, what it
/// follows and until when, where it stands and its runs; then when it looks next and stops at
/// the latest, or when and why it ended.
fn follow_line(follow: &Followed) -> String {
    let mut line = format!("{} {}: {}", follow.id, follow.handler, follow.describe());
    if follow.following() {
        if let Some(next) = follow.next {
            line.push_str(&format!("; looks next {}", local(next)));
        }
        line.push_str(&format!("; stops by {}", local(follow.deadline)));
    } else if let Some(ended) = follow.ended {
        line.push_str(&format!("; ended {}", local(ended)));
        if !follow.why.is_empty() {
            line.push_str(&format!(": {}", follow.why));
        }
    }
    line
}

/// A key and its names, as `--me` (HOST=NAME,NAME) and `--members` (REPO=MEMBER,MEMBER) take
/// them.
fn keyed(option: &str, shape: &str, given: &str) -> Result<(String, Vec<String>)> {
    let Some((key, listed)) = given.split_once('=') else {
        bail!("{option} takes {shape}, not {given:?}");
    };
    let listed: Vec<String> = listed
        .split(',')
        .map(str::trim)
        .filter(|named| !named.is_empty())
        .map(str::to_owned)
        .collect();
    if key.trim().is_empty() || listed.is_empty() {
        bail!("{option} takes {shape}, not {given:?}");
    }
    Ok((key.trim().to_owned(), listed))
}

fn run_assigned_work(command: InboxAssignedWorkCommand) -> Result<()> {
    match command {
        InboxAssignedWorkCommand::Show { json, profile } => {
            let profile = owners_profile(&profile.name)?;
            if json {
                let out = assigned_work::to_json(&profile)?;
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            let settings = assigned_work::Settings::load(&profile)?;
            println!(
                "profile '{}': the assigned-work handler's settings",
                profile.name
            );
            print!("{}", settings.describe());
            let handlers = Handlers::load(&profile)?;
            if !handlers.handlers.iter().any(assigned_work::made_from) {
                println!(
                    "no handler is made from it yet: add one with: proofkin inbox action add {} --builtin {} --profile {}",
                    assigned_work::KIND,
                    assigned_work::NAME,
                    profile.name
                );
            }
            let follows = Follows::load(&profile)?;
            let through: Vec<&Followed> = follows
                .follows
                .iter()
                .rev()
                .filter(|follow| follow.through.is_some())
                .collect();
            let following = through.iter().filter(|follow| follow.following()).count();
            println!(
                "it follows {following} issue{} or work item{} through now",
                if following == 1 { "" } else { "s" },
                if following == 1 { "" } else { "s" },
            );
            for follow in through {
                println!("{}", follow_line(follow));
            }
        }
        InboxAssignedWorkCommand::Set {
            work_repositories_only,
            me,
            no_me,
            members,
            no_members,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let mut change = assigned_work::SettingsChange {
                work_repositories_only: work_repositories_only.map(|only| only == Switch::On),
                ..assigned_work::SettingsChange::default()
            };
            for given in &me {
                let (host, names) = keyed("--me", "HOST=NAME,NAME", given)?;
                change.me.insert(host, names);
            }
            for host in no_me {
                change.me.insert(host, Vec::new());
            }
            for given in &members {
                let (repo, listed) = keyed("--members", "REPO=MEMBER,MEMBER", given)?;
                change.members.insert(repo, listed);
            }
            for repo in no_members {
                change.members.insert(repo, Vec::new());
            }
            if change == assigned_work::SettingsChange::default() {
                bail!(
                    "give a setting to change (proofkin inbox assigned-work set --help lists them)"
                );
            }
            let set = assigned_work::set(&profile, change).map_err(|(field, e)| {
                let option = match field {
                    "work_repositories_only" => "--work-repositories-only",
                    "me" => "--me",
                    "members" => "--members",
                    _ => return e,
                };
                anyhow!("{option}: {e:#}")
            })?;
            println!(
                "profile '{}': changed the assigned-work handler's settings",
                profile.name
            );
            print!("{}", set.describe());
        }
    }
    Ok(())
}

fn run_follow(command: InboxFollowCommand) -> Result<()> {
    match command {
        InboxFollowCommand::List { json, profile } => {
            let profile = owners_profile(&profile.name)?;
            let follows = Follows::load(&profile)?;
            if json {
                let listed: Vec<_> = follows
                    .follows
                    .iter()
                    .rev()
                    .map(Followed::to_json)
                    .collect();
                let out = serde_json::json!({ "follows": listed });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            let following = follows.following().count();
            match follows.follows.len() {
                0 => println!(
                    "profile '{}': no follows: a handler with a follow follows what its requests name",
                    profile.name
                ),
                all => println!(
                    "profile '{}': {all} follow{}, {following} following",
                    profile.name,
                    if all == 1 { "" } else { "s" }
                ),
            }
            for follow in follows.follows.iter().rev() {
                println!("{}", follow_line(follow));
            }
        }
        InboxFollowCommand::Stop { id, profile } => {
            let profile = owners_profile(&profile.name)?;
            let stopped = follows::stop(&profile, &id, proofkin::runs::unix_now())?;
            println!(
                "profile '{}': stopped the follow {}",
                profile.name, stopped.id
            );
            println!("{}", follow_line(&stopped));
        }
        InboxFollowCommand::Extend {
            id,
            hours,
            runs,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let extended =
                follows::extend(&profile, &id, hours, runs).map_err(|e| match e
                    .downcast_ref::<actions::Refusal>()
                {
                    Some(actions::Refusal::Bad(field, why)) => anyhow!("--{field}: {why}"),
                    _ => e,
                })?;
            println!(
                "profile '{}': extended the follow {}",
                profile.name, extended.id
            );
            println!("{}", follow_line(&extended));
        }
    }
    Ok(())
}

/// What `proofkin inbox action set` takes away with its `--no-*` options.
#[derive(Default)]
struct Cleared {
    skills: bool,
    mcp: bool,
    actions: Vec<Dropped>,
    follow: bool,
}

/// The change `settings` and `cleared` make to `handler`, whose repositories `accounts`
/// connected: each setting given is set, the others stay. `--action` and `--no-action` change
/// only the actions they name (see [`actions_changed`]), a follow's bounds left out stay as
/// they were (see [`follow_changed`]), and so do a budget's numbers and the built-in's own
/// settings `--setting` doesn't name.
fn handler_change(
    settings: HandlerArgs,
    cleared: Cleared,
    handler: &Handler,
    accounts: &RepoAccounts,
) -> Result<HandlerChange> {
    let mcp = if cleared.mcp {
        Some(BTreeMap::new())
    } else if settings.mcp.is_empty() {
        None
    } else {
        Some(proofkin::standin::parse_mcp(&settings.mcp)?)
    };
    let taken = if settings.actions.is_empty() && cleared.actions.is_empty() {
        None
    } else {
        let (given, dropped) = (&settings.actions, &cleared.actions);
        Some(actions_changed(handler, given, dropped, accounts)?)
    };
    let follow = follow_changed(&settings, handler.follow.as_ref(), cleared.follow)?;
    let budgets = [
        settings.model_calls_per_day,
        settings.workiq_calls_per_day,
        settings.looks_per_day,
    ];
    let budget = budgets.iter().any(Option::is_some).then(|| Budget {
        model_calls_per_day: settings
            .model_calls_per_day
            .unwrap_or(handler.budget.model_calls_per_day),
        workiq_calls_per_day: settings
            .workiq_calls_per_day
            .unwrap_or(handler.budget.workiq_calls_per_day),
        looks_per_day: settings
            .looks_per_day
            .unwrap_or(handler.budget.looks_per_day),
    });
    let own = (!settings.setting.is_empty()).then(|| {
        let mut kept = handler.settings.clone();
        for SettingArg { name, value } in settings.setting {
            if value.is_null() {
                kept.remove(&name);
            } else {
                kept.insert(name, value);
            }
        }
        kept
    });
    Ok(HandlerChange {
        about: settings.about,
        on: None,
        mode: settings.mode.map(ModeArg::mode),
        places: settings.places.map(|Places(places)| places),
        instructions: settings.instructions,
        skills: if cleared.skills {
            Some(Vec::new())
        } else {
            settings.skills
        },
        mcp,
        actions: taken,
        auto: settings.auto.map(AutoArg::when),
        follow,
        budget,
        settings: own,
    })
}

/// `handler`'s actions with the policies `given` set, after those `dropped` are taken away:
/// `ACTION=POLICY` sets the action's policy where no repository has its own, and
/// `ACTION@REPO=POLICY` the repository's own, named as `accounts` connected it; an action the
/// handler didn't take starts at its default policy (see [`ActionKind::default_policy`]).
/// Taking away an action it doesn't take, or a repository's own policy it doesn't have, is
/// refused.
fn actions_changed(
    handler: &Handler,
    given: &[ActionArg],
    dropped: &[Dropped],
    accounts: &RepoAccounts,
) -> Result<BTreeMap<ActionKind, ActionPolicy>> {
    let mut taken = handler.actions.clone();
    for drop in dropped {
        let missing = || {
            anyhow!(
                "the handler '{}' doesn't take the action {}",
                handler.kind,
                drop.action
            )
        };
        let Some(repo) = &drop.repo else {
            taken.remove(&drop.action).ok_or_else(missing)?;
            continue;
        };
        let policy = taken.get_mut(&drop.action).ok_or_else(missing)?;
        let name = repo_named(accounts, repo);
        let Some(known) = policy
            .repos
            .keys()
            .find(|known| known.eq_ignore_ascii_case(&name))
            .cloned()
        else {
            bail!(
                "the handler '{}' has no policy of its own for {} in {name}",
                handler.kind,
                drop.action
            );
        };
        policy.repos.remove(&known);
    }
    for arg in given {
        let default = ActionPolicy::of(arg.action.default_policy());
        let policy = taken.entry(arg.action).or_insert(default);
        match (&arg.repo, arg.policy) {
            (None, Some(set)) => policy.policy = set,
            (Some(repo), Some(set)) => {
                let name = repo_named(accounts, repo);
                policy
                    .repos
                    .retain(|known, _| !known.eq_ignore_ascii_case(&name));
                policy.repos.insert(name, set);
            }
            _ => {}
        }
    }
    Ok(taken)
}

/// `repo` as `accounts` connected it (`host/slug`), or as its URL names it; else as given, which
/// the handler's checks then refuse, saying it isn't connected.
fn repo_named(accounts: &RepoAccounts, repo: &str) -> String {
    repos::named(accounts, repo)
        .or_else(|_| proofkin::repo_connect::recognize(repo.trim()))
        .map_or_else(|_| repo.trim().to_owned(), |named| named.to_string())
}

/// The follow `settings` give a handler that has the follow `current`: `Some(None)` to stop
/// following (`stop`), None when they don't change it. A new condition keeps the follow's
/// bounds, a follow new to the handler starts at the default ones (see [`Follow::new`]), and a
/// bound given replaces its own. Bounds given for a handler that follows nothing, without a
/// condition, are refused.
fn follow_changed(
    settings: &HandlerArgs,
    current: Option<&Follow>,
    stop: bool,
) -> Result<Option<Option<Follow>>> {
    if stop {
        return Ok(Some(None));
    }
    let until = match (settings.until, &settings.until_condition) {
        (Some(until), _) => Some(until.until()),
        (None, Some(condition)) => Some(Until::Custom(condition.trim().to_owned())),
        (None, None) => None,
    };
    let bounds = [settings.every_mins, settings.for_hours, settings.max_runs];
    if until.is_none() && bounds.iter().all(Option::is_none) {
        return Ok(None);
    }
    let follow = match (until, current) {
        (Some(until), Some(current)) => Follow {
            until,
            ..current.clone()
        },
        (Some(until), None) => Follow::new(until),
        (None, Some(current)) => current.clone(),
        (None, None) => bail!(
            "--every-mins, --for-hours and --max-runs bound a follow: say until when it follows \
             with --until or --until-condition"
        ),
    };
    Ok(Some(Some(Follow {
        every_mins: settings.every_mins.unwrap_or(follow.every_mins),
        for_hours: settings.for_hours.unwrap_or(follow.for_hours),
        max_runs: settings.max_runs.unwrap_or(follow.max_runs),
        ..follow
    })))
}

/// A refusal of a handler or its change, naming the option it is about.
fn refused((field, e): actions::Refused) -> anyhow::Error {
    let option = match field.split('.').next().unwrap_or(field) {
        "about" => "--about",
        "builtin" => "--builtin",
        "instructions" => "--instructions",
        "skills" => "--skills",
        "mcp" => "--mcp",
        "actions" => "--action",
        "settings" => "--setting",
        _ => return e,
    };
    anyhow!("{option}: {e:#}")
}

/// That `profile` has no handler of the kind `kind`.
fn no_handler(profile: &Profile, kind: &str) -> anyhow::Error {
    anyhow!(
        "there is no handler of the kind {:?} (proofkin inbox action list --profile {} lists them)",
        kind.trim(),
        profile.name
    )
}

/// Prints what `profile`'s handler is now, after `done` ("added", "changed"), and the notice
/// of approving on its own the change came with, if it did.
fn print_saved(profile: &Profile, done: &str, saved: &actions::Saved) {
    println!(
        "profile '{}': {done} the handler '{}'",
        profile.name, saved.handler.kind
    );
    print!("{}", saved.handler.describe(&builtin::all()));
    if let Some(notice) = &saved.notice {
        println!("{notice}");
    }
}

fn run_inbox_action(command: InboxActionCommand) -> Result<()> {
    let builtins = builtin::all();
    match command {
        InboxActionCommand::List { json, profile } => {
            let profile = owners_profile(&profile.name)?;
            let handlers = Handlers::load(&profile)?;
            if json {
                let out = handlers.to_json(&profile, &builtins);
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            let name = &profile.name;
            match handlers.handlers.len() {
                0 => {
                    println!(
                        "profile '{name}' has no Inbox handlers: each request that needs action waits for you; add one with: proofkin inbox action add <kind> --about \"<what it covers>\" --action <action> --profile {name}"
                    );
                    return Ok(());
                }
                1 => println!("profile '{name}': 1 Inbox handler"),
                count => println!("profile '{name}': {count} Inbox handlers"),
            }
            for handler in &handlers.handlers {
                print!("{}", handler.describe(&builtins));
            }
            let approving = handlers
                .handlers
                .iter()
                .any(|h| !h.auto_approving().is_empty());
            if approving && let Some(by) = profile.auto_approvals().forbidden_by {
                println!(
                    "automatic approvals are forbidden by {by}: where a handler approves pull requests on its own, it asks you instead"
                );
            }
        }
        InboxActionCommand::Add {
            kind,
            builtin: from,
            off,
            settings,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let accounts = RepoAccounts::load(&profile.dir)?;
            let made = match &from {
                None => Handler::new(&kind, ""),
                Some(name) => match builtin::named(&builtins, name) {
                    Some(builtin) => Handler {
                        kind: kind.clone(),
                        ..Handler::of_builtin(builtin)
                    },
                    None => Handler {
                        builtin: Some(name.clone()),
                        ..Handler::new(&kind, "")
                    },
                },
            };
            let change = HandlerChange {
                on: off.then_some(false),
                ..handler_change(settings, Cleared::default(), &made, &accounts)?
            };
            let handler = change.applied(made);
            let added = actions::handlers::add_by(&profile, handler, &builtins, &Origin::cli())
                .map_err(refused)?;
            print_saved(&profile, "added", &added);
        }
        InboxActionCommand::Set {
            kind,
            on,
            off,
            settings,
            no_skills,
            no_mcp,
            no_actions,
            no_follow,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let handlers = Handlers::load(&profile)?;
            let Some(current) = handlers.get(&kind) else {
                return Err(no_handler(&profile, &kind));
            };
            let accounts = RepoAccounts::load(&profile.dir)?;
            let cleared = Cleared {
                skills: no_skills,
                mcp: no_mcp,
                actions: no_actions,
                follow: no_follow,
            };
            let change = HandlerChange {
                on: (on || off).then_some(on),
                ..handler_change(settings, cleared, current, &accounts)?
            };
            if change == HandlerChange::default() {
                bail!("give a setting to change (proofkin inbox action set --help lists them)");
            }
            let set = actions::handlers::set_by(&profile, &kind, change, &builtins, &Origin::cli())
                .map_err(refused)?;
            print_saved(&profile, "changed", &set);
        }
        InboxActionCommand::Remove { kind, profile } => {
            let profile = owners_profile(&profile.name)?;
            if Handlers::load(&profile)?.get(&kind).is_none() {
                return Err(no_handler(&profile, &kind));
            }
            let origin = Origin::cli();
            let removed =
                actions::handlers::remove_by(&profile, &kind, &origin).map_err(refused)?;
            println!(
                "profile '{}': removed the handler '{}': its follows stop, and its runs stay in the Inbox until they expire",
                profile.name, removed.kind
            );
        }
        InboxActionCommand::Follows(command) => run_inbox_follows(command)?,
    }
    Ok(())
}

/// A refusal of a follow's stop or extension, naming the option it is about.
fn follow_refused(e: anyhow::Error) -> anyhow::Error {
    match e.downcast_ref::<actions::Refusal>() {
        Some(actions::Refusal::Bad(field, why)) => anyhow!("--{field}: {why}"),
        Some(
            actions::Refusal::Unknown(why)
            | actions::Refusal::Conflict(why)
            | actions::Refusal::Changed(why),
        ) => {
            anyhow!("{why} (proofkin inbox action follows list lists them)")
        }
        None => e,
    }
}

/// Lists the handlers' follows, stops one or extends it.
fn run_inbox_follows(command: InboxFollowsCommand) -> Result<()> {
    let now = proofkin::runs::unix_now();
    match command {
        InboxFollowsCommand::List { json, profile } => {
            let profile = owners_profile(&profile.name)?;
            let follows = Follows::load(&profile)?;
            let listed: Vec<&Followed> = follows.follows.iter().rev().collect();
            if json {
                let listed: Vec<serde_json::Value> =
                    listed.into_iter().map(view::follow_json).collect();
                let out = serde_json::json!({ "follows": listed });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            let name = &profile.name;
            match listed.len() {
                0 => {
                    println!(
                        "profile '{name}' has no follows: a handler with a follow starts one on what a request names when it runs on it (proofkin inbox action list shows each handler's follow)"
                    );
                    return Ok(());
                }
                1 => println!("profile '{name}': 1 follow"),
                count => println!("profile '{name}': {count} follows"),
            }
            for follow in listed {
                print!("{}", view::describe_follow(follow, now, &chrono::Local));
            }
        }
        InboxFollowsCommand::Stop { id, profile } => {
            let profile = owners_profile(&profile.name)?;
            let stopped = actions::follows::stop(&profile, &id, now).map_err(follow_refused)?;
            println!(
                "profile '{}': stopped the follow {}: it looks no more, and its handler goes on running on its request's triages",
                profile.name, stopped.id
            );
            print!("{}", view::describe_follow(&stopped, now, &chrono::Local));
        }
        InboxFollowsCommand::Extend {
            id,
            hours,
            runs,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let (hours, runs) = (hours.unwrap_or(0), runs.unwrap_or(0));
            let extended =
                actions::follows::extend(&profile, &id, hours, runs).map_err(follow_refused)?;
            println!(
                "profile '{}': extended the follow {}",
                profile.name, extended.id
            );
            print!("{}", view::describe_follow(&extended, now, &chrono::Local));
        }
    }
    Ok(())
}
