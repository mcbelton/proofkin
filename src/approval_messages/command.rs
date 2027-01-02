//! Ask for approval (#4783) as `proofkin repo notify ask` does it: what it shows, what it asks the
//! owner, and what it says came of it. The message is [`super::ask`]'s. The profile's running
//! web UI makes and sends it where there is one, as that boss also knows its peers' repositories
//! and what its steps report; else this process does.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::ask::{self, Confirmed, MailPreview, Preview};
use super::desk::day_and_time;
use super::mail::not_mailed;
use crate::profile::Profile;
use crate::ui::{approval_ask_in_running_ui, approval_confirm_in_running_ui};

/// What the command says.
pub struct Said {
    pub text: String,
    /// The same as the web UI's API answers it.
    pub json: Value,
    /// Whether the message was sent or, when it was only to be shown, can be.
    pub ok: bool,
}

/// Shows the message that asks for the approval of the open pull requests `links` name. With
/// `send`, `agree` is given all of that to ask the owner, and exactly that message is sent once
/// they agree; an error says that nothing was sent when they don't. With `hide_addresses`, what
/// is shown, in text and in JSON, names the people a mail goes to without their addresses.
pub async fn run(
    profile: &Profile,
    links: &[String],
    send: bool,
    hide_addresses: bool,
    agree: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<Said> {
    let running = approval_ask_in_running_ui(profile, links).await?;
    let in_running_ui = running.is_some();
    let mut shown = match running {
        Some(shown) => shown,
        None => ask::preview(profile, Vec::new(), links).await?,
    };
    if hide_addresses {
        for person in shown.mail.iter_mut().flat_map(|mail| &mut mail.to) {
            person.address.clear();
        }
    }
    let text = describe(&shown);
    let Some(id) = &shown.id else {
        let why = match shown.pulls.is_empty() {
            true => "there is no pull request to ask for now",
            false => "no one can be asked now",
        };
        return Ok(Said {
            text: format!("{text}\nNothing was sent: {why}.\n"),
            json: json!(shown),
            ok: false,
        });
    };
    if !send {
        return Ok(Said {
            text: text
                + "\nNothing was sent. Add --send to be asked, and send it once you say yes.\n",
            json: json!(shown),
            ok: true,
        });
    }
    if !agree(&text)? {
        bail!("nothing was sent");
    }
    let confirmed = match in_running_ui {
        true => approval_confirm_in_running_ui(profile, id).await?,
        false => ask::confirm(profile, Vec::new(), id).await?,
    };
    let mut text = format!("{}\n", confirmed.line());
    if let Confirmed::Changed(now) = &confirmed {
        text += &format!("\n{}", describe(now));
    }
    Ok(Said {
        text,
        json: confirmed.to_json(),
        ok: confirmed.sent(),
    })
}

/// `shown` in lines: what isn't ready, then the message with its channel and whom it asks, its
/// mail, and what to know before it is sent.
fn describe(shown: &Preview) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !shown.not_ready.is_empty() {
        let pulls = shown.not_ready.iter();
        let lines = pulls.map(|pull| format!("  #{} ({}): {}\n", pull.number, pull.url, pull.why));
        parts.push(format!(
            "Not ready, so left out:\n{}",
            lines.collect::<String>()
        ));
    }
    if let Some(message) = &shown.text {
        let pulls = shown.pulls.iter();
        let asks = pulls.map(|pull| {
            let people = match pull.people.as_slice() {
                [] => "no one by name".to_owned(),
                people => people.join(", "),
            };
            format!("  #{} ({}): {people}\n", pull.number, pull.url)
        });
        let whole = match shown.mentions_channel {
            true => ", mentioning the whole channel",
            false => "",
        };
        parts.push(format!(
            "One message in {} as {}{whole}, asking:\n{}",
            shown.to,
            shown.posts_as,
            asks.collect::<String>()
        ));
        parts.push(format!("{}\n", message.trim_end()));
    }
    if let Some(why) = &shown.no_post {
        let why = why.trim_end_matches('.');
        parts.push(format!("Nothing is posted in the channel: {why}.\n"));
    }
    if let Some(mail) = &shown.mail {
        parts.extend(mailed(mail, &shown.posts_as));
    }
    let mut know: String = shown.earlier.iter().map(earlier).collect();
    if !know.is_empty() {
        know.insert_str(0, "Asked before:\n");
    }
    for warning in &shown.warnings {
        know += &format!("Warning: {warning}\n");
    }
    if !know.is_empty() {
        parts.push(know);
    }
    parts.join("\n")
}

/// The mail of a preview in lines: whom it goes to and who gets none, then its text.
fn mailed(mail: &MailPreview, sent_as: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut head = match &mail.why_not {
        Some(why) => format!("No mail is sent: {}.\n", why.trim_end_matches('.')),
        None => {
            let pulls: Vec<String> = mail.pulls.iter().map(|pull| format!("#{pull}")).collect();
            let to = mail.to.iter();
            let to = to.map(|person| match person.address.as_str() {
                "" => format!("  {} (address not shown to you)\n", person.name),
                address => format!("  {} <{address}>\n", person.name),
            });
            format!(
                "One mail as {sent_as} for {}, “{}”, to:\n{}",
                pulls.join(", "),
                mail.subject.as_deref().unwrap_or_default(),
                to.collect::<String>()
            )
        }
    };
    if !mail.left_out.is_empty() {
        head += &format!("{}\n", not_mailed(&mail.left_out));
    }
    parts.push(head);
    if let Some(text) = &mail.text {
        parts.push(format!("{}\n", text.trim_end()));
    }
    parts
}

/// A message that asked before, as [`Preview::earlier`] has it, in a line.
fn earlier(message: &Value) -> String {
    let pulls = message["pulls"].as_array().into_iter().flatten();
    let pulls: Vec<String> = pulls.map(|number| format!("#{number}")).collect();
    format!(
        "  {}, {}: {}\n",
        day_and_time(message["at_ms"].as_i64().unwrap_or_default()),
        pulls.join(", "),
        message["text"].as_str().unwrap_or_default()
    )
}

/// What the web UI's API answers to a confirmed preview, read back.
pub(crate) fn confirmed_of(answer: Value) -> Result<Confirmed> {
    match answer["state"].as_str() {
        Some("changed") => {
            let preview = serde_json::from_value(answer["preview"].clone());
            Ok(Confirmed::Changed(Box::new(
                preview.context("reading the message as it is now")?,
            )))
        }
        Some("sent" | "cant-send" | "may-have-been-sent") if answer["text"].is_string() => {
            Ok(Confirmed::Ended(answer))
        }
        _ => bail!("the web UI didn't say how it ended"),
    }
}

/// What to say of a message whose sending was asked for when no answer says how it ended.
pub(crate) fn unanswered(why: &str) -> Confirmed {
    Confirmed::Ended(json!({
        "state": "may-have-been-sent",
        "text": format!(
            "May have been sent: {why}. Look in the channel and your Sent Items before asking \
             again."
        ),
        "why": why,
    }))
}
