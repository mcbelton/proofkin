//! Messages in Microsoft 365 that ask a pull request's code owners for their approval (#4783).
//!
//! - [`settings`]: for each repository, whether they are sent, to which Teams channel and
//!   whether by mail, and what limits that.
//! - [`message`]: what one says, as a Teams channel message and as plain text.
//! - [`people`]: who a code owner is in Teams and mail, as the owner confirmed them.
//! - [`mail`]: which of them get it by mail.
//! - [`outbox`]: when one goes out, through a sender it is given, and what is kept of it.
//! - [`reminder`]: when the one reminder of it is due, in the working hours the owner sets.
//! - [`desk`]: what a boss's pull request steps report, queued and sent beside them.
//! - [`ask`]: the owner's Ask for approval of any open pull request, which sends what they were
//!   shown once they confirm it, and [`command`], the same for `proofkin repo notify ask`.
//!
//! Here are the owner's actions on them, so that every place that offers one has the same rules
//! and words: a change of the settings ([`change`]), which checks the channel before messages
//! are on in it, and which the owner must agree to first when messages reach more with it
//! ([`NotAgreed`]); its two halves ([`prepare`], then [`Prepared::save`]) for a place that asks
//! the owner in between or changes several repositories at once, its restore from the settings
//! history ([`restore`]), a [`preview`], and a test message to the owner alone ([`send_test`]).
//! Nothing but [`desk`] posts in a channel or mails anyone else: what its queue sends, and what
//! the owner confirmed in [`ask`].

pub mod ask;
pub mod command;
pub mod desk;
pub mod mail;
pub mod message;
pub mod outbox;
pub mod people;
pub mod reminder;
pub mod settings;
mod zones;

use std::fmt;

use anyhow::{Result, anyhow, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use crate::inbox::repos::{ChannelRef, Invalid};
use crate::profile::{Profile, WorkIqAccount};
use crate::repo_account::RepoRef;
use crate::settings_history::{History, Origin};
use crate::standin::audience::{self, Outside, Outsiders};
use crate::standin::channels;
use crate::standin::teams_html::escape;
use crate::workiq::account::{CLI_TENANT, CLI_USER};
use crate::workiq::audit::CallContext;
use crate::workiq::context::client_for_profile;
use crate::workiq::notice;
use crate::workiq::write_check::Answer;
use reminder::Remind;
use settings::{
    ApprovalMessages, Change, Connections, HISTORY_KEY, Limit, Listed, Policy, RepoMessages,
    Setting, WorkIq, owners_only, set_all_if,
};

/// What the checks before messages are turned on can't tell.
const UNKNOWN: &str = "Whether your tenant's Work IQ policy and the channel's own settings let \
                       Proofkin post there isn't known until a message is posted: `proofkin \
                       workiq check-writes --account <you> --channel <team>/<channel> --profile \
                       <profile>` posts one to find out.";
/// What the owner agrees to be sent.
const WHAT: &str = "Each message asks a pull request's code owners for their approval. It names \
                    the pull request, what it changes and who can approve it, everyone who can \
                    read the channel sees it, and it stays there until it is deleted in Teams.";
/// The same of a mail.
const WHAT_MAIL: &str = "Each mail asks for the approval of pull requests. It names them, what \
                         they change and who can approve them. It goes only to those who can \
                         approve them and whose address you confirmed: at most 5 for each pull \
                         request, never its author, who pushed to it last or a team's members. A \
                         copy stays in your Sent Items, and a mail can't be taken back.";
/// What the preview and the test message say of their pull requests.
const MADE_UP: &str = "Its pull requests and people are made up.";

/// Messages would reach more than now with a change, and the owner hasn't agreed to exactly
/// what that does, which this holds (see [`Prepared::effects`]). Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAgreed(pub Vec<String>);

impl fmt::Display for NotAgreed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "nothing was changed, as messages would reach more than now and you haven't agreed \
             to that: {}",
            self.0.join(" ")
        )
    }
}

impl std::error::Error for NotAgreed {}

