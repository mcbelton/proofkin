//! Replying where a request was asked (see [`super`]): in the Teams thread of the message an
//! item is ([`Reply`]), and to the mail an item is ([`ReplyMail`]), through Work IQ with the
//! owner's sign-in, as the Inbox's calls (purpose `inbox`) on the stand-in's daily budget.
//!
//! A Teams reply quotes its message in a chat, as the stand-in's replies do, and goes in its
//! thread in a channel. When it is made, Proofkin reads again who can read the chat or the
//! channel, as its rules read them (see [`Rules::place`]): one an outsider can read now gets
//! nothing. A mail reply goes to the mail's sender alone, never to everyone on it, and only
//! while they are in the owner's organization. Undoing a Teams reply deletes it; a mail can't
//! be unsent.

use serde_json::{Value, json};

use super::{
    Acting, Action, Change, Draft, Made, label, label_of, labeled, made_str, not_for, on_of,
};
use crate::inbox::actions::handlers::ActionKind;
use crate::inbox::actions::rules::Rules;
use crate::inbox::actions::runs::{On, Proposal};
use crate::inbox::sources::{Calls, Meter, Stop, mail};
use crate::inbox::{Item, Source};
use crate::standin::away::Failure;
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::changes::{self, ACTION_TOOL, Change as GraphChange};
use crate::workiq::client::Client;
use crate::workiq::{Class, WorkIqError};

/// The Work IQ calls reading who can read a chat or a channel takes when a reply is made, at
/// most: a channel's kind, and its members.
const READERS_CALLS: u32 = 2;
/// The longest ID of a chat, channel, team or message used in a path, in characters.
const MAX_ID_CHARS: usize = 200;
/// Why nothing is posted without Work IQ.
const NO_WORKIQ: &str = "Proofkin couldn't connect to Work IQ, so nothing was posted";

/// Replies in the Teams thread a request's item was asked in (see the module's
/// documentation).
pub struct Reply;

/// Replies to the mail a request's item is, to its sender alone (see the module's
/// documentation).
pub struct ReplyMail;

#[async_trait::async_trait]
impl Action for Reply {
    fn kind(&self) -> ActionKind {
        ActionKind::Reply
    }

    fn workiq_calls(&self, _change: &Change) -> u32 {
        READERS_CALLS + 1
    }

    fn undo_workiq_calls(&self, _change: &Change) -> u32 {
        1
    }

    /// In a chat, `{"chat", "message"}`, the message it quotes; in a channel, `{"team",
    /// "channel", "thread"}`, the thread's first message; with the label.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let item = item_of(acting, proposal, Source::Teams)?;
        let place = item.place.trim();
        // A Teams item's ID is its chat's or channel's, then its message's, and for a reply in
        // a channel's thread, its own after the thread's first message.
        let mut parts = item.id.split('/');
        let (Some(first), Some(message)) = (parts.next(), parts.next()) else {
            return Err("Proofkin can't tell which message it answers".to_owned());
        };
        if !first.eq_ignore_ascii_case(place) || !id_ok(place) || !message_ok(message) {
            return Err("Proofkin can't tell which message it answers".to_owned());
        }
        let label = label(acting.profile);
        let at = if is_channel(place) {
            let rules = Rules::new(acting.profile, acting.gh, acting.az, acting.store)
                .map_err(|e| format!("{e:#}"))?;
            let team = rules.team_of(place).filter(|team| id_ok(team)).ok_or(
                "Proofkin doesn't know the team of the channel it was asked in, so it can't \
                 reply there",
            )?;
            json!({ "team": team, "channel": place, "thread": message, "label": label })
        } else {
            json!({ "chat": place, "message": message, "label": label })
        };
        Ok(Draft {
            at,
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let Some(client) = acting.client else {
            return Made::Failed(NO_WORKIQ.to_owned());
        };
        let place = match (change.at_str("chat"), change.at_str("channel")) {
            (Some(chat), _) => chat,
            (None, Some(channel)) => channel,
            (None, None) => return Made::Failed("it names no chat or channel".to_owned()),
        };
        if let Err(why) = readers(acting, client, place).await {
            return Made::Failed(format!("nothing was posted: {why}"));
        }
        let text = labeled(&label_of(acting.profile, change), &change.text);
        let body = json!({ "contentType": "text", "content": text });
        let graph = match thread_of(change) {
            Some((team, channel, thread)) => GraphChange {
                tool: "create_entity".to_owned(),
                path: format!("/teams/{team}/channels/{channel}/messages/{thread}/replies"),
                body: Some(json!({ "body": body })),
                if_match: None,
            },
            None => {
                let Some(message) = change.at_str("message").filter(|id| message_ok(id)) else {
                    return Made::Failed("it names no message to answer".to_owned());
                };
                GraphChange {
                    tool: ACTION_TOOL.to_owned(),
                    path: format!("/chats/{place}/messages/replyWithQuote"),
                    body: Some(json!({
                        "messageIds": [message],
                        "replyMessage": { "body": body },
                    })),
                    if_match: None,
                }
            }
        };
        match send(client, &graph).await {
            Ok(posted) => Made::Done {
                link: None,
                made: posted
                    .filter(|id| message_ok(id))
                    .map_or(Value::Null, |id| json!({ "message": id })),
            },
            Err(made) => made,
        }
    }

    fn undoable(&self, _change: &Change, made: &Value) -> Result<(), String> {
        made_str(made, "message")
            .filter(|id| message_ok(id))
            .map(drop)
            .ok_or_else(|| {
                "Work IQ didn't say which message it posted, so Proofkin can't delete it: \
                 delete it in Teams"
                    .to_owned()
            })
    }

    /// Deletes the reply, as Teams lets its sender.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        if let Err(why) = self.undoable(change, made) {
            return Made::Failed(why);
        }
        let Some(client) = acting.client else {
            return Made::Failed("Proofkin couldn't connect to Work IQ".to_owned());
        };
        let posted = made_str(made, "message").unwrap_or_default();
        let path = match (thread_of(change), change.at_str("chat")) {
            (Some((team, channel, thread)), _) => format!(
                "/teams/{team}/channels/{channel}/messages/{thread}/replies/{posted}/softDelete"
            ),
            (None, Some(chat)) if id_ok(chat) => {
                format!("/me/chats/{chat}/messages/{posted}/softDelete")
            }
            _ => return Made::Failed("it names no chat or channel".to_owned()),
        };
        let graph = GraphChange {
            tool: ACTION_TOOL.to_owned(),
            path,
            body: None,
            if_match: None,
        };
        match send(client, &graph).await {
            Ok(_) => Made::done(None),
            Err(made) => made,
        }
    }
}

