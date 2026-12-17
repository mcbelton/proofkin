//! The Inbox's mail source, through Work IQ on the stand-in's daily Work IQ budget: new mail
//! in the owner's inbox since its checkpoint, oldest first, [`PAGE`] messages a page, at most
//! [`super::MAX_PAGES`] pages a look; with nothing new, a look is one call. A message counts
//! when it comes from the owner's organization (an address in the domain of the account Work
//! IQ signs in to, or one of its subdomains), or is Azure DevOps' or GitHub's notification mail
//! (see [`notification`]), whose links to work items and pull requests join it to their
//! requests. A message with the owner on its Cc line only is marked so (see
//! [`crate::inbox::Arrived::cc_only`]). The checkpoint is the newest message read; the first
//! look starts from then.
//!
//! Mail from the organization asks the owner directly (see [`Ask`]) when it @mentions them, as
//! Outlook writes a mention in its HTML body, or when it is to them alone; other mail, and
//! notification mail, is chatter.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Look, MAX_PAGES, Meter, Stop, fetch, millis, secs, text_of};
use crate::inbox::{Arrived, Ask, Sender};
use crate::profile::Profile;
use crate::standin::chats::{next_link, values};
use crate::workiq::changes::html_text;
use crate::workiq::client::Client;

/// The messages one page gives.
pub const PAGE: usize = 25;
/// The owner's inbox, which the pages' next links must name.
const INBOX: &str = "/me/mailFolders/inbox/messages";
/// Where the Inbox says mail was asked.
pub const PLACE: &str = "inbox";
/// The addresses Azure DevOps sends its notification mail from.
const AZURE_DEVOPS_SENDERS: [&str; 1] = ["azuredevops@microsoft.com"];

/// What the mail source keeps between looks: a time, never a message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checkpoint {
    /// When the newest message read arrived, or when it first looked, in milliseconds since
    /// the Unix epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

/// The first page of the mail that arrived in the owner's inbox after `since` (milliseconds
/// since the Unix epoch), oldest first.
pub fn arrived_after(since: i64) -> String {
    let since = chrono::DateTime::from_timestamp_millis(since).unwrap_or_default();
    let since = since.format("%Y-%m-%dT%H:%M:%S%.3fZ");
    format!(
        "{INBOX}?$filter=receivedDateTime%20gt%20{since}&$orderby=receivedDateTime%20asc&$top=\
         {PAGE}&$select=id,subject,from,toRecipients,ccRecipients,receivedDateTime,webLink,body,\
         conversationId"
    )
}

/// The owner's address: that of the account Work IQ signs in to, in lower case, if `profile`
/// has one.
pub fn owner(profile: &Profile) -> Option<String> {
    let upn = profile
        .config
        .workiq
        .as_ref()?
        .upn
        .trim()
        .to_ascii_lowercase();
    upn.contains('@').then_some(upn)
}

/// The domain of the owner's organization: that of the account Work IQ signs in to, in lower
/// case, if `profile` has one.
pub fn domain(profile: &Profile) -> Option<String> {
    let upn = owner(profile)?;
    let (_, domain) = upn.rsplit_once('@')?;
    let domain = domain.to_owned();
    (domain.contains('.') && !domain.starts_with('.')).then_some(domain)
}

/// Whether `address` is Azure DevOps' or GitHub's notification mail: from Azure DevOps, or
/// from github.com or a GitHub Enterprise Cloud host (`*.ghe.com`).
pub fn notification(address: &str) -> bool {
    let address = address.trim().to_ascii_lowercase();
    let Some((_, host)) = address.rsplit_once('@') else {
        return false;
    };
    AZURE_DEVOPS_SENDERS.contains(&address.as_str())
        || host == "github.com"
        || host.ends_with(".ghe.com")
}

