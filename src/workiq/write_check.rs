//! The opt-in live check of what Proofkin writes through Work IQ (issue #1058; docs/work-iq.md,
//! Testing): `proofkin workiq check-writes`, which `scripts/live_workiq.py` runs only with
//! `PROOFKIN_LIVE_WORKIQ_WRITES=1`. It writes only to the owner's own surfaces, the way
//! Proofkin's own writers do:
//!
//! - a mail to the account's own address, as a sign-off notice by mail goes;
//! - a message in a Teams chat the owner names, as a notice in Teams goes, once Microsoft
//!   Graph says the account is a member of it;
//! - the Teams status message, set and then cleared, as the stand-in sets and clears its own,
//!   and only while the owner has none of their own.
//!
//! Each write is read back, then cleaned up where Work IQ can: the mail is deleted, the Teams
//! message soft-deleted and the status message cleared (it also expires by itself after
//! [`STATUS_EXPIRY_SECS`]). The report says what it couldn't clean up.
//!
//! Every call goes through the profile's audited client, so it is in the audit file and
//! counts toward a budget as in production: the mail and the Teams message with purpose
//! `notice` (the profile's budget), the status message's calls with purpose `stand-in` (the
//! stand-in's own budget), and the other read-backs and clean-ups as the owner's command.
//!
//! [`ChannelCheck`] is the owner's own check of a Teams channel they choose (#4783): one
//! message, posted once and only after the owner saw exactly what it is and said yes, then
//! what Work IQ answered. Work IQ lists creating a message in a channel, but whether a
//! tenant's policy lets it through shows only in a real post. Its calls are the owner's
//! command, and count toward the profile's budget.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Value, json};

use super::audit::{CallContext, Purpose};
use super::changes::{self, Change};
use super::client::{Class, Client, ToolResult, WorkIqError, WorkIqErrorKind};
use super::document::number;
use super::notice::{self, Notifier};
use crate::profile::WorkIqNotices;
use crate::standin::channels;
use crate::standin::status::{self, PRESENCE, Wanted};

/// What each write starts with; the run's marker follows it.
pub const TITLE: &str = "Proofkin live write check";
/// How long the status message it sets lasts if it can't clear it: 15 minutes.
pub const STATUS_EXPIRY_SECS: i64 = 15 * 60;
/// The newest mails of the account, where the check looks for its own.
pub const MAIL_LIST: &str =
    "/me/messages?$select=id,subject&$top=25&$orderby=receivedDateTime%20desc";
const MAIL_TEXT: &str = "Proofkin's live check of Work IQ writes sent this mail to your own \
                         address. It deletes it once it has read it back; if it is still here, \
                         it couldn't, and you may delete it.";
const TEAMS_TEXT: &str = "Proofkin's live check of Work IQ writes posted this message in the \
                          Teams chat you named for it, and deletes it once it has read it back.";
/// The most characters of an error a report keeps.
const ERROR_CHARS: usize = 300;

/// Which writes to check, as the owner chose them.
#[derive(Debug, Clone)]
pub struct WriteCheck {
    /// A mail to the account's own address.
    pub mail: bool,
    /// A message in this Teams chat, which the owner named.
    pub chat: Option<String>,
    /// Setting and then clearing the Teams status message.
    pub status: bool,
    /// How many times a write is read back before the check gives up (a mail takes a moment
    /// to arrive), and how long it waits between tries.
    pub tries: u32,
    pub wait: Duration,
}

impl Default for WriteCheck {
    fn default() -> Self {
        WriteCheck {
            mail: false,
            chat: None,
            status: false,
            tries: 6,
            wait: Duration::from_secs(10),
        }
    }
}

/// How one write went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Written {
    /// `mail`, `teams` or `status`.
    pub surface: String,
    pub written: bool,
    pub read_back: bool,
    pub cleaned_up: bool,
    /// What went wrong, if something did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// What the check left in Microsoft 365, when it couldn't clean it up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
}

impl Written {
    fn new(surface: &str) -> Self {
        Written {
            surface: surface.to_owned(),
            ..Written::default()
        }
    }

    fn problem(&mut self, text: String) {
        self.problem = Some(match self.problem.take() {
            Some(before) => format!("{before}; {text}"),
            None => text,
        });
    }

    fn failed(mut self, text: String) -> Self {
        self.problem(text);
        self
    }

    /// Whether it was written, read back and cleaned up.
    pub fn passed(&self) -> bool {
        self.written && self.read_back && self.cleaned_up
    }

    fn describe(&self) -> String {
        let mut done = Vec::new();
        if self.written {
            done.push("written");
        }
        if self.read_back {
            done.push("read back");
        }
        if self.cleaned_up {
            done.push("cleaned up");
        }
        let mut line = format!("  {}: ", self.surface);
        line += &if done.is_empty() {
            "nothing written".to_owned()
        } else {
            done.join(", ")
        };
        if let Some(problem) = &self.problem {
            line += &format!(" ({problem})");
        }
        line
    }
}

