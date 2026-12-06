//! The owner's Teams status message while away, for `status-message on` (see docs/stand-in.md
//! and [#836](https://github.com/mcbelton/proofkin/issues/836)).
//!
//! While the stand-in and `status-message` are on and the owner counts as away, the away
//! watcher ([`super::away::Watcher`]) sets the owner's Teams status message to "Out[ until
//! *date*]. My AI stand-in answers what it can." ([`text`]), with its expiry at the end of the
//! absence when that is known. It reads `/me/presence` first and sets its message only when the
//! owner has none. When the owner is back (or the stand-in or the setting is turned off), it
//! reads `/me/presence` again and clears the message only if it is still the one it set. The
//! owner's own message is never replaced, cleared, kept or logged. Every change is logged. Its
//! Work IQ calls count on the stand-in's own daily budget. Only the stand-in's own message, and
//! when it set it, are kept, in [`FILE`].

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::away::{Failure, Log, time_in, utc_seconds};
use crate::profile::Profile;
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::changes::{self, Change};
use crate::workiq::client::{Client, ToolResult};
use crate::workiq::document::number;

/// The file in the profile's folder that keeps the status message the stand-in set, if it set
/// one: its text and times, never the owner's own message.
pub const FILE: &str = "standin-status.json";
/// What the stand-in reads, with Work IQ's `fetch`, before it sets or clears its message.
pub const PRESENCE: &str = "/me/presence";
/// The action that sets the status message, with Work IQ's `do_action`; empty content clears
/// it.
pub const SET_STATUS_MESSAGE: &str = "/me/presence/setStatusMessage";
/// How long the stand-in waits before it tries again, after a call failed or while the owner
/// has their own message: 15 minutes.
pub const RETRY_SECS: i64 = 15 * 60;
/// What the status message says after "Out[ until *date*].".
const ANSWERS: &str = "My AI stand-in answers what it can.";

/// Where `profile` keeps the status message its stand-in set.
pub fn path(profile: &Profile) -> PathBuf {
    profile.dir.join(FILE)
}

/// The status message while away: "Out until Dec 16. My AI stand-in answers what it can.", or
/// "Out. My AI stand-in answers what it can." when the absence has no end date.
pub fn text(until: Option<&str>) -> String {
    match until {
        Some(day) => format!("Out until {day}. {ANSWERS}"),
        None => format!("Out. {ANSWERS}"),
    }
}

/// A status message of the stand-in's own: its text, when it was sent, and when it expires, in
/// seconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub text: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
}

/// What [`FILE`] keeps: the stand-in's own messages only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// The message the stand-in set, while it may still be the owner's status message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<Message>,
    /// A message whose call failed, but which may have been set all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tried: Option<Message>,
}

impl Kept {
    /// What `path` keeps, or nothing when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes it to `path` atomically, readable by the owner only.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }

    /// Whether `text` is one of the stand-in's own messages.
    fn has(&self, text: &str) -> bool {
        [&self.set, &self.tried]
            .into_iter()
            .flatten()
            .any(|message| plain(&message.text) == text)
    }
}

/// The status message the stand-in wants while the owner is away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub text: String,
    /// When it expires, in seconds since the Unix epoch: the end of the absence, when known.
    pub expires: Option<i64>,
}

/// The owner's status message, as `/me/presence` gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// There is none, or it expired.
    None,
    /// It is one the stand-in set.
    Ours,
    /// It is the owner's own.
    Other,
}

/// The stand-in's side of the owner's Teams status message: what it set, and when to call
/// Work IQ again.
pub struct Status {
    path: PathBuf,
    kept: Kept,
    /// When a call last failed, or found the owner's own message, and what was wanted then:
    /// while the same is wanted, no call is due until [`RETRY_SECS`] later.
    waiting: Option<(i64, Option<Wanted>)>,
    /// The last line it logged.
    last_line: Option<String>,
}

impl Status {
    /// The status message of `profile`'s stand-in, as [`FILE`] keeps it.
    pub fn new(profile: &Profile, log: &Log) -> Self {
        let path = path(profile);
        let kept = Kept::load(&path).unwrap_or_else(|e| {
            log(&format!(
                "stand-in: {e:#}; it takes it that it set no Teams status message"
            ));
            Kept::default()
        });
        Self {
            path,
            kept,
            waiting: None,
            last_line: None,
        }
    }

