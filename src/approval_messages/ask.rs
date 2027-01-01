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
//! Previews are kept in this process only, for an hour, and each is used once: a message's text
//! is never on disk. Everything else is the queue's own: its log, its daily limit, its turn to
//! send and its one call (see [`super::outbox`]). Pull requests are only read: nothing here
//! follows, changes or merges one.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Result, anyhow, bail, ensure};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::desk::{By, Desk};
use super::message::{MAX_PULLS, Message, PullRequest, Refused, Rendered, render};
use super::outbox::{ByHand, MAX_A_DAY};
use super::settings::owners_only;
use super::{check_channel, mention_of, whom};
use crate::agent::PeerInfo;
use crate::inbox::repos::{ChannelRef, Invalid};
use crate::profile::{Profile, WorkIqAccount};
use crate::pulls::retry::PullRef;
use crate::repo_account::RepoRef;
use crate::repo_settings::same_repo;
use crate::workiq::notice::clean_to;

/// How long a preview can be confirmed.
const KEPT_MS: i64 = 60 * 60_000;
/// How many previews are kept: the oldest goes first.
const MAX_KEPT: usize = 20;
/// The most characters of a link that an error repeats.
const LINK_CHARS: usize = 200;

/// A message as it would be posted, for the owner to look at. Nothing of it was sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    /// What [`confirm`] takes; none when no pull request is ready, so there is no message.
    pub id: Option<String>,
    /// `HOST/SLUG`.
    pub repo: String,
    /// The channel it would be posted in, in words.
    pub to: String,
    /// Whose account would post it.
    pub posts_as: String,
    /// Whether it mentions the whole channel.
    pub mentions_channel: bool,
    /// The Teams message's HTML, its mentions as `<at>` elements.
    pub html: Option<String>,
    pub text: Option<String>,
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
    /// `may-have-been-sent`, and `text` says it in words.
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

/// A message that is ready to be posted, as its preview shows it.
struct Ready {
    /// The channel as its check found it.
    to: ChannelRef,
    rendered: Rendered,
    /// The head of each pull request it asks for.
    heads: Vec<(u64, String)>,
}

/// What an owner asked for, as it was when they looked at it.
struct Asking {
    repo: RepoRef,
    pulls: Vec<PullRef>,
    /// The channel as the settings have it, and what to warn of in it.
    channel: ChannelRef,
    warning: Option<String>,
    /// The account that posts.
    account: (PathBuf, WorkIqAccount),
    ready: Option<Ready>,
    /// The IDs of the messages that asked for any of its pull requests before.
    before: Vec<String>,
    preview: Preview,
}