/// A change call the check made: its tool, and its purpose, which the audit records and whose
/// budget counts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    pub tool: String,
    pub purpose: String,
}

/// What the check wrote, read back and cleaned up.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    /// What every write of this run holds, so it is found again.
    pub marker: String,
    pub surfaces: Vec<Written>,
    /// Every change call it made, in order.
    pub writes: Vec<Call>,
}

impl Report {
    /// Whether every write was written, read back and cleaned up.
    pub fn passed(&self) -> bool {
        !self.surfaces.is_empty() && self.surfaces.iter().all(Written::passed)
    }

    /// What it couldn't clean up.
    pub fn left(&self) -> Vec<&str> {
        self.surfaces
            .iter()
            .filter_map(|surface| surface.left.as_deref())
            .collect()
    }

    /// The report in words, a line for each write, then what it left.
    pub fn describe(&self) -> String {
        let mut text = format!("Work IQ write check {}:\n", self.marker);
        for surface in &self.surfaces {
            text += &surface.describe();
            text.push('\n');
        }
        let left = self.left();
        if left.is_empty() {
            text += "It left nothing behind.\n";
        } else {
            text += "It couldn't clean up:\n";
            for item in left {
                text += &format!("  {item}\n");
            }
        }
        text
    }
}

impl WriteCheck {
    /// Makes the writes chosen with `client`, the audited client of the account whose own
    /// address is `address`, reads each back and cleans it up.
    pub async fn run(&self, client: Arc<Client>, address: &str) -> Result<Report> {
        if !self.mail && self.chat.is_none() && !self.status {
            bail!("choose what to write: --mail, --chat <id>, --status (any of them)");
        }
        if self.mail && !address.contains('@') {
            bail!("the mail goes to the Work IQ account's own address, and {address:?} isn't one");
        }
        if let Some(chat) = &self.chat {
            notice::check_chat_id(chat).map_err(|e| anyhow!(e))?;
        }
        let simple = uuid::Uuid::new_v4().simple().to_string();
        let mut run = Run {
            client,
            tries: self.tries.max(1),
            wait: self.wait,
            report: Report {
                marker: format!("p2p-{}", &simple[..12]),
                ..Report::default()
            },
        };
        if self.mail {
            let written = run.mail(address).await;
            run.report.surfaces.push(written);
        }
        if let Some(chat) = &self.chat {
            let written = run.teams(chat).await;
            run.report.surfaces.push(written);
        }
        if self.status {
            let written = run.status().await;
            run.report.surfaces.push(written);
        }
        Ok(run.report)
    }
}

/// What the check's message in a channel says, after [`TITLE`] and its marker. It has no
/// character HTML gives a meaning.
const CHANNEL_TEXT: &str = "this is only a check, which the person it is from runs by hand, that \
                            Proofkin can post in this channel through Work IQ. There is nothing \
                            to do, and it can be deleted.";
/// What isn't known before the message is posted.
const UNKNOWN_BEFORE: &str = "Whether your tenant's Work IQ policy lets it through. Work IQ lists \
                              creating a message in a channel among what it can do, but by \
                              default the policy allows no changes, and only a real post shows it.";
const CREATE_TOOL: &str = "create_entity";
/// What else than the tenant's policy can refuse a post in a channel.
const CHANNELS_OWN: &str = "the channel's own settings";

/// The message the owner's check posts in the channel they chose, exactly as it is posted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelPreview {
    /// What the message holds, so the owner finds it.
    pub marker: String,
    /// The Work IQ account it is posted as.
    pub account: String,
    pub team: String,
    pub team_id: String,
    pub channel: String,
    pub channel_id: String,
    /// The message's words, and the Microsoft Graph body that holds them.
    pub text: String,
    pub body: Value,
    /// What stays unknown until it is posted.
    pub unknown: String,
}

impl ChannelPreview {
    /// What will be posted, where and as whom, in words.
    pub fn describe(&self) -> String {
        format!(
            "This posts one message in Microsoft Teams, once:\n\
             \x20 where: {} / {} (team {}, channel {})\n\
             \x20 as:    {}\n\
             \x20 text:  {}\n\
             Everyone who can read the channel sees it. It mentions nobody. The check leaves it \
             there; delete it in Teams when you like.\n\
             Not known yet: {}\n",
            self.team,
            self.channel,
            self.team_id,
            self.channel_id,
            self.account,
            self.text,
            self.unknown
        )
    }
}

/// The owner's check of one Teams channel, looked up and ready to post. Posting uses it up, so
/// what the owner said yes to is posted at most once.
#[derive(Debug)]
pub struct ChannelCheck {
    preview: ChannelPreview,
    change: Change,
}

