//! The owner's Ask for approval (#4783): a message that asks for the approval of open pull
//! requests they name by their links, whether Proofkin opened them or not, and whether its
//! messages are on for their repository or not.
//!
//! [`preview`] looks at each pull request as the boss does before the queue's messages, and gives
//! the message as it would be posted, where, whom it asks, and what of the pull requests isn't
//! ready yet: those are left out of it. It posts nothing. [`confirm`] names that preview, looks
//! again, and posts exactly the message it showed, once. When anything in it would be different
//! by then, it posts nothing and gives a new preview instead.
//!
//! Where mail is on for the repository, the same message also goes by mail to those who can
//! approve (see [`super::mail`]), or only by mail where none can be posted in a channel. The
//! preview shows both, and each has its own outcome: after one of them failed, asking again sends
//! only that one.
//!
//! Previews are kept in this process only, for an hour, and each is used once: a message's text
//! is never on disk. Everything else is the queue's own: its log, its daily limit, its turn to
//! send and its one call (see [`super::outbox`]). Pull requests are only read: nothing here
//! follows, changes or merges one.

use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Result, anyhow, bail};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::desk::{Account, By, Chosen, Desk, Looked};
use super::mail::{self, LeftOut, Whom};
use super::message::{MAX_PULLS, Message, PullRequest, Refused, Rendered, render};
use super::outbox::{Asked, Before, ByHand, Ended, MAX_A_DAY, Outbox, To, Turn};
use super::settings::owners_only;
use super::{check_channel, mention_of, whom};
use crate::agent::PeerInfo;
use crate::inbox::repos::{ChannelRef, Invalid};
use crate::profile::Profile;
use crate::pulls::retry::PullRef;
use crate::repo_account::RepoRef;
use crate::repo_settings::same_repo;
use crate::workiq::notice::clean_to;
use crate::workiq::write_check::Answer;

/// How long a preview can be confirmed.
const KEPT_MS: i64 = 60 * 60_000;
/// How many previews are kept: the oldest goes first.
const MAX_KEPT: usize = 20;
/// The most characters of a link that an error repeats.
const LINK_CHARS: usize = 200;
/// The most characters said of why one of a message and its mail wasn't sent.
const WHY_CHARS: usize = 300;

/// A message as it would be posted, for the owner to look at. Nothing of it was sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    /// What [`confirm`] takes; none when no pull request is ready, so there is no message.
    pub id: Option<String>,
    /// `HOST/SLUG`.
    pub repo: String,
    /// The channel it would be posted in, in words; where none is, whom it would be mailed to.
    pub to: String,
    /// Why nothing is posted in the repository's channel, where only a mail can go out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_post: Option<String>,
    /// Whose account would post it.
    pub posts_as: String,
    /// Whether it mentions the whole channel.
    pub mentions_channel: bool,
    /// The Teams message's HTML, its mentions as `<at>` elements; none when nothing is posted.
    pub html: Option<String>,
    pub text: Option<String>,
    /// The mail that goes out with it, where mail is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<MailPreview>,
    /// The pull requests it asks for, in its order, with whom it asks.
    pub pulls: Vec<Asks>,
    /// Those it leaves out, and why.
    pub not_ready: Vec<NotReady>,
    /// The messages that asked for any of them before, oldest first: how each ended, its
    /// `at_ms`, and its `pulls`' numbers.
    pub earlier: Vec<Value>,
    /// What to know of the channel, such as that people outside the organization can read it.
    pub warnings: Vec<String>,
}

/// A preview's mail, or why there is none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailPreview {
    pub to: Vec<MailedTo>,
    /// Who and what it leaves out: people by name, pull requests as `#` and their number.
    pub left_out: Vec<LeftOut>,
    /// Why none would be sent; then there is no message below.
    pub why_not: Option<String>,
    pub subject: Option<String>,
    /// As Outlook gets it.
    pub html: Option<String>,
    pub text: Option<String>,
    /// The numbers of the pull requests it asks for.
    pub pulls: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailedTo {
    pub name: String,
    /// Empty, and then not serialized, in a preview shown to one who may not see addresses.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asks {
    pub number: u64,
    pub url: String,
    pub people: Vec<String>,
}

/// A pull request no message can ask for now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotReady {
    pub number: u64,
    pub url: String,
    pub why: String,
}