/// A repository's settings after a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub settings: RepoMessages,
    /// What the owner should know of the channel messages are on in now, such as that people
    /// outside the organization can read it.
    pub warnings: Vec<String>,
    /// What the check of that channel couldn't tell, when it was checked and neither a refusal
    /// nor a posted message has told it since.
    pub unknown: Option<&'static str>,
}

impl Changed {
    /// It as the settings list a repository, with what limits it now.
    pub fn listed(&self, profile: &Profile, connections: &Connections) -> Listed {
        let workiq = WorkIq::of(profile, None);
        Listed::of(self.settings.clone(), connections, &workiq)
    }

    /// It as the settings list a repository, with its warnings and what isn't known.
    pub fn to_json(&self, profile: &Profile, connections: &Connections) -> Value {
        let mut answer = self.listed(profile, connections).to_json();
        answer["warnings"] = json!(self.warnings);
        answer["unknown"] = json!(self.unknown);
        answer
    }
}

/// Makes `change` to the settings of `repo` in `profile`, recorded in the settings history as
/// made by `origin`. Turning its messages on, or choosing another channel or mentioning the
/// whole one while they are on, first checks through Work IQ that `profile`'s account is signed
/// in, is a member of the channel and may post in it, as far as can be told without posting,
/// and saves the channel with its IDs. When messages reach more with it (see
/// [`Prepared::reaches_more`]), it is refused with [`NotAgreed`] unless `agreed` holds exactly
/// what that says now. On an error, nothing changed.
pub async fn change(
    profile: &Profile,
    connections: &Connections,
    repo: &RepoRef,
    change: Change,
    origin: &Origin,
    agreed: &[String],
) -> Result<Changed> {
    let saved = ApprovalMessages::load(profile)?;
    make(profile, connections, repo, change, origin, agreed, &saved).await
}

/// [`change`], to the settings `saved`: refused once they changed meanwhile.
async fn make(
    profile: &Profile,
    connections: &Connections,
    repo: &RepoRef,
    change: Change,
    origin: &Origin,
    agreed: &[String],
    saved: &ApprovalMessages,
) -> Result<Changed> {
    let repos = std::slice::from_ref(repo);
    let prepared = prepare_from(profile, connections, repos, &change, saved).await?;
    let mut changed = prepared.save(profile, connections, origin, agreed)?;
    Ok(changed.remove(0))
}

/// A change to the settings of one or more repositories that passed its checks and isn't saved
/// yet.
#[derive(Debug, Clone)]
pub struct Prepared {
    repos: Vec<Planned>,
}

/// What a change makes of one repository's settings.
#[derive(Debug, Clone)]
struct Planned {
    before: RepoMessages,
    after: RepoMessages,
    /// The change, with the channel as its check found it.
    change: Change,
    /// Whether the channel was checked, and what to warn of in it.
    checked: bool,
    warning: Option<String>,
}

/// The first half of [`change`], for each of `repos`: makes its checks, each channel's once,
/// and saves nothing. An error in one of several names it.
pub async fn prepare(
    profile: &Profile,
    connections: &Connections,
    repos: &[RepoRef],
    change: &Change,
) -> Result<Prepared> {
    let saved = ApprovalMessages::load(profile)?;
    prepare_from(profile, connections, repos, change, &saved).await
}