    /// Whether a call is due at `now` for `wanted`, the message wanted (none when the owner
    /// isn't away, or the stand-in or the setting is off): not when the stand-in's message is
    /// already the one wanted, or there is none of its own and none is wanted, nor for
    /// [`RETRY_SECS`] after a call failed or found the owner's own message while the same was
    /// wanted.
    pub fn due(&self, wanted: Option<&Wanted>, now: i64) -> bool {
        let settled = match wanted {
            None => self.kept.set.is_none() && self.kept.tried.is_none(),
            Some(wanted) => self
                .kept
                .set
                .as_ref()
                .is_some_and(|set| set.text == wanted.text && set.expires == wanted.expires),
        };
        if settled {
            return false;
        }
        match &self.waiting {
            Some((at, waited)) => waited.as_ref() != wanted || now < *at || now - *at >= RETRY_SECS,
            None => true,
        }
    }

    /// Records that setting (with `wanted`) or clearing the message failed at `now` for
    /// `failure`, and logs it.
    pub fn failed(&mut self, failure: Failure, wanted: Option<Wanted>, now: i64, log: &Log) {
        let what = if wanted.is_some() { "set" } else { "clear" };
        self.waiting = Some((now, wanted));
        self.say(
            format!(
                "couldn't {what} your Teams status message ({}); it tries again in 15 minutes",
                failure.describe()
            ),
            log,
        );
    }

    /// Reads the owner's presence with `client`, then sets the stand-in's message to `wanted`
    /// when the owner has no message, or clears its own when none is wanted (`why` says
    /// why: "you are back"), logging what changed with times in `tz`. Whether `client` is
    /// still good: not after a failed call.
    pub async fn update<Tz: TimeZone>(
        &mut self,
        client: &Client,
        wanted: Option<Wanted>,
        why: &str,
        now: i64,
        tz: &Tz,
        log: &Log,
    ) -> bool {
        let context = CallContext::local(Purpose::StandIn);
        let found = match client.fetch_in(&context, &[PRESENCE]).await {
            Ok(result) => self.found(&result, now),
            Err(e) => Err(Failure::of(&e)),
        };
        let found = match found {
            Ok(found) => found,
            Err(failure) => {
                self.failed(failure, wanted, now, log);
                return false;
            }
        };
        match (wanted, found) {
            (Some(wanted), Found::Other) => {
                let line = if self.kept.set.is_some() {
                    "you changed your Teams status message, so the stand-in leaves yours as it is"
                } else {
                    "you have your own Teams status message, so the stand-in doesn't set its own"
                };
                self.forget(log);
                self.waiting = Some((now, Some(wanted)));
                self.say(line.to_owned(), log);
                true
            }
            (Some(wanted), Found::None | Found::Ours) => {
                let message = Message {
                    text: wanted.text.clone(),
                    at: now,
                    expires: wanted.expires,
                };
                match send(client, Some(&wanted)).await {
                    Ok(()) => {
                        let expiry = match wanted.expires {
                            Some(at) => format!("it expires {}", time_in(at, tz)),
                            None => "it has no end, so the stand-in clears it when you are back"
                                .to_owned(),
                        };
                        self.kept = Kept {
                            set: Some(message),
                            tried: None,
                        };
                        self.waiting = None;
                        self.save(log);
                        self.say(
                            format!(
                                "set your Teams status message to \"{}\"; {expiry}",
                                wanted.text
                            ),
                            log,
                        );
                        true
                    }
                    Err(failure) => {
                        self.kept.tried = Some(message);
                        self.save(log);
                        self.failed(failure, Some(wanted), now, log);
                        false
                    }
                }
            }
            (None, Found::Ours) => match send(client, None).await {
                Ok(()) => {
                    self.forget(log);
                    self.say(format!("cleared your Teams status message, as {why}"), log);
                    true
                }
                Err(failure) => {
                    self.failed(failure, None, now, log);
                    false
                }
            },
            (None, Found::None) => {
                let had = self.kept.set.is_some();
                self.forget(log);
                if had {
                    self.say(
                        "the stand-in's Teams status message is gone already".to_owned(),
                        log,
                    );
                }
                true
            }
            (None, Found::Other) => {
                self.forget(log);
                self.say(
                    "your Teams status message is no longer the stand-in's, so it leaves it as \
                     it is"
                        .to_owned(),
                    log,
                );
                true
            }
        }
    }