impl ChannelCheck {
    /// Looks up `channel` (`<team>/<channel>`, or a channel's ID) with `client`, the audited
    /// client of `account`, among the teams the account is a member of. It posts nothing.
    pub async fn prepare(client: &Client, channel: &str, account: &str) -> Result<Self> {
        let found = channels::find(client, channel).await?;
        let (Some(team_id), Some(channel_id)) = (found.team_id, found.channel_id) else {
            bail!("Work IQ gave no ID for the channel");
        };
        let simple = uuid::Uuid::new_v4().simple().to_string();
        let marker = format!("p2p-{}", &simple[..12]);
        let text = format!("{TITLE} {marker}: {CHANNEL_TEXT}");
        let body = json!({
            "body": { "contentType": "html", "content": format!("<p>{text}</p>") },
        });
        let change = channel_message(&team_id, &channel_id, body.clone())?;
        Ok(ChannelCheck {
            preview: ChannelPreview {
                marker,
                account: account.to_owned(),
                team: found.team,
                team_id,
                channel: found.channel,
                channel_id,
                text,
                body,
                unknown: UNKNOWN_BEFORE.to_owned(),
            },
            change,
        })
    }

    pub fn preview(&self) -> &ChannelPreview {
        &self.preview
    }

    /// Posts the message with `client`, once, whatever Work IQ answers. Only after the owner
    /// saw the [preview](Self::preview) and said yes.
    pub async fn post(self, client: &Client) -> ChannelReport {
        let (answer, _) = post_in_channel(client, &CallContext::command(), &self.change).await;
        ChannelReport {
            channel_id: self.preview.channel_id,
            marker: self.preview.marker,
            account: self.preview.account,
            team: self.preview.team,
            channel: self.preview.channel,
            unknown: answer.unknown().to_owned(),
            answer,
        }
    }
}

/// The change that posts `body`, a Microsoft Graph message, in channel `channel_id` of team
/// `team_id`.
pub(super) fn channel_message(team_id: &str, channel_id: &str, body: Value) -> Result<Change> {
    let change = Change {
        tool: CREATE_TOOL.to_owned(),
        path: format!("{}/{channel_id}/messages", channels::channels_of(team_id)),
        body: Some(body),
        if_match: None,
    };
    changes::check(&change).map_err(|rule| anyhow!("the change breaks a rule: {rule}"))?;
    Ok(change)
}

/// Posts `change`, a [`channel_message`], with `client` for `context`, once, whatever Work IQ
/// answers: that answer, and the failure it comes from when the call failed.
pub(super) async fn post_in_channel(
    client: &Client,
    context: &CallContext,
    change: &Change,
) -> (Answer, Option<WorkIqError>) {
    let arguments = change.arguments();
    match client.call_tool_in(context, CREATE_TOOL, arguments).await {
        Ok(result) => (Answer::of(&result), failure_in(CREATE_TOOL, &result)),
        Err(error) => (
            Answer::of_error(&error, CHANNELS_OWN),
            error.downcast::<WorkIqError>().ok(),
        ),
    }
}

/// Whether what Work IQ said no for isn't about the post and ends: an expired sign-in, a missing
/// consent, billing or EULA, and too many requests. The same post may go through later.
pub(super) fn passes(failure: &WorkIqError) -> bool {
    matches!(
        failure.class,
        Class::SignInAgain | Class::Consent | Class::Billing | Class::Throttled(_)
    ) || failure.eula_not_accepted()
}

/// Whether `result` of a `tool` call is such a failure (see [`passes`]).
pub(super) fn passing(tool: &str, result: &ToolResult) -> bool {
    failure_in(tool, result).is_some_and(|failure| passes(&failure))
}

/// What Work IQ answered to one post in a channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "kebab-case")]
pub enum Answer {
    /// Posted, with the message's ID and link when Work IQ gave them.
    Posted {
        message_id: Option<String>,
        link: Option<String>,
    },
    /// Work IQ said no: why, what changes that, and who can (`you`, `admin` or `support`).
    Refused {
        why: String,
        who: String,
        fix: String,
        /// Whether the tenant's policy, or what else answers as it does, refused it.
        #[serde(skip)]
        policy: bool,
    },
    /// No answer that says whether the message was posted.
    NoAnswer { why: String },
    /// Proofkin didn't send it, as the profile's budget is used up, or Work IQ stopped it for
    /// something that passes (see [`super::notice::send_approval`]).
    NotSent { why: String, fix: String },
}