/// [`prepare`], of the settings `saved`.
async fn prepare_from(
    profile: &Profile,
    connections: &Connections,
    repos: &[RepoRef],
    change: &Change,
    saved: &ApprovalMessages,
) -> Result<Prepared> {
    owners_only(profile)?;
    let named = |repo: &RepoRef, error: anyhow::Error| match repos.len() {
        1 => error,
        _ => error.context(repo.to_string()),
    };
    let mut planned = Vec::with_capacity(repos.len());
    for repo in repos {
        let after = saved
            .planned(connections, repo, change.clone())
            .map_err(|e| named(repo, e))?;
        let before = saved.of(repo);
        let mentions_more = after.mention_channel() && !before.mention_channel();
        planned.push(Planned {
            checked: after.on()
                && after.channel().is_some()
                && (change.on.is_some() || change.channel.is_some() || mentions_more),
            before,
            after,
            change: change.clone(),
            warning: None,
        });
    }
    let mut asked: Vec<(ChannelRef, (ChannelRef, Option<String>))> = Vec::new();
    for plan in planned.iter_mut().filter(|plan| plan.checked) {
        let Some(channel) = plan.after.channel().cloned() else {
            continue;
        };
        let known = asked.iter().find(|(given, _)| *given == channel);
        let (found, warning) = match known {
            Some((_, checked)) => checked.clone(),
            None => {
                let checked = check_channel(profile, &channel, "messages can't be on in")
                    .await
                    .map_err(|e| named(&plan.after.repo, e))?;
                asked.push((channel, checked.clone()));
                checked
            }
        };
        plan.change.channel = Some(Some(found));
        plan.warning = warning;
        plan.after = saved.planned(connections, &plan.after.repo, plan.change.clone())?;
    }
    Ok(Prepared { repos: planned })
}

impl Prepared {
    /// Whether messages would reach more than they do now: they are turned on, go to another
    /// channel, mention the whole channel, or go by mail too.
    pub fn reaches_more(&self) -> bool {
        self.repos.iter().any(|Planned { before, after, .. }| {
            after.on()
                && (!before.on()
                    || (after.channel().is_some() && before.channel() != after.channel())
                    || (after.mention_channel() && !before.mention_channel())
                    || (after.mail() && !before.mail()))
        })
    }

    /// What the owner agrees to before messages reach more with it, in sentences: where and as
    /// whom they are posted and mailed, what each says and who sees it, what to know of the
    /// channels, such as that people outside the organization can read one, and what isn't
    /// known.
    pub fn effects(&self, profile: &Profile) -> Result<Vec<String>> {
        let (_, account) = profile.workiq_account()?;
        let who = whom(&account);
        let on = || self.repos.iter().filter(|plan| plan.after.on());
        let reminder = |after: &RepoMessages| match after.remind() {
            Remind::Off => String::new(),
            Remind::After(hours) => format!(
                " One reminder follows when the approval is still missing after {hours} working \
                 {} ({}).",
                if hours == 1 { "hour" } else { "hours" },
                after.working_hours().describe()
            ),
        };
        let mut effects: Vec<String> = on()
            .filter_map(|Planned { after, .. }| {
                let to = after.channel()?.describe();
                let mention = if after.mention_channel() {
                    " Each message mentions the whole channel, so Teams can notify everyone in it."
                } else {
                    ""
                };
                Some(format!(
                    "Pull requests in {} will post in {to} as {who}, without asking you about \
                     each.{mention}{}",
                    after.repo,
                    reminder(after)
                ))
            })
            .collect();
        if !effects.is_empty() {
            effects.push(WHAT.to_owned());
        }
        let mailed = on().filter(|plan| plan.after.mail());
        let mailed: Vec<String> = mailed
            .map(|Planned { after, .. }| {
                format!(
                    "Pull requests in {} will send mail as {who}, without asking you about \
                     each.{}",
                    after.repo,
                    reminder(after)
                )
            })
            .collect();
        if !mailed.is_empty() {
            effects.extend(mailed);
            effects.push(WHAT_MAIL.to_owned());
        }
        for warning in on().filter_map(|plan| plan.warning.as_deref()) {
            let warning = format!("Warning: {warning}");
            if !effects.contains(&warning) {
                effects.push(warning);
            }
        }
        let workiq = WorkIq::of(profile, None);
        for plan in on().filter(|plan| plan.checked) {
            let channel = plan.after.channel();
            let known = match workiq.denied_in(channel) {
                Some(limit) => format!("Nothing is sent there now: {}.", limit.describe()),
                None if workiq.policy_in(channel) == Policy::NotKnown => UNKNOWN.to_owned(),
                None => continue,
            };
            if !effects.contains(&known) {
                effects.push(known);
            }
        }
        Ok(effects)
    }