    /// The owner's status message in Work IQ's answer to the `fetch` of [`PRESENCE`]. The
    /// owner's text is only compared here, never kept.
    fn found(&self, result: &ToolResult, now: i64) -> Result<Found, Failure> {
        Ok(match current(result, now)? {
            None => Found::None,
            Some(content) if self.kept.has(&content) => Found::Ours,
            Some(_) => Found::Other,
        })
    }

    /// Forgets the stand-in's messages: none of them is the owner's status message any more.
    fn forget(&mut self, log: &Log) {
        self.waiting = None;
        if self.kept != Kept::default() {
            self.kept = Kept::default();
            self.save(log);
        }
    }

    fn save(&self, log: &Log) {
        if let Err(e) = self.kept.save(&self.path) {
            log(&format!("stand-in: {e:#}"));
        }
    }

    /// Logs `line`, unless it is the last line logged.
    fn say(&mut self, line: String, log: &Log) {
        let line = format!("stand-in: {line}");
        if self.last_line.as_deref() != Some(line.as_str()) {
            log(&line);
            self.last_line = Some(line);
        }
    }
}

/// The Teams status message in Work IQ's answer to the `fetch` of [`PRESENCE`], as plain
/// text ([`plain`]): none when there is none, it is empty or it expired by `now`.
pub(crate) fn current(result: &ToolResult, now: i64) -> Result<Option<String>, Failure> {
    let (answer, _) = result.answer_with_status();
    let entity = answer
        .pointer("/results/0")
        .ok_or(Failure::UnreadablePresence)?;
    let status = number(entity.get("statusCode")).ok_or(Failure::UnreadablePresence)?;
    if status != 200 {
        return Err(Failure::Status(u16::try_from(status).unwrap_or(u16::MAX)));
    }
    let data = entity
        .get("data")
        .filter(|data| data.is_object())
        .ok_or(Failure::UnreadablePresence)?;
    let message = match data.get("statusMessage") {
        None | Some(Value::Null) => return Ok(None),
        Some(message) => message,
    };
    let content = match message.pointer("/message/content") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(content)) => plain(content),
        Some(_) => return Err(Failure::UnreadablePresence),
    };
    let expired = message
        .get("expiryDateTime")
        .and_then(utc_seconds)
        .is_some_and(|at| at <= now);
    Ok((!content.is_empty() && !expired).then_some(content))
}

/// Sets the status message to `wanted` with Work IQ's `do_action`, or clears it when `None`.
async fn send(client: &Client, wanted: Option<&Wanted>) -> Result<(), Failure> {
    let change = action(wanted);
    changes::check(&change).map_err(|_| Failure::Failed)?;
    let context = CallContext::local(Purpose::StandIn);
    let result = client
        .call_tool_in(&context, &change.tool, change.arguments())
        .await
        .map_err(|e| Failure::of(&e))?;
    let (answer, status) = result.answer_with_status();
    let status = status.or_else(|| {
        number(answer.pointer("/results/0/statusCode"))
            .map(|status| u16::try_from(status).unwrap_or(u16::MAX))
    });
    match status {
        Some(status @ 400..) => Err(Failure::Status(status)),
        _ => Ok(()),
    }
}

/// The `do_action` call that sets the status message to `wanted`, or clears it when `None`.
pub(crate) fn action(wanted: Option<&Wanted>) -> Change {
    let content = wanted.map_or("", |wanted| wanted.text.as_str());
    let mut status = json!({ "message": { "content": content, "contentType": "text" } });
    if let Some(expires) = wanted.and_then(|wanted| wanted.expires) {
        status["expiryDateTime"] = json!({ "dateTime": graph_time(expires), "timeZone": "UTC" });
    }
    Change {
        tool: changes::ACTION_TOOL.to_owned(),
        path: SET_STATUS_MESSAGE.to_owned(),
        body: Some(json!({ "statusMessage": status })),
        if_match: None,
    }
}

/// `unix`, in seconds since the Unix epoch, as a Microsoft Graph time in UTC:
/// "2026-12-16T17:00:00.0000000".
fn graph_time(unix: i64) -> String {
    DateTime::from_timestamp(unix, 0)
        .map(|time| time.format("%Y-%m-%dT%H:%M:%S.0000000").to_string())
        .unwrap_or_default()
}

/// `text` as plain text, the way it is compared: without HTML tags, with `&nbsp;`, `&amp;` and
/// quotes decoded and whitespace collapsed. Teams may give the message as HTML.
pub(crate) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}