/// What came of a confirmed preview.
#[derive(Debug, Clone, PartialEq)]
pub enum Confirmed {
    /// The message went out, and how that ended: `state` is `sent`, `cant-send` or
    /// `may-have-been-sent`, and `text` says it in words. With a message in a channel and a
    /// mail, `mail` is how the mail ended, `text` says both, and `state` is `sent` only when
    /// both were.
    Ended(Value),
    /// Nothing was sent, as the message would be another one now: this one.
    Changed(Box<Preview>),
}

const CHANGED: &str = "Nothing was sent: what the message says, or where it goes, changed since \
                       you looked at it. Look at it as it is now, and send that.";
const NONE_LEFT: &str = "Nothing was sent: none of its pull requests can be asked for any more.";

impl Confirmed {
    pub fn sent(&self) -> bool {
        matches!(self, Self::Ended(ended) if ended["state"] == "sent")
    }

    /// It in words.
    pub fn line(&self) -> &str {
        match self {
            Self::Ended(ended) => ended["text"].as_str().unwrap_or_default(),
            Self::Changed(now) if now.id.is_some() => CHANGED,
            Self::Changed(_) => NONE_LEFT,
        }
    }

    /// How it ended, or `{state: "changed", text, preview}`.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Ended(ended) => ended.clone(),
            Self::Changed(preview) => {
                json!({ "state": "changed", "text": self.line(), "preview": preview })
            }
        }
    }
}

/// A message that is ready to be posted or mailed, as its preview shows it.
#[derive(PartialEq)]
struct Ready<T> {
    /// The channel as its check found it, or whom the mail goes to.
    to: T,
    rendered: Rendered,
    /// The head of each pull request it asks for.
    heads: Vec<(u64, String)>,
}

/// What an owner asked for, as it was when they looked at it.
struct Asking {
    repo: RepoRef,
    pulls: Vec<PullRef>,
    /// The channel as the settings have it, and what to warn of in it.
    channel: Option<ChannelRef>,
    warning: Option<String>,
    /// The account that posts.
    account: Account,
    /// What is posted in the channel.
    post: Option<Ready<ChannelRef>>,
    mail: Option<Ready<Whom>>,
    /// The IDs of the messages that asked for any of its pull requests before.
    before: Vec<String>,
    /// The same of the mails.
    mailed_before: Vec<String>,
    preview: Preview,
}

impl Asking {
    /// Whether there is anything to send.
    fn ready(&self) -> bool {
        self.post.is_some() || self.mail.is_some()
    }

    /// Whether `now` is the message this one showed, to the same channel and people from the
    /// same account, with no other message for its pull requests in between.
    fn holds(&self, now: &Self) -> bool {
        self.ready()
            && self.post == now.post
            && self.mail == now.mail
            && self.channel == now.channel
            && self.account == now.account
            && self.before == now.before
            && self.mailed_before == now.mailed_before
    }
}

struct Kept {
    id: String,
    /// When it was shown (Unix milliseconds).
    at_ms: i64,
    asking: Asking,
}

/// The previews that can still be confirmed.
#[derive(Default)]
pub(super) struct Previews(Mutex<Vec<Kept>>);

impl Previews {
    fn kept(&self, now_ms: i64) -> MutexGuard<'_, Vec<Kept>> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|preview| (0..KEPT_MS).contains(&(now_ms - preview.at_ms)));
        kept
    }

    /// Keeps `asking` if there is a message to confirm, and gives its preview.
    fn keep(&self, mut asking: Asking, now_ms: i64) -> Preview {
        if !asking.ready() {
            return asking.preview;
        }
        let id = crate::shelves::new_id();
        asking.preview.id = Some(id.clone());
        let preview = asking.preview.clone();
        self.put(
            Kept {
                id,
                at_ms: now_ms,
                asking,
            },
            now_ms,
        );
        preview
    }

    fn put(&self, preview: Kept, now_ms: i64) {
        let mut kept = self.kept(now_ms);
        kept.push(preview);
        let over = kept.len().saturating_sub(MAX_KEPT);
        kept.drain(..over);
    }

    fn take(&self, id: &str, now_ms: i64) -> Result<Kept> {
        let mut kept = self.kept(now_ms);
        let Some(at) = kept.iter().position(|preview| preview.id == id) else {
            bail!(
                "nothing was sent: this message can't be sent from here any more, as it was \
                 already, was shown over an hour ago, or Proofkin was restarted since. Ask again \
                 to see it as it is now"
            );
        };
        Ok(kept.remove(at))
    }
}