    /// The second half of [`change`]: saves it for all its repositories, as made by `origin`,
    /// or for none: when messages reach more with it and `agreed` isn't exactly what
    /// [`Self::effects`] says ([`NotAgreed`]), or once the settings of one of them changed
    /// since [`prepare`].
    pub fn save(
        self,
        profile: &Profile,
        connections: &Connections,
        origin: &Origin,
        agreed: &[String],
    ) -> Result<Vec<Changed>> {
        if self.reaches_more() {
            let effects = self.effects(profile)?;
            if effects != agreed {
                return Err(NotAgreed(effects).into());
            }
        }
        let changes = self
            .repos
            .iter()
            .map(|plan| (plan.after.repo.clone(), plan.change.clone()))
            .collect();
        let settings = set_all_if(profile, connections, changes, origin, |now| {
            for Planned { before, .. } in &self.repos {
                let repo = &before.repo;
                ensure!(
                    now.of(repo) == *before,
                    "the settings of {repo} changed meanwhile, so nothing was saved: look at \
                     them and try again"
                );
            }
            Ok(())
        })?;
        let workiq = WorkIq::of(profile, None);
        let unknown = |settings: &RepoMessages| {
            (workiq.policy_in(settings.channel()) == Policy::NotKnown).then_some(UNKNOWN)
        };
        Ok(settings
            .into_iter()
            .zip(self.repos)
            .map(|(settings, plan)| Changed {
                warnings: plan.warning.into_iter().collect(),
                unknown: unknown(&settings).filter(|_| plan.checked),
                settings,
            })
            .collect())
    }
}

/// Whom `account` posts as, in words: the Work IQ CLI's sign-in gives an address without a
/// name, or neither.
fn whom(account: &WorkIqAccount) -> String {
    let name = notice::clean(&account.display_name);
    if account.upn == CLI_USER {
        format!("the default account of the {CLI_USER}")
    } else if name.is_empty() || name == account.upn {
        account.upn.clone()
    } else {
        format!("{name} ({})", account.upn)
    }
}

/// The Teams channel the owner's `text` names: `TEAM/CHANNEL`, by their names or IDs, or a
/// channel's ID alone.
pub fn channel_of(text: &str) -> ChannelRef {
    let (team, channel) = text.split_once('/').unwrap_or(("", text));
    let (team, channel) = (team.trim().to_owned(), channel.trim().to_owned());
    let (channel, channel_id) = if channel.starts_with("19:") {
        (String::new(), Some(channel))
    } else {
        (channel, None)
    };
    ChannelRef {
        team,
        team_id: None,
        channel,
        channel_id,
    }
}

/// Checks that `profile`'s Work IQ account may post in `channel`, as far as can be told without
/// posting. Gives the channel with its names and IDs, and a warning when people outside the
/// organization can read it, or may. A refusal says what can't be done there as `cant`.
async fn check_channel(
    profile: &Profile,
    channel: &ChannelRef,
    cant: &str,
) -> Result<(ChannelRef, Option<String>)> {
    let (_, account) = profile.workiq_account()?;
    let client = client_for_profile(profile)?;
    let shown = channel.describe();
    let refused = |e: anyhow::Error| {
        anyhow!(Invalid {
            field: Setting::Channel.name(),
            why: format!("{cant} {shown}: {e:#}"),
        })
    };
    let found = channels::find(&client, &path_of(channel))
        .await
        .map_err(refused)?;
    let (Some(team_id), Some(channel_id)) = (&found.team_id, &found.channel_id) else {
        return Err(refused(anyhow!("Work IQ gave no ID for it")));
    };
    channels::check_member(&client, team_id, channel_id)
        .await
        .map_err(refused)?;
    let context = CallContext::command();
    let tenant = match account.tenant_id.trim() {
        "" | CLI_TENANT => channels::own_tenant(&client, &context, team_id).await,
        tenant => Some(tenant.to_owned()),
    };
    let outside = match tenant {
        Some(tenant) => audience::channel(&client, &context, team_id, channel_id, &tenant).await,
        None => Some(Outside::Unknown),
    };
    let found = ChannelRef {
        team: found.team.clone(),
        team_id: Some(team_id.clone()),
        channel: found.channel.clone(),
        channel_id: Some(channel_id.clone()),
    };
    let warning = outside.map(|why| {
        format!(
            "{}: {}. Each message names pull requests, what they change and who can approve them.",
            found.describe(),
            Outsiders::Channel(why).describe()
        )
    });
    Ok((found, warning))
}