#[async_trait::async_trait]
impl Action for ReplyMail {
    fn kind(&self) -> ActionKind {
        ActionKind::ReplyMail
    }

    fn workiq_calls(&self, _change: &Change) -> u32 {
        1
    }

    /// `{"mail", "to"}`: the mail it answers, and its sender, whom alone it goes to; with the
    /// label. Drafted from the mail's conversation, it answers the conversation's latest mail
    /// from someone else than the owner that its sender was on (see
    /// [`crate::draft_context::Context::reply_to`]), still to the item's sender alone.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let item = item_of(acting, proposal, Source::Mail)?;
        let to = item.sender.id.trim();
        asker(acting, to)?;
        if !mail_id_ok(&item.id) {
            return Err("Proofkin can't tell which mail it answers".to_owned());
        }
        let answers = proposal
            .context
            .as_ref()
            .and_then(|used| used.reply_to.as_deref())
            .filter(|id| mail_id_ok(id))
            .unwrap_or(&item.id);
        Ok(Draft {
            at: json!({ "mail": answers, "to": to, "label": label(acting.profile) }),
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let Some(client) = acting.client else {
            return Made::Failed(NO_WORKIQ.to_owned());
        };
        let (Some(id), Some(to)) = (change.at_str("mail"), change.at_str("to")) else {
            return Made::Failed("it names no mail and no sender".to_owned());
        };
        if !mail_id_ok(id) {
            return Made::Failed("it names no mail Proofkin can answer".to_owned());
        }
        if let Err(why) = asker(acting, to) {
            return Made::Failed(format!("nothing was sent: {why}"));
        }
        let text = labeled(&label_of(acting.profile, change), &change.text);
        let graph = GraphChange {
            tool: ACTION_TOOL.to_owned(),
            path: format!("/me/messages/{id}/reply"),
            body: Some(json!({
                "comment": text,
                "message": { "toRecipients": [{ "emailAddress": { "address": to } }] },
            })),
            if_match: None,
        };
        match send(client, &graph).await {
            Ok(_) => Made::done(None),
            Err(made) => made,
        }
    }

    fn undoable(&self, _change: &Change, _made: &Value) -> Result<(), String> {
        Err("a mail can't be unsent".to_owned())
    }
}

/// The item of `acting`'s request that `proposal` answers, from `source`.
fn item_of<'a>(
    acting: &Acting<'a>,
    proposal: &Proposal,
    source: Source,
) -> Result<&'a Item, String> {
    let On::Item { source: from, id } = on_of(proposal)? else {
        return Err(not_for(proposal.action, proposal));
    };
    if *from != source {
        return Err(not_for(proposal.action, proposal));
    }
    acting
        .request
        .and_then(|request| {
            request
                .items
                .iter()
                .find(|item| item.source == source && item.id == *id)
        })
        .ok_or_else(|| "the message it answers is no longer in the Inbox".to_owned())
}