impl Asking {
    /// Whether `now` is the message this one showed, to the same channel from the same account,
    /// with no other message for its pull requests in between.
    fn holds(&self, now: &Self) -> bool {
        let (Some(shown), Some(ready)) = (&self.ready, &now.ready) else {
            return false;
        };
        shown.rendered == ready.rendered
            && shown.heads == ready.heads
            && shown.to == ready.to
            && self.channel == now.channel
            && self.account == now.account
            && self.before == now.before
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
        if asking.ready.is_none() {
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

/// Looks at `pulls` of `repo`, and makes the message that asks for those that wait only for an
/// approval. The channel isn't checked again when `last` was checked in the same one.
async fn look(
    desk: &Desk,
    repo: &RepoRef,
    pulls: &[PullRef],
    last: Option<&Asking>,
) -> Result<Asking> {
    let chosen = desk.chosen(repo)?;
    let repo = chosen.repo;
    let (holder, account) = chosen.profile.workiq_account()?;
    let posts_as = whom(&account);
    let account = (holder.dir, account);
    let numbers: Vec<u64> = pulls.iter().map(|pull| pull.number).collect();
    let before = desk.outbox.before(&repo, &numbers)?;
    ensure!(
        !before.full,
        "{repo} has all of today's messages, {MAX_A_DAY}: ask again tomorrow"
    );
    let mut ready: Vec<(String, PullRequest)> = Vec::new();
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
        if before.left_out.contains(&pull.number) {
            let why = "you left it out with Not this one, so no message asks for it";
            return Err(why.to_owned());
        }
        desk.look(&repo, pull).await
    });
    for (pull, found) in pulls.iter().zip(join_all(looks).await) {
        match found {
            Ok(found) => ready.push(found),
            Err(why) => leave(pull.number, why),
        }
    }
    let known = last.filter(|last| last.channel == chosen.channel && last.account == account);
    let known =
        known.and_then(|last| Some((last.ready.as_ref()?.to.clone(), last.warning.clone())));
    let (to, warning) = match known {
        Some(known) => known,
        None if ready.is_empty() => (chosen.channel.clone(), None),
        None => check_channel(&chosen.profile, &chosen.channel, "nothing can be posted in").await?,
    };
    if let Some(limit) = chosen.workiq.denied_in(Some(&to)) {
        bail!("nothing can be sent for {repo} now: {}", limit.describe());
    }
    let rendered = loop {
        if ready.is_empty() {
            break None;
        }
        let asked: Vec<PullRequest> = ready.iter().map(|(_, pull)| pull.clone()).collect();
        let message = Message {
            host: repo.host.clone(),
            repository: repo.slug.clone(),
            asked_by: chosen.asked_by.clone(),
            holding_up: desk.holding_up(&repo, &asked),
            mention_channel: chosen.mention_channel.then(|| mention_of(&to)),
            pulls: asked,
        };
        let refused = match render(&message) {
            Ok(rendered) => break Some(rendered),
            Err(refused) => refused,
        };
        let why = refused.why_and_fix(&repo.host);
        let lacking = match &refused {
            Refused::Missing { pull, .. } => {
                (ready.iter()).position(|(_, asked)| Some(asked.number) == *pull)
            }
            Refused::TooManyPulls(_) | Refused::TooLong(_) => None,
        };
        match lacking {
            Some(at) => leave(ready.remove(at).1.number, why),
            None => bail!("{why}"),
        }
    };
    let ready = rendered.map(|rendered| Ready {
        to: to.clone(),
        heads: (ready.into_iter())
            .map(|(head, pull)| (pull.number, head))
            .collect(),
        rendered,
    });
    let shown = ready.as_ref().map(|ready| &ready.rendered);
    let preview = Preview {
        id: None,
        repo: repo.to_string(),
        to: to.describe(),
        posts_as,
        mentions_channel: shown.is_some_and(Rendered::mentions_channel),
        html: shown.map(|shown| shown.html.clone()),
        text: shown.map(|shown| shown.text.clone()),
        pulls: (shown.iter().flat_map(|shown| &shown.pulls))
            .map(|pull| Asks {
                number: pull.number,
                url: pull.url.clone(),
                people: pull.people.clone(),
            })
            .collect(),
        not_ready,
        earlier: (before.messages.iter())
            .map(|asked| desk.shown(asked))
            .collect(),
        warnings: warning.iter().cloned().collect(),
    };
    Ok(Asking {
        repo,
        pulls: pulls.to_vec(),
        channel: chosen.channel,
        warning,
        account,
        ready,
        before: before.ids(),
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

/// Posts the message that the preview `id` showed, in one call that is never made again, unless
/// it would be another one now: then it posts nothing and gives that one's preview. On an
/// error, nothing was sent.
pub async fn confirm(profile: &Profile, peers: Vec<PeerInfo>, id: &str) -> Result<Confirmed> {
    owners_only(profile)?;
    let desk = Desk::of(profile);
    desk.sees(peers);
    let kept = desk.previews.take(id, desk.outbox.now_ms())?;
    let asking = &kept.asking;
    // No message of the queue goes out between this look and the post.
    let turn = desk.outbox.turn().await;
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
    let Some(ready) = asking.ready.as_ref().filter(|_| asking.holds(&now)) else {
        return changed(now);
    };
    let message = ByHand {
        repo: &asking.repo,
        to: &ready.to,
        rendered: &ready.rendered,
        heads: &ready.heads,
        before: &asking.before,
    };
    let by = By::Owner {
        channel: &asking.channel,
        account: &asking.account,
    };
    let post = desk.post(&asking.repo, &ready.to, &ready.rendered, by);
    match desk.outbox.send_by_hand(&turn, message, post).await? {
        Some(asked) => Ok(Confirmed::Ended(desk.shown(&asked))),
        // Another process sent one, or the owner left one out, since the look.
        None => {
            let now = look(&desk, &asking.repo, &asking.pulls, Some(asking)).await;
            changed(now.map_err(|error| error.context("nothing was sent"))?)
        }
    }
}