impl Answer {
    /// The answer in `result`, whose status is its own or, as Work IQ wraps Microsoft Graph's,
    /// its first result's. Only a status of success, or a message ID when there is no status,
    /// says that it was posted.
    fn of(result: &ToolResult) -> Self {
        if let Some(failed) = Self::failed(CREATE_TOOL, result, CHANNELS_OWN) {
            return failed;
        }
        let (answer, _) = result.answer_with_status();
        let entity = answer.pointer("/results/0").unwrap_or(&answer);
        let message_id = posted_id(result);
        match status_of(result) {
            Some(202) => Self::NoAnswer {
                why: "Work IQ took it (202) without saying that it was posted".to_owned(),
            },
            Some(status) if !succeeded(status) => Self::NoAnswer {
                why: format!("Work IQ answered {status}, which doesn't say that it was posted"),
            },
            None if message_id.is_none() => Self::NoAnswer {
                why: "Work IQ's answer has neither a status nor the message's ID".to_owned(),
            },
            _ => Self::Posted {
                message_id,
                link: ["/data/webUrl", "/webUrl"]
                    .iter()
                    .find_map(|at| entity.pointer(at).and_then(Value::as_str))
                    .and_then(teams_link),
            },
        }
    }

    /// The answer in `tool`'s `result` when its status says that it failed (see
    /// [`Answer::of_error`]).
    pub(super) fn failed(tool: &str, result: &ToolResult, own: &str) -> Option<Self> {
        let error = failure_in(tool, result)?;
        Some(Self::of_error(&error.into(), own))
    }

    /// Whether `result` says that `tool` sent a mail: only a status of success does, such as the
    /// 202 Microsoft Graph gives one. An error is the answer it is instead.
    pub(super) fn mailed(tool: &str, result: &ToolResult, own: &str) -> Result<(), Self> {
        if let Some(failed) = Self::failed(tool, result, own) {
            return Err(failed);
        }
        let why = match status_of(result) {
            Some(status) if succeeded(status) => return Ok(()),
            Some(status) => {
                format!("Work IQ answered {status}, which doesn't say that it was sent")
            }
            None => "Work IQ's answer has no status that says that it was sent".to_owned(),
        };
        Err(Self::NoAnswer { why })
    }

    /// The answer a failed call gave. Unless Work IQ clearly said no, the message may have been
    /// posted. `own` names what else than the tenant's policy can refuse it.
    pub(super) fn of_error(error: &anyhow::Error, own: &str) -> Self {
        let Some(failure) = error.downcast_ref::<WorkIqError>() else {
            return Self::NoAnswer { why: words(error) };
        };
        let why = notice::clean_to(&failure.message, ERROR_CHARS);
        let mut fix = failure.fix.action.clone();
        // A 403 is most often the policy's, but the place's own settings can refuse too.
        if failure.class == Class::DeniedByPolicy && fix.contains("Work IQ MCP policy") {
            fix = format!(
                "your tenant's Work IQ policy doesn't allow this change, unless the reason names \
                 something else, such as {own}; an admin can {fix}"
            );
        }
        let unclear = match failure.kind {
            WorkIqErrorKind::Http(status) | WorkIqErrorKind::ToolStatus(status) => {
                status == 408 || status >= 500
            }
            WorkIqErrorKind::Transport | WorkIqErrorKind::Protocol => true,
            // No such method, or not with these arguments: nothing ran.
            WorkIqErrorKind::Rpc(-32601 | -32602) => false,
            _ => match failure.class {
                Class::Transient | Class::UncertainChange => true,
                // Only words, such as "Internal error" or "Request timed out".
                Class::Tool => !failure.eula_not_accepted(),
                _ => false,
            },
        };
        if failure.class == Class::OverBudget {
            Self::NotSent { why, fix }
        } else if unclear {
            Self::NoAnswer { why }
        } else {
            Self::Refused {
                why,
                who: failure.fix.who.to_string(),
                fix,
                policy: failure.class == Class::DeniedByPolicy,
            }
        }
    }

    /// Whether the tenant's policy refused it.
    pub(super) fn denied(&self) -> bool {
        matches!(self, Self::Refused { policy: true, .. })
    }

    /// What this answer leaves unknown.
    fn unknown(&self) -> &'static str {
        match self {
            Self::Posted { .. } => {
                "Whether replies in a thread, or posts in another channel, go through, and \
                 whether these still do once the policy or the channel changes: this shows one \
                 message in this channel, now."
            }
            Self::Refused { .. } => {
                "Whether it goes through once that is changed: only another check shows it."
            }
            Self::NoAnswer { .. } => {
                "Whether it was posted, and so whether your tenant's Work IQ policy lets it \
                 through."
            }
            Self::NotSent { .. } => UNKNOWN_BEFORE,
        }
    }
}

/// `link` as Work IQ gave it, if it leads to Teams.
fn teams_link(link: &str) -> Option<String> {
    let teams = [
        "https://teams.microsoft.com/",
        "https://teams.cloud.microsoft/",
    ];
    (teams.iter().any(|host| link.starts_with(host))
        && link.len() <= 2048
        && link.chars().all(|c| c.is_ascii_graphic()))
    .then(|| link.to_owned())
}