/// The pull requests `links` name, each once, and their repository.
fn named(links: &[String]) -> Result<(RepoRef, Vec<PullRef>)> {
    let invalid = |why: String| {
        anyhow!(Invalid {
            field: "links",
            why,
        })
    };
    let mut repo: Option<RepoRef> = None;
    let mut pulls: Vec<PullRef> = Vec::new();
    for link in links {
        let read = PullRef::parse(link).and_then(|pull| {
            let (host, slug) = pull.repository()?;
            Some((pull, RepoRef { host, slug }))
        });
        let Some((pull, its)) = read else {
            return Err(invalid(format!(
                "“{}” isn't a pull request's link: give its page's address, such as \
                 https://github.com/owner/repo/pull/123",
                clean_to(link, LINK_CHARS)
            )));
        };
        match &repo {
            Some(repo) if !same_repo(repo, &its) => {
                return Err(invalid(format!(
                    "one message asks for the pull requests of one repository, and these are in \
                     {repo} and {its}: ask for each repository's on their own"
                )));
            }
            Some(_) => {}
            None => repo = Some(its),
        }
        if !pulls.iter().any(|known| known.number == pull.number) {
            pulls.push(pull);
        }
    }
    let Some(repo) = repo else {
        return Err(invalid("give the link of an open pull request".to_owned()));
    };
    if pulls.len() > MAX_PULLS {
        return Err(invalid(Refused::TooManyPulls(pulls.len()).to_string()));
    }
    Ok((repo, pulls))
}

/// The message that asks for `pulls`, mentioning `channel` if it is given.
fn message_of(
    desk: &Desk,
    chosen: &Chosen,
    pulls: Vec<PullRequest>,
    channel: Option<&ChannelRef>,
) -> Message {
    Message {
        host: chosen.repo.host.clone(),
        repository: chosen.repo.slug.clone(),
        asked_by: chosen.asked_by.clone(),
        holding_up: desk.holding_up(&chosen.repo, &pulls),
        mention_channel: channel.map(mention_of),
        reminder: false,
        pulls,
    }
}

fn heads_of(ready: &[Looked]) -> Vec<(u64, String)> {
    (ready.iter())
        .map(|found| (found.pull.number, found.head.clone()))
        .collect()
}

fn pulls_of(ready: &[Looked]) -> Vec<PullRequest> {
    ready.iter().map(|found| found.pull.clone()).collect()
}

/// The mail that asks for those of `ready` that someone confirmed can approve, whose address is
/// still a member's, and its preview.
async fn mail_of(
    desk: &Desk,
    chosen: &Chosen,
    mut ready: Vec<Looked>,
) -> (Option<Ready<Whom>>, MailPreview) {
    let none = |left_out: Vec<LeftOut>, why: String| {
        let preview = MailPreview {
            left_out,
            why_not: Some(why),
            ..MailPreview::default()
        };
        (None, preview)
    };
    let now_ms = desk.mails.now_ms();
    let whoms = ready.iter_mut().map(|found| &mut found.whom).collect();
    if let Err(why) = mail::still_members(&chosen.profile, &desk.checked, now_ms, whoms).await {
        return none(Vec::new(), why);
    }
    let everyone = Whom::all(ready.iter().map(|found| &found.whom));
    if everyone.people.is_empty() {
        return none(Vec::new(), everyone.why_no_one());
    }
    let mut left_out = Vec::new();
    let mut leave = |found: &Looked, why: &str| {
        left_out.push(LeftOut {
            name: format!("#{}", found.pull.number),
            why: why.to_owned(),
        });
    };
    ready.retain(|found| {
        let any = !found.whom.people.is_empty();
        if !any {
            leave(found, "no one who can approve it gets mail");
        }
        any
    });
    let whoms: Vec<&Whom> = ready.iter().map(|found| &found.whom).collect();
    let together = Whom::together(&whoms);
    let mut at = 0..;
    ready.retain(|found| {
        let goes = at.next().is_some_and(|at| together.contains(&at));
        if !goes {
            leave(
                found,
                "someone this mail goes to opened it, pushed to it last or approved it already: ask \
                 for it on its own",
            );
        }
        goes
    });
    let whom = Whom::all(ready.iter().map(|found| &found.whom));
    left_out.extend(whom.left_out.iter().cloned());
    let message = message_of(desk, chosen, pulls_of(&ready), None);
    let rendered = match render(&message) {
        Ok(rendered) => rendered,
        Err(refused) => return none(left_out, refused.why_and_fix(&chosen.repo.host)),
    };
    let preview = MailPreview {
        to: (whom.people.iter())
            .map(|person| MailedTo {
                name: person.name.clone(),
                address: person.address.clone(),
            })
            .collect(),
        left_out,
        why_not: None,
        subject: Some(mail::subject(&chosen.repo, &rendered)),
        html: Some(rendered.mail_html()),
        text: Some(rendered.text.clone()),
        pulls: rendered.pulls.iter().map(|pull| pull.number).collect(),
    };
    let ready = Ready {
        to: whom,
        heads: heads_of(&ready),
        rendered,
    };
    (Some(ready), preview)
}