/// `channel` as [`channels::find`] takes it: by its ID when it has one, in its team when that
/// is known.
fn path_of(channel: &ChannelRef) -> String {
    let given = |id: &Option<String>| id.clone().filter(|id| !id.is_empty());
    let team = given(&channel.team_id).unwrap_or_else(|| channel.team.clone());
    let own = given(&channel.channel_id).unwrap_or_else(|| channel.channel.clone());
    if team.is_empty() {
        own
    } else {
        format!("{team}/{own}")
    }
}

/// Sets the setting `key`, as the settings history names it, back to what it was before its
/// change `id`, as [`change`] would with what the owner `agreed` to, recorded as a restore by
/// `origin`. Refused, changing nothing, with [`crate::settings_history::NotRestorable`] when it
/// no longer holds the value that change set.
pub async fn restore(
    profile: &Profile,
    connections: &Connections,
    key: &str,
    id: u64,
    origin: Origin,
    agreed: &[String],
) -> Result<Changed> {
    let named = key
        .strip_prefix(HISTORY_KEY)
        .and_then(|rest| rest.rsplit_once('.'))
        .and_then(|(repo, name)| {
            let setting = Setting::ALL.into_iter().find(|s| s.name() == name)?;
            Some((repo, setting))
        });
    let Some((repo, setting)) = named else {
        bail!("messages to code owners have no setting {key:?}");
    };
    let saved = ApprovalMessages::load(profile)?;
    let current = saved.values().remove(key).unwrap_or(Value::Null);
    let history = History::load(&History::path(&profile.dir))?;
    let before = &history.restorable(key, id, &current)?.before;
    let change = Change::to_kept(setting, before)?;
    let repo = saved.named(connections, repo)?;
    let origin = origin.restoring(id);
    make(profile, connections, &repo, change, &origin, agreed, &saved).await
}

/// How a repository's messages look, made up with its settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Preview {
    /// The Teams message's HTML, its mentions as `<at>` elements.
    pub html: String,
    pub text: String,
    /// The channel messages would go to, in words, if one is chosen.
    pub to: Option<String>,
    /// The subject it would have by mail, if mail is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub note: String,
}

/// How the messages of `repo` would look and where they would go with `change`, which isn't
/// saved. It sends nothing and doesn't ask Work IQ.
pub fn preview(
    profile: &Profile,
    connections: &Connections,
    repo: &RepoRef,
    change: Change,
) -> Result<Preview> {
    let settings = ApprovalMessages::load(profile)?.planned(connections, repo, change)?;
    let sample = sample_with(&settings)?;
    Ok(Preview {
        subject: (settings.mail()).then(|| mail::subject(&settings.repo, &sample)),
        html: sample.html,
        text: sample.text,
        to: settings.channel().map(ChannelRef::describe),
        note: format!("This is an example, and nothing was sent. {MADE_UP}"),
    })
}

/// The made-up message, mentioning the channel when `settings` say so.
fn sample_with(settings: &RepoMessages) -> Result<message::Rendered> {
    let mut sample = message::sample();
    sample.mention_channel = mentioned(settings);
    Ok(message::render(&sample)?)
}

/// The channel a message mentions as a whole: only when `settings` say so.
fn mentioned(settings: &RepoMessages) -> Option<message::Channel> {
    settings
        .channel()
        .filter(|_| settings.mention_channel())
        .map(mention_of)
}