/// How the owner's check of a channel ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelReport {
    pub marker: String,
    pub account: String,
    pub team: String,
    pub channel: String,
    #[serde(flatten)]
    pub answer: Answer,
    /// What stays unknown after it.
    pub unknown: String,
    #[serde(skip)]
    pub(super) channel_id: String,
}

impl ChannelReport {
    pub fn posted(&self) -> bool {
        matches!(self.answer, Answer::Posted { .. })
    }

    /// What Work IQ answered, and what stays unknown, in words.
    pub fn describe(&self) -> String {
        let place = format!("{} / {}", self.team, self.channel);
        let said = match &self.answer {
            Answer::Posted { message_id, link } => {
                let mut text = format!("Posted in {place} as {}", self.account);
                match message_id {
                    Some(id) => text += &format!("; message ID {id}"),
                    None => text += "; Work IQ gave no message ID",
                }
                if let Some(link) = link {
                    text += &format!("; {link}");
                }
                text + ". The message stays there; delete it in Teams when you like."
            }
            Answer::Refused { why, who, fix, .. } => format!(
                "Refused, so nothing was posted in {place}: {}. Proofkin doesn't try again. Who \
                 can change it ({who}): {fix}.",
                why.trim_end_matches('.')
            ),
            Answer::NoAnswer { why } => format!(
                "No clear answer, so the message may or may not be in {place}: {}. Look in the \
                 channel for {}. Proofkin doesn't try again.",
                why.trim_end_matches('.'),
                self.marker
            ),
            Answer::NotSent { why, fix } => format!(
                "Not sent, so nothing was posted in {place}: {}. To change that: {fix}.",
                why.trim_end_matches('.')
            ),
        };
        format!(
            "Work IQ channel check {}:\n{said}\nStill not known: {}\n",
            self.marker, self.unknown
        )
    }
}

struct Run {
    client: Arc<Client>,
    tries: u32,
    wait: Duration,
    report: Report,
}

fn notice_purpose() -> Purpose {
    Purpose::Notice {
        run: None,
        step: None,
    }
}

/// An error on one line, cleaned as a notice cleans text.
fn words(error: &anyhow::Error) -> String {
    notice::clean_to(&format!("{error:#}"), ERROR_CHARS)
}

/// The status Work IQ or Microsoft Graph behind it answered.
fn status_of(result: &ToolResult) -> Option<u16> {
    let (answer, status) = result.answer_with_status();
    status.or_else(|| {
        number(answer.pointer("/results/0/statusCode"))
            .map(|status| u16::try_from(status).unwrap_or(u16::MAX))
    })
}

/// The error in `tool`'s `result` when its status says that it failed.
fn failure_in(tool: &str, result: &ToolResult) -> Option<WorkIqError> {
    let status = status_of(result).filter(|status| *status >= 400)?;
    let (answer, _) = result.answer_with_status();
    let entity = answer.pointer("/results/0").unwrap_or(&answer);
    Some(WorkIqError::entity(
        tool,
        status,
        entity,
        result.ids.clone(),
    ))
}

/// Whether `status` says that the call did what it was for.
fn succeeded(status: u16) -> bool {
    (200..300).contains(&status)
}

fn checked(result: ToolResult) -> Result<ToolResult> {
    match status_of(&result) {
        Some(status @ 400..) => bail!("Microsoft Graph answered {status}"),
        _ => Ok(result),
    }
}

/// The id of the message Work IQ says it posted.
fn posted_id(result: &ToolResult) -> Option<String> {
    let (answer, _) = result.answer_with_status();
    ["/id", "/data/id", "/results/0/data/id", "/results/0/id"]
        .iter()
        .find_map(|pointer| answer.pointer(pointer).and_then(Value::as_str))
        .and_then(path_id)
}

/// `id` as one segment of a Microsoft Graph path, if it can be one.
fn path_id(id: &str) -> Option<String> {
    if id.len() > 512 || id.chars().all(|c| c == '.') {
        return None;
    }
    let mut segment = String::with_capacity(id.len());
    for c in id.chars() {
        match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '=' | '.' | ':' | '@' => {
                segment.push(c);
            }
            '/' => segment.push_str("%2F"),
            '+' => segment.push_str("%2B"),
            _ => return None,
        }
    }
    Some(segment)
}

fn utc(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|time| time.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default()
}

impl Run {
    fn marked(&self) -> String {
        format!("{TITLE} {}", self.report.marker)
    }

    fn record(&mut self, tool: &str, purpose: &Purpose) {
        self.report.writes.push(Call {
            tool: tool.to_owned(),
            purpose: purpose.name().to_owned(),
        });
    }

    /// Makes `change` once, for `purpose`.
    async fn change(&mut self, purpose: Purpose, change: &Change) -> Result<ToolResult> {
        changes::check(change).map_err(|rule| anyhow!("the change breaks a rule: {rule}"))?;
        self.record(&change.tool, &purpose);
        let context = CallContext::local(purpose);
        let result = self
            .client
            .call_tool_in(&context, &change.tool, change.arguments())
            .await?;
        checked(result)
    }