/// Looks at `pulls` of `repo`, and makes the message that asks for those that wait only for an
/// approval. The channel isn't checked again when `last` was checked in the same one.
async fn look(
    desk: &Desk,
    repo: &RepoRef,
    pulls: &[PullRef],
    last: Option<&Asking>,
) -> Result<Asking> {
    let chosen = desk.chosen(repo)?;
    let repo = &chosen.repo;
    let (holder, account) = chosen.profile.workiq_account()?;
    let posts_as = whom(&account);
    let account = (holder.dir, account);
    let numbers: Vec<u64> = pulls.iter().map(|pull| pull.number).collect();
    let before = desk.outbox.before(repo, &numbers)?;
    let mailed = if chosen.mail || desk.mails.used() {
        desk.mails.before(repo, &numbers)?
    } else {
        Before::default()
    };
    let full =
        |what: &str| format!("{repo} has all of today's {what}, {MAX_A_DAY}: ask again tomorrow");
    let mut no_post = chosen.no_post.clone();
    if before.full && chosen.channel.is_some() {
        if !chosen.mail || mailed.full {
            bail!("{}", full("messages"));
        }
        no_post = Some(full("messages"));
    }
    if chosen.mail && mailed.full && chosen.channel.is_none() {
        bail!("{}", full("mails"));
    }
    let mut ready: Vec<Looked> = Vec::new();
    let mut not_ready: Vec<NotReady> = Vec::new();
    let mut leave = |number: u64, why: String| {
        let pull = pulls.iter().find(|pull| pull.number == number);
        not_ready.extend(pull.map(|pull| NotReady {
            number,
            url: pull.url.clone(),
            why,
        }));
    };
    let looks = pulls.iter().map(|pull| async {
        if [&before, &mailed]
            .iter()
            .any(|log| log.left_out.contains(&pull.number))
        {
            let why = "you left it out with Not this one, so no message asks for it";
            return Err(why.to_owned());
        }
        desk.look(repo, pull).await
    });
    for (pull, found) in pulls.iter().zip(join_all(looks).await) {
        match found {
            Ok(found) => ready.push(found),
            Err(why) => leave(pull.number, why),
        }
    }
    let known = last.filter(|last| last.channel == chosen.channel && last.account == account);
    let known = known.and_then(|last| Some((last.post.as_ref()?.to.clone(), last.warning.clone())));
    // What stops only the post leaves the mail to go on its own.
    let mut channel = match (&chosen.channel, known) {
        _ if no_post.is_some() => None,
        (None, _) => None,
        (Some(_), Some(known)) => Some(known),
        (Some(channel), None) if ready.is_empty() => Some((channel.clone(), None)),
        (Some(channel), None) => {
            match check_channel(&chosen.profile, channel, "nothing can be posted in").await {
                Ok(checked) => Some(checked),
                Err(error) if chosen.mail => {
                    no_post = Some(format!("{error:#}"));
                    None
                }
                Err(error) => return Err(error),
            }
        }
    };
    let denied = (channel.as_ref()).and_then(|(to, _)| chosen.workiq.denied_in(Some(to)));
    if let Some(limit) = denied {
        if !chosen.mail {
            bail!("nothing can be sent for {repo} now: {}", limit.describe());
        }
        no_post = Some(limit.describe());
        channel = None;
    }
    let mentioned = (channel.as_ref())
        .filter(|_| chosen.mention_channel)
        .map(|(to, _)| to);
    let rendered = loop {
        if ready.is_empty() {
            break None;
        }
        let message = message_of(desk, &chosen, pulls_of(&ready), mentioned);
        let refused = match render(&message) {
            Ok(rendered) => break Some(rendered),
            Err(refused) => refused,
        };
        let why = refused.why_and_fix(&repo.host);
        let lacking = match &refused {
            Refused::Missing { pull, .. } => {
                (ready.iter()).position(|asked| Some(asked.pull.number) == *pull)
            }
            Refused::TooManyPulls(_) | Refused::TooLong(_) => None,
        };
        match lacking {
            Some(at) => leave(ready.remove(at).pull.number, why),
            None => bail!("{why}"),
        }
    };
    let heads = heads_of(&ready);
    let (mut mail, mut mail_shown) = match chosen.mail && !ready.is_empty() {
        false => (None, None),
        true if mailed.full => {
            let why_not = Some(full("mails"));
            let shown = MailPreview {
                why_not,
                ..MailPreview::default()
            };
            (None, Some(shown))
        }
        true => {
            let (mail, shown) = mail_of(desk, &chosen, ready).await;
            (mail, Some(shown))
        }
    };
    let (to, warning) = channel.unzip();
    let warning = warning.flatten();
    let mut post = (to.as_ref().zip(rendered.as_ref())).map(|(to, rendered)| Ready {
        to: to.clone(),
        heads: heads.clone(),
        rendered: rendered.clone(),
    });
    // After one of them failed, asking again is for that one alone, also while that one can't be
    // sent: the other went already.
    let both_ways = chosen.mail && (chosen.channel.is_some() || chosen.no_post.is_some());
    if both_ways && !heads.is_empty() {
        let posted = desk.outbox.ended(repo, &heads)?;
        let mails = mail.as_ref().map_or(&heads, |mail| &mail.heads);
        match (posted, desk.mails.ended(repo, mails)?) {
            (Ended::Went, Ended::Failed) => {
                post = None;
                no_post = Some("it was posted there already, and only its mail wasn't sent".into());
            }
            (Ended::Failed, Ended::Went) => {
                mail = None;
                mail_shown = Some(MailPreview {
                    why_not: Some("it was mailed already, and only its post wasn't sent".into()),
                    ..MailPreview::default()
                });
            }
            _ => {}
        }
    }
    let to = match (&post, &mail) {
        (None, Some(mail)) => mail.to.describe(),
        _ => to.map_or_else(|| "mail".to_owned(), |to| to.describe()),
    };
    let shown = post.as_ref().map(|post| &post.rendered);
    let asked = shown.or(mail.as_ref().map(|mail| &mail.rendered));
    let mut earlier: Vec<&Asked> = before.messages.iter().chain(&mailed.messages).collect();
    earlier.sort_by_key(|asked| asked.at_ms);
    let preview = Preview {
        id: None,
        repo: repo.to_string(),
        to,
        no_post,
        posts_as,
        mentions_channel: shown.is_some_and(Rendered::mentions_channel),
        html: shown.map(|shown| shown.html.clone()),
        text: shown.map(|shown| shown.text.clone()),
        mail: mail_shown,
        pulls: (asked
            .or(rendered.as_ref())
            .iter()
            .flat_map(|asked| &asked.pulls))
        .map(|pull| Asks {
            number: pull.number,
            url: pull.url.clone(),
            people: pull.people.clone(),
        })
        .collect(),
        not_ready,
        earlier: earlier.into_iter().map(|asked| desk.shown(asked)).collect(),
        warnings: warning.iter().cloned().collect(),
    };
    Ok(Asking {
        repo: chosen.repo,
        pulls: pulls.to_vec(),
        channel: chosen.channel,
        warning,
        account,
        post,
        mail,
        before: before.ids(),
        mailed_before: mailed.ids(),
        preview,
    })
}