/// Whether `address` is in the organization of `domain`: its domain or one of its subdomains.
pub fn in_organization(address: &str, domain: Option<&str>) -> bool {
    let Some(domain) = domain else {
        return false;
    };
    let address = address.trim().to_ascii_lowercase();
    let Some((_, host)) = address.rsplit_once('@') else {
        return false;
    };
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Reads the mail that arrived since `old` at `now` (milliseconds since the Unix epoch),
/// through `client`, each page taken from `meter`: what came from the organization of
/// `domain`, and notification mail (see the module's documentation), marking what has the
/// owner, at `owner`, on its Cc line only.
pub async fn look(
    client: &Client,
    meter: &mut Meter<'_>,
    old: &Checkpoint,
    domain: Option<&str>,
    owner: Option<&str>,
    now: i64,
) -> Result<Look<Checkpoint>, Stop> {
    let mut look = Look {
        next: old.clone(),
        ..Look::default()
    };
    let since = *look.next.since.get_or_insert(now);
    let mut newest = since;
    let mut url = arrived_after(since);
    for _ in 0..MAX_PAGES {
        meter.take()?;
        let got = fetch(client, &[url.as_str()]).await?;
        let data = match got.into_iter().next() {
            Some(Ok(data)) => data,
            Some(Err(status)) => {
                return Err(Stop::failed(format!(
                    "Microsoft Graph answered {status} for your inbox"
                )));
            }
            None => return Err(Stop::failed("Proofkin couldn't read your inbox")),
        };
        let messages = values(&data)
            .map_err(|_| Stop::failed("Proofkin couldn't read your inbox in Work IQ's answer"))?;
        for message in messages {
            let Some(at) = millis(message.get("receivedDateTime")) else {
                continue;
            };
            if at <= since {
                continue;
            }
            newest = newest.max(at);
            if let Some(arrived) = mail(message, domain, owner, at) {
                look.items.push(arrived);
            }
        }
        match next_link(&data, INBOX) {
            Some(next) => url = next,
            None => break,
        }
    }
    look.next.since = Some(newest);
    Ok(look)
}

/// `message`, which arrived at `at`, as an item, if it counts: from the organization of
/// `domain`, or notification mail; marked when it has `owner` on its Cc line only.
fn mail(message: &Value, domain: Option<&str>, owner: Option<&str>, at: i64) -> Option<Arrived> {
    let id = text_of(message, "id");
    let from = message.pointer("/from/emailAddress")?;
    let address = text_of(from, "address");
    if id.is_empty() || !(in_organization(address, domain) || notification(address)) {
        return None;
    }
    let body = message.get("body");
    let content = body.map_or("", |body| text_of(body, "content"));
    let html = body.is_some_and(|body| text_of(body, "contentType").eq_ignore_ascii_case("html"));
    let text = if html {
        html_text(content)
    } else {
        content.to_owned()
    };
    let link = Some(text_of(message, "webLink"))
        .filter(|link| link.starts_with("https://"))
        .map(str::to_owned);
    let ask = owner
        .filter(|_| !notification(address))
        .and_then(|owner| asks(message, html.then_some(content), owner));
    Some(Arrived {
        id: id.to_owned(),
        at: secs(at),
        sender: Sender {
            id: address.to_owned(),
            name: text_of(from, "name").to_owned(),
        },
        place: PLACE.to_owned(),
        place_name: None,
        link,
        subject: text_of(message, "subject").to_owned(),
        text,
        refs: Vec::new(),
        account: None,
        cc_only: owner.is_some_and(|owner| {
            !recipient(message, "toRecipients", owner) && recipient(message, "ccRecipients", owner)
        }),
        answered: false,
        ask,
        standing_ask: None,
        conversation: Some(text_of(message, "conversationId"))
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
    })
}

/// How `message` asks `owner` directly, if it does (see [`Ask`]): its HTML body `html`
/// @mentions them as Outlook writes a mention (a link to their address whose ID starts with
/// `OWAAM`), or it is to them alone, with no one else on its To or Cc line.
fn asks(message: &Value, html: Option<&str>, owner: &str) -> Option<Ask> {
    if html.is_some_and(|html| mentioned(html, owner)) {
        return Some(Ask::Mention);
    }
    let addresses = |key: &str| {
        message
            .get(key)
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    let alone = addresses("toRecipients") == 1
        && addresses("ccRecipients") == 0
        && recipient(message, "toRecipients", owner);
    alone.then_some(Ask::DirectMessage)
}

/// Whether the HTML body `html` has an Outlook @mention of `owner`: an `a` tag whose ID starts
/// with `OWAAM` and whose link is `mailto:` their address.
fn mentioned(html: &str, owner: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let mailto = format!("mailto:{}", owner.trim().to_ascii_lowercase());
    let links = [format!("\"{mailto}\""), format!("'{mailto}'")];
    lower.split("<a ").skip(1).any(|tag| {
        let tag = tag.split('>').next().unwrap_or_default();
        (tag.contains("id=\"owaam") || tag.contains("id='owaam"))
            && links.iter().any(|link| tag.contains(link.as_str()))
    })
}

/// Whether the recipients at `key` of `message` include `address`.
fn recipient(message: &Value, key: &str, address: &str) -> bool {
    message
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|recipient| recipient.pointer("/emailAddress/address")?.as_str())
        .any(|other| other.trim().eq_ignore_ascii_case(address))
}