    /// The data Microsoft Graph gives for `path`, read for `purpose`.
    async fn read(&self, purpose: Purpose, path: &str) -> Result<Value> {
        let context = CallContext::local(purpose);
        let result = self.client.fetch_in(&context, &[path]).await?;
        let (answer, _) = result.answer_with_status();
        let entity = answer
            .pointer("/results/0")
            .ok_or_else(|| anyhow!("Work IQ's fetch tool gave no result"))?;
        match number(entity.get("statusCode")) {
            Some(200) => Ok(entity.get("data").cloned().unwrap_or(Value::Null)),
            Some(status) => bail!("Microsoft Graph answered {status}"),
            None => bail!("Work IQ's fetch tool gave no statusCode"),
        }
    }

    /// Sends a notice by mail to the account's own address, finds it in the mailbox and
    /// deletes it.
    async fn mail(&mut self, address: &str) -> Written {
        let written = Written::new("mail");
        let subject = self.marked();
        let notifier = Notifier::new(self.client.clone(), WorkIqNotices::Mail, address);
        self.record(changes::ACTION_TOOL, &notice_purpose());
        let sent = notifier.post(&subject, MAIL_TEXT, notice_purpose()).await;
        if let Err(e) = sent.and_then(checked) {
            return written.failed(format!("not sent: {}", words(&e)));
        }
        let mut written = Written {
            written: true,
            ..written
        };
        let mut found = Ok(None);
        for attempt in 0..self.tries {
            if attempt > 0 {
                tokio::time::sleep(self.wait).await;
            }
            found = self.find_mail().await;
            if !matches!(found, Ok(None)) {
                break;
            }
        }
        let what = format!("the mail \"{subject}\" to your own address");
        let id = match found {
            Ok(Some(id)) => id,
            Ok(None) => {
                written.left = Some(format!("perhaps {what}"));
                return written.failed("not found in your mailbox".to_owned());
            }
            Err(e) => {
                written.left = Some(what);
                return written.failed(format!("couldn't read it back: {}", words(&e)));
            }
        };
        written.read_back = true;
        let delete = Change {
            tool: "delete_entity".to_owned(),
            path: format!("/me/messages/{id}"),
            body: None,
            if_match: None,
        };
        match self.change(Purpose::Command, &delete).await {
            Ok(_) => written.cleaned_up = true,
            Err(e) => {
                written.problem(format!("not deleted: {}", words(&e)));
                written.left = Some(format!("the mail \"{subject}\" in your mailbox"));
            }
        }
        written
    }

    /// The id of the check's mail among the newest of the account's mails, once it arrived.
    async fn find_mail(&self) -> Result<Option<String>> {
        let data = self.read(Purpose::Command, MAIL_LIST).await?;
        let mails = data.get("value").and_then(Value::as_array);
        Ok(mails
            .into_iter()
            .flatten()
            .find(|mail| {
                mail.get("subject")
                    .and_then(Value::as_str)
                    .is_some_and(|subject| subject.contains(&self.report.marker))
            })
            .and_then(|mail| mail.get("id")?.as_str().and_then(path_id)))
    }

    /// Posts a notice in the Teams chat `chat`, reads it back and soft-deletes it.
    async fn teams(&mut self, chat: &str) -> Written {
        let written = Written::new("teams");
        if let Err(e) = notice::check_chat(&self.client, chat).await {
            return written.failed(format!("not posted: {}", words(&e)));
        }
        let text = format!("{}: {TEAMS_TEXT}", self.marked());
        let setting = WorkIqNotices::Teams {
            chat: chat.to_owned(),
        };
        let notifier = Notifier::new(self.client.clone(), setting, "");
        self.record("create_entity", &notice_purpose());
        let posted = notifier.post(TITLE, &text, notice_purpose()).await;
        let posted_id = match posted.and_then(checked) {
            Ok(result) => posted_id(&result),
            Err(e) => return written.failed(format!("not posted: {}", words(&e))),
        };
        let mut written = Written {
            written: true,
            ..written
        };
        let what = format!("your message \"{}\" in Teams chat {chat}", self.marked());
        let mut found = Ok(None);
        for attempt in 0..self.tries {
            if attempt > 0 {
                tokio::time::sleep(self.wait).await;
            }
            found = self.find_message(chat, posted_id.as_deref()).await;
            if !matches!(found, Ok(None)) {
                break;
            }
        }
        let id = match found {
            Ok(Some(id)) => id,
            Ok(None) => {
                written.left = Some(what);
                return written.failed("not found in the chat".to_owned());
            }
            Err(e) => {
                written.left = Some(what);
                return written.failed(format!("couldn't read it back: {}", words(&e)));
            }
        };
        written.read_back = true;
        let delete = Change {
            tool: changes::ACTION_TOOL.to_owned(),
            path: format!("/me/chats/{chat}/messages/{id}/softDelete"),
            body: None,
            if_match: None,
        };
        match self.change(Purpose::Command, &delete).await {
            Ok(_) => written.cleaned_up = true,
            Err(e) => {
                written.problem(format!("not deleted: {}", words(&e)));
                written.left = Some(what);
            }
        }
        written
    }