/// The message that would ask for the approval of the open pull requests `links` name, all in
/// one repository. It sends nothing: [`confirm`] does, with the preview's `id`. `peers` are
/// those connected now, which tell where repositories are.
pub async fn preview(profile: &Profile, peers: Vec<PeerInfo>, links: &[String]) -> Result<Preview> {
    owners_only(profile)?;
    let (repo, pulls) = named(links)?;
    let desk = Desk::of(profile);
    desk.sees(peers);
    let asking = look(&desk, &repo, &pulls, None).await?;
    Ok(desk.previews.keep(asking, desk.outbox.now_ms()))
}

/// Sends `ready`, for `asking`, from `outbox` with what `call` makes of it. None when there is
/// nothing to send there; see [`Outbox::send_by_hand`].
async fn send<'a, T: Clone, C: Future<Output = Answer>>(
    asking: &Asking,
    (outbox, turn): (&Outbox, &Turn<'_>),
    (ready, before): (Option<&'a Ready<T>>, &[String]),
    to: impl FnOnce(T) -> To,
    call: impl FnOnce(&'a Ready<T>) -> Option<C>,
) -> Option<Result<Option<Asked>>> {
    let ready = ready?;
    let call = call(ready)?;
    let message = ByHand {
        repo: &asking.repo,
        to: &to(ready.to.clone()),
        rendered: &ready.rendered,
        heads: &ready.heads,
        before,
    };
    Some(outbox.send_by_hand(turn, message, call).await)
}

/// How a message in a channel and its mail ended, as one answer.
fn both(mut posted: Value, mailed: Value) -> Value {
    let text = [&posted, &mailed].map(|ended| ended["text"].as_str().unwrap_or_default());
    let text = text.join(" ");
    let state = ["may-have-been-sent", "cant-send"].into_iter();
    let worst = state.into_iter().find(|state| {
        [&posted, &mailed]
            .iter()
            .any(|ended| ended["state"] == *state)
    });
    posted["text"] = text.into();
    posted["state"] = worst.unwrap_or("sent").into();
    posted["mail"] = mailed;
    posted
}

/// Posts and mails the message that the preview `id` showed, each in one call that is never made
/// again, unless it would be another one now: then it sends nothing and gives that one's
/// preview. On an error, nothing was sent.
pub async fn confirm(profile: &Profile, peers: Vec<PeerInfo>, id: &str) -> Result<Confirmed> {
    owners_only(profile)?;
    let desk = Desk::of(profile);
    desk.sees(peers);
    let kept = desk.previews.take(id, desk.outbox.now_ms())?;
    let asking = &kept.asking;
    // No message of the queue goes out between this look and the post.
    let turn = desk.outbox.turn().await;
    let mail_turn = desk.mails.turn().await;
    let again = look(&desk, &asking.repo, &asking.pulls, Some(asking)).await;
    let now = match again {
        Ok(now) => now,
        Err(error) => {
            desk.previews.put(kept, desk.outbox.now_ms());
            return Err(error.context("nothing was sent"));
        }
    };
    let changed = |now: Asking| {
        let preview = desk.previews.keep(now, desk.outbox.now_ms());
        Ok(Confirmed::Changed(Box::new(preview)))
    };
    if !asking.holds(&now) {
        return changed(now);
    }
    let posting = send(
        asking,
        (&desk.outbox, &turn),
        (asking.post.as_ref(), &asking.before),
        To::Channel,
        |ready| {
            let by = By::Owner {
                channel: asking.channel.as_ref()?,
                account: &asking.account,
            };
            Some(desk.post(&asking.repo, &ready.to, &ready.rendered, by))
        },
    );
    let mailing = send(
        asking,
        (&desk.mails, &mail_turn),
        (asking.mail.as_ref(), &asking.mailed_before),
        To::Mail,
        |ready| {
            let shown = Some(&asking.account);
            Some(desk.mail(&asking.repo, &ready.to, &ready.rendered, shown))
        },
    );
    let (posted, mailed) = tokio::join!(posting, mailing);
    let went = |sent: &Option<Result<Option<Asked>>>| matches!(sent, Some(Ok(Some(_))));
    if !went(&posted) && !went(&mailed) {
        for sent in [posted, mailed].into_iter().flatten() {
            sent?;
        }
        // Another process sent one, or the owner left one out, since the look.
        let now = look(&desk, &asking.repo, &asking.pulls, Some(asking)).await;
        return changed(now.map_err(|error| error.context("nothing was sent"))?);
    }
    let ended = |sent: Option<Result<Option<Asked>>>, by: &str| {
        let why = match sent? {
            Ok(Some(asked)) => return Some(desk.shown(&asked)),
            Ok(None) => "another message asked for it, or you left it out, meanwhile".to_owned(),
            Err(error) => clean_to(&format!("{error:#}"), WHY_CHARS),
        };
        let text = format!("Can't send{by}: {}.", why.trim_end_matches('.'));
        Some(json!({ "state": "cant-send", "text": text, "why": why }))
    };
    Ok(Confirmed::Ended(
        match (ended(posted, ""), ended(mailed, " by mail")) {
            (Some(posted), Some(mailed)) => both(posted, mailed),
            (posted, mailed) => posted.or(mailed).unwrap_or_default(),
        },
    ))
}