/// Whether `address`, who asked by mail, is someone a reply may go to: someone of the owner's
/// organization, not notification mail; or why not.
fn asker(acting: &Acting<'_>, address: &str) -> Result<(), String> {
    if mail::notification(address) {
        return Err("it is notification mail, which names no one who asked".to_owned());
    }
    if !mail::in_organization(address, mail::domain(acting.profile).as_deref()) {
        return Err(
            "its sender isn't in your organization: a handler replies only to askers in it"
                .to_owned(),
        );
    }
    Ok(())
}

/// Whether only the owner's organization can read the chat or channel `place` now, as
/// Proofkin's rules read it, through `client`; or why not.
async fn readers(acting: &Acting<'_>, client: &Client, place: &str) -> Result<(), String> {
    let mut rules = Rules::new(acting.profile, acting.gh, acting.az, acting.store)
        .map_err(|e| format!("{e:#}"))?;
    // The calls were taken from the handler's budget before it is made.
    let mut calls = Calls::default();
    let mut meter = Meter::new(&mut calls, READERS_CALLS, "", None);
    match rules.place(place, Some(client), &mut meter).await {
        Ok(fits) => fits,
        Err(Stop::Budget(_)) => Err("Proofkin couldn't read who can read it".to_owned()),
        Err(Stop::Failed { why, .. }) => Err(why),
    }
}

/// The team, channel and thread `change` replies in, for a channel's thread.
fn thread_of(change: &Change) -> Option<(&str, &str, &str)> {
    let team = change.at_str("team").filter(|id| id_ok(id))?;
    let channel = change.at_str("channel").filter(|id| id_ok(id))?;
    let thread = change.at_str("thread").filter(|id| message_ok(id))?;
    Some((team, channel, thread))
}

/// Whether the chat or channel `id` is a channel's: a channel's ends with `@thread.tacv2` (or
/// `@thread.skype`, in older teams).
pub(in crate::inbox::actions) fn is_channel(id: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    id.ends_with("@thread.tacv2") || id.ends_with("@thread.skype")
}

/// Whether `id`, a chat's, a channel's or a team's, can go in a Microsoft Graph path: one word,
/// without a path's or a query's separators.
fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_ID_CHARS
        && !id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "/\\?#&%".contains(c))
}

/// Whether `id` can be a Teams message's ID: letters, digits, dashes and underscores.
fn message_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether `id` can be a mail's ID in a Microsoft Graph path: letters, digits and `-_=+`.
pub(in crate::inbox::actions) fn mail_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1000
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_=+".contains(c))
}

/// Makes the Microsoft 365 change `change` once through `client`, as the Inbox's call (purpose
/// `inbox`), on the stand-in's daily budget, and never again: the ID of what it made, when Work
/// IQ gives one; or how it ended, in Proofkin's words, never Work IQ's. One that may have been
/// made all the same (a server error, or a call that timed out) is of unknown outcome.
async fn send(client: &Client, change: &GraphChange) -> Result<Option<String>, Made> {
    changes::check(change).map_err(|why| Made::Failed(format!("it isn't sent: {why}")))?;
    let context = CallContext::local(Purpose::Inbox);
    let result = match client
        .call_tool_in(&context, &change.tool, change.arguments())
        .await
    {
        Ok(result) => result,
        Err(e) => {
            let failure = Failure::of(&e);
            let uncertain = matches!(failure, Failure::Status(500..))
                || e.downcast_ref::<WorkIqError>()
                    .is_some_and(|e| e.class == Class::UncertainChange);
            let why = failure.describe();
            return Err(if uncertain {
                Made::Uncertain(why)
            } else {
                Made::Failed(why)
            });
        }
    };
    let (answer, status) = result.answer_with_status();
    let status = status.or_else(|| {
        let status = answer.pointer("/results/0/statusCode")?.as_u64()?;
        Some(u16::try_from(status).unwrap_or(u16::MAX))
    });
    match status {
        Some(status @ 500..) => {
            return Err(Made::Uncertain(format!(
                "Microsoft Graph answered {status}"
            )));
        }
        Some(status @ 400..) => {
            return Err(Made::Failed(format!("Microsoft Graph answered {status}")));
        }
        _ => {}
    }
    let id = ["/id", "/data/id", "/results/0/data/id", "/results/0/id"]
        .iter()
        .find_map(|pointer| answer.pointer(pointer).and_then(Value::as_str))
        .filter(|id| !id.is_empty() && id.len() <= MAX_ID_CHARS)
        .map(str::to_owned);
    Ok(id)
}