    /// The id of the check's message in `chat`: the one Work IQ said it posted, once it reads
    /// back with the marker, or else one of the chat's newest messages that has it.
    async fn find_message(&self, chat: &str, posted: Option<&str>) -> Result<Option<String>> {
        let has_marker = |message: &Value| {
            message
                .pointer("/body/content")
                .and_then(Value::as_str)
                .is_some_and(|content| content.contains(&self.report.marker))
        };
        if let Some(id) = posted {
            let path = format!("/chats/{chat}/messages/{id}");
            let message = self.read(Purpose::Command, &path).await?;
            return Ok(has_marker(&message).then(|| id.to_owned()));
        }
        let path = format!("/chats/{chat}/messages?$top=20");
        let data = self.read(Purpose::Command, &path).await?;
        let messages = data.get("value").and_then(Value::as_array);
        Ok(messages
            .into_iter()
            .flatten()
            .find(|message| has_marker(message))
            .and_then(|message| message.get("id")?.as_str().and_then(path_id)))
    }

    /// The owner's Teams status message now, read as the stand-in reads it.
    async fn presence(&self, now: i64) -> std::result::Result<Option<String>, String> {
        let context = CallContext::local(Purpose::StandIn);
        let result = self
            .client
            .fetch_in(&context, &[PRESENCE])
            .await
            .map_err(|e| words(&e))?;
        status::current(&result, now).map_err(|failure| failure.describe())
    }