/// `channel` as a message mentions it.
fn mention_of(channel: &ChannelRef) -> message::Channel {
    message::Channel {
        id: channel.channel_id.clone().unwrap_or_default(),
        name: if channel.channel.is_empty() {
            channel.describe()
        } else {
            channel.channel.clone()
        },
    }
}

/// How a test message ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestReport {
    /// `sent`, `refused`, `no-answer` or `not-sent`.
    pub result: &'static str,
    /// The owner's own address, its only recipient.
    pub to: String,
    /// It in words, with what to do next.
    pub line: String,
}

/// Mails the made-up message to `profile`'s own Work IQ account, and to no one else, as `repo`
/// would send it with `change`, which isn't saved (see [`notice::send_approval_test`]). Refused
/// before Work IQ is asked when no channel is chosen and mail is off.
pub async fn send_test(
    profile: &Profile,
    connections: &Connections,
    repo: &RepoRef,
    change: Change,
) -> Result<TestReport> {
    owners_only(profile)?;
    let settings = ApprovalMessages::load(profile)?.planned(connections, repo, change)?;
    let channel = settings.channel().map(ChannelRef::describe);
    if channel.is_none() && !settings.mail() {
        return Err(anyhow!(Invalid {
            field: Setting::Channel.name(),
            why: format!(
                "{} for {repo}, so nothing was sent: choose one first",
                Limit::NoChannel.describe()
            ),
        }));
    }
    let sample = sample_with(&settings)?;
    let by_mail = format!(
        "by mail to those who can approve, as “{}”",
        mail::subject(&settings.repo, &sample)
    );
    let to = match &channel {
        Some(channel) if settings.mail() => format!("to {channel} in Teams, and {by_mail}"),
        Some(channel) => format!("to {channel} in Teams"),
        None => by_mail,
    };
    let sample = sample.mail_html();
    let (_, account) = profile.workiq_account()?;
    let client = client_for_profile(profile)?;
    let subject = format!(
        "Proofkin test: {}",
        notice::clean(&format!("approval message for {repo}"))
    );
    let html = format!(
        "<p>This is a test, sent only to you. Messages for {} would go {}. {MADE_UP}</p><hr>\
         {sample}",
        escape(&repo.to_string()),
        escape(&to)
    );
    let sent = notice::send_approval_test(&client, &account.upn, &subject, &html).await;
    Ok(TestReport::of(
        sent,
        account.upn,
        &subject,
        channel.is_some(),
    ))
}

impl TestReport {
    fn of(sent: Result<(), Answer>, to: String, subject: &str, in_channel: bool) -> Self {
        let stop = |why: &str| why.trim_end_matches('.').to_owned();
        let (result, line) = match sent {
            Ok(()) => {
                let not_posted = match in_channel {
                    true => " Nothing was posted in the channel.",
                    false => "",
                };
                (
                    "sent",
                    format!("Sent to {to} only, as “{subject}”.{not_posted}"),
                )
            }
            Err(Answer::Refused { why, who, fix, .. }) => (
                "refused",
                format!(
                    "Refused, so nothing was sent: {}. Who can change it ({who}): {}.",
                    stop(&why),
                    stop(&fix)
                ),
            ),
            Err(Answer::NotSent { why, fix }) => (
                "not-sent",
                format!("Not sent: {}. To change that: {}.", stop(&why), stop(&fix)),
            ),
            // A mail's answer never says that a message was posted in a channel.
            Err(Answer::NoAnswer { why }) => (
                "no-answer",
                format!(
                    "No clear answer, so the test may or may not have been sent: {}. Look in the \
                     inbox of {to} for “{subject}”. Proofkin doesn't try again.",
                    stop(&why)
                ),
            ),
            Err(Answer::Posted { .. }) => unreachable!("the test isn't posted in a channel"),
        };
        Self { result, to, line }
    }

    /// Whether Work IQ took it.
    pub fn sent(&self) -> bool {
        self.result == "sent"
    }
}