    /// Sets the Teams status message as the stand-in does, only while the owner has none,
    /// reads it back, clears it and reads that back.
    async fn status(&mut self) -> Written {
        let written = Written::new("status");
        let now = chrono::Utc::now().timestamp();
        match self.presence(now).await {
            Err(e) => {
                return written.failed(format!("not set: couldn't read your presence: {e}"));
            }
            Ok(Some(_)) => {
                return written.failed(
                    "not set: you have your own Teams status message, which this check never \
                     replaces; clear it and run the check again"
                        .to_owned(),
                );
            }
            Ok(None) => {}
        }
        let wanted = Wanted {
            text: self.marked(),
            expires: Some(now + STATUS_EXPIRY_SECS),
        };
        let expiry = utc(now + STATUS_EXPIRY_SECS);
        let what = format!(
            "your Teams status message \"{}\", until it expires at {expiry}",
            wanted.text
        );
        let set = status::action(Some(&wanted));
        if let Err(e) = self.change(Purpose::StandIn, &set).await {
            let mut written = written.failed(format!("not set: {}", words(&e)));
            written.left = Some(format!("perhaps {what}"));
            return written;
        }
        let mut written = Written {
            written: true,
            ..written
        };
        match self.presence(now).await {
            Ok(Some(content)) if content == wanted.text => written.read_back = true,
            Ok(_) => written.problem("your status message isn't the one set".to_owned()),
            Err(e) => written.problem(format!("couldn't read it back: {e}")),
        }
        // Cleared even when it didn't read back: it may be set all the same.
        if let Err(e) = self.change(Purpose::StandIn, &status::action(None)).await {
            written.problem(format!("not cleared: {}", words(&e)));
            written.left = Some(what);
            return written;
        }
        match self.presence(now).await {
            Ok(Some(content)) if content == wanted.text => {
                written.problem("still set after it was cleared".to_owned());
                written.left = Some(what);
            }
            Ok(_) => written.cleaned_up = true,
            Err(e) => {
                written.problem(format!("couldn't read back that it was cleared: {e}"));
                written.left = Some(format!("perhaps {what}"));
            }
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_goes_in_a_path_only_as_one_segment() {
        assert_eq!(path_id("AAMk_a-b=").as_deref(), Some("AAMk_a-b="));
        assert_eq!(path_id("AA/b+c").as_deref(), Some("AA%2Fb%2Bc"));
        assert_eq!(path_id("../x").as_deref(), Some("..%2Fx"));
        for bad in ["", ".", "..", "a?b", "a#b", "a b", "a%2e", "a&b"] {
            assert_eq!(path_id(bad), None, "{bad:?}");
        }
    }

    /// Only what clearly says so counts as posted or refused: a server error, a timeout, a
    /// broken reply, a failure told only in words, a 202 and a status that is neither a success
    /// nor an error leave it open.
    #[test]
    fn a_channel_post_is_posted_or_refused_only_when_work_iq_clearly_says_so() {
        let answered = |answer: Value| {
            Answer::of(&ToolResult {
                content: Vec::new(),
                structured_content: Some(answer),
                is_error: false,
                ids: Default::default(),
            })
        };
        let graph = |status: u16, data: Value| {
            answered(json!({ "results": [{ "statusCode": status, "data": data }] }))
        };
        let link = "https://teams.microsoft.com/l/message/x/1";
        assert_eq!(
            graph(201, json!({ "id": "1", "webUrl": link })),
            Answer::Posted {
                message_id: Some("1".to_owned()),
                link: Some(link.to_owned()),
            }
        );
        let elsewhere = graph(
            201,
            json!({ "id": "1", "webUrl": "https://evil.example/teams.microsoft.com/" }),
        );
        assert!(matches!(elsewhere, Answer::Posted { link: None, .. }));
        let error = json!({ "error": { "code": "Forbidden", "message": "Blocked by policy" } });
        let Answer::Refused { why, who, .. } = graph(403, error) else {
            panic!("a 403 is a refusal");
        };
        assert!(why.contains("Blocked by policy"), "{why}");
        assert_eq!(who, "admin");

        for unclear in [
            graph(202, json!({})),
            graph(408, json!({})),
            graph(503, json!({})),
            answered(json!({ "message": "ok" })),
            graph(302, json!({})),
            graph(302, json!({ "id": "1", "webUrl": link })),
            graph(100, json!({ "id": "1" })),
            answered(json!({ "statusCode": 304, "id": "1" })),
        ] {
            assert!(matches!(unclear, Answer::NoAnswer { .. }), "{unclear:?}");
        }
        let failed = |kind, class| {
            let error = WorkIqError::new(kind, class, "it failed", Default::default());
            Answer::of_error(&error.into(), CHANNELS_OWN)
        };
        for (kind, class) in [
            (WorkIqErrorKind::Http(502), Class::Transient),
            (WorkIqErrorKind::Protocol, Class::Tool),
            (WorkIqErrorKind::Tool, Class::Transient),
            (WorkIqErrorKind::Transport, Class::UncertainChange),
            (WorkIqErrorKind::Rpc(-32001), Class::Tool),
            (WorkIqErrorKind::Rpc(-32603), Class::Tool),
            (WorkIqErrorKind::Tool, Class::Tool),
        ] {
            let answer = failed(kind.clone(), class);
            assert!(matches!(answer, Answer::NoAnswer { .. }), "{kind:?}");
        }
        // Work IQ said no, or never ran it.
        for (kind, class) in [
            (WorkIqErrorKind::Rpc(-32601), Class::Tool),
            (WorkIqErrorKind::Rpc(-32602), Class::Tool),
            (WorkIqErrorKind::Tool, Class::DeniedByPolicy),
            (WorkIqErrorKind::Tool, Class::Consent),
            (WorkIqErrorKind::Tool, Class::Billing),
            (WorkIqErrorKind::Tool, Class::SignInAgain),
            (WorkIqErrorKind::Rpc(-32000), Class::Throttled(None)),
        ] {
            let answer = failed(kind.clone(), class.clone());
            let refused = matches!(answer, Answer::Refused { .. });
            assert!(refused, "{kind:?}, {class:?}");
        }
        let eula = WorkIqError::new(
            WorkIqErrorKind::Tool,
            Class::Tool,
            "You must accept the EULA first",
            Default::default(),
        );
        let eula = Answer::of_error(&eula.into(), CHANNELS_OWN);
        assert!(matches!(eula, Answer::Refused { .. }), "{eula:?}");
        assert!(matches!(
            failed(WorkIqErrorKind::Budget, Class::OverBudget),
            Answer::NotSent { .. }
        ));
    }

    /// A mail counts as sent only with a status of success, as the 202 Microsoft Graph gives
    /// one: an empty reply, one without a status and any other status leave it open.
    #[test]
    fn a_mail_is_sent_only_when_work_iq_clearly_says_so() {
        let mailed = |answer: Option<Value>| {
            let result = ToolResult {
                content: Vec::new(),
                structured_content: answer,
                is_error: false,
                ids: Default::default(),
            };
            Answer::mailed("do_action", &result, "your mailbox's own settings")
        };
        let graph = |status: u16| Some(json!({ "results": [{ "statusCode": status }] }));
        for sent in [graph(202), graph(200), Some(json!({ "statusCode": 204 }))] {
            assert_eq!(mailed(sent.clone()), Ok(()), "{sent:?}");
        }
        for unclear in [
            None,
            Some(json!({})),
            Some(json!({ "message": "ok" })),
            Some(json!({ "results": [] })),
            graph(100),
            graph(302),
            graph(503),
        ] {
            let answer = mailed(unclear.clone());
            assert!(
                matches!(answer, Err(Answer::NoAnswer { .. })),
                "{unclear:?}: {answer:?}"
            );
        }
        assert!(matches!(mailed(graph(403)), Err(Answer::Refused { .. })));
    }
}
