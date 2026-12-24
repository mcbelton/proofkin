//! How the Inbox's requests show (#2192): as JSON for the web UI's API, and as text for
//! `proofkin inbox list` and `proofkin inbox show`. Both are for the owner only. So do the
//! handlers' follows (#2188), for the API and `proofkin inbox action follows` (see
//! [`follow_json`] and [`describe_follow`]).
//!
//! What a request holds came from other people: its subjects, texts, senders and places, and
//! the model's triage of them. In JSON the page shows them as text, a request's text through
//! its Markdown renderer, which builds no control from it, and its sender apart from it, with
//! what Proofkin checked of them (see [`standing`]); the lines it shows of them (what it is
//! about, its sender, its places, and its triage's why and what is missing) are cleaned as
//! [`plain`] cleans them, so no invisible or bidirectional character hides in them. On a
//! terminal each is
//! cleaned first (see [`plain`]), so no escape sequence or invisible character reaches it. A
//! link to a request's source shows only when it is an https URL (see [`safe_link`]).

use chrono::{DateTime, TimeZone};
use serde_json::{Value, json};

use super::actions::{FollowStatus, Followed};
use super::{
    Ask, ChannelRef, Grade, InboxRepos, Item, RepoSettings, Request, Source, State, Triage,
    Verdict, WorkItems,
};
use crate::repo_account::RepoAccounts;
use crate::workiq::notice::clean_to;

/// The most characters of a subject, a summary or a name shown on one line.
const LINE_CHARS: usize = 200;
/// The longest link shown.
const MAX_LINK_CHARS: usize = 2000;

/// A state's name, as the API and the CLI show it.
pub fn state_name(state: State) -> &'static str {
    match state {
        State::New => "new",
        State::Waiting => "waiting",
        State::Triaged => "triaged",
        State::Done => "done",
        State::DoneElsewhere => "done_elsewhere",
        State::Ignored => "ignored",
        State::Archived => "archived",
    }
}

/// A verdict's name, as the API and the CLI show it.
pub fn verdict_name(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Act => "act",
        Verdict::Fyi => "fyi",
        Verdict::None => "none",
    }
}

/// `link` if it may be shown as a link to a request's source: an https URL of at most
/// [`MAX_LINK_CHARS`] characters, with no space or control character.
pub fn safe_link(link: &str) -> Option<&str> {
    let https = link
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"));
    let ok = https
        && link.len() > 8
        && link.chars().count() <= MAX_LINK_CHARS
        && !link.chars().any(|c| c.is_whitespace() || c.is_control());
    ok.then_some(link)
}

/// `text` on one line for a terminal: no control or invisible character, at most `max`
/// characters.
pub fn plain(text: &str, max: usize) -> String {
    clean_to(text, max)
}

/// `text` for a terminal, its lines kept: each cleaned as [`plain`] does.
fn plain_lines(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| plain(line, super::MAX_TEXT_CHARS))
        .collect();
    lines.join("\n")
}

/// The order the Inbox lists its states in: what waits for the owner first.
pub fn state_rank(state: State) -> u8 {
    match state {
        State::Waiting => 0,
        State::New => 1,
        State::Triaged => 2,
        State::Done => 3,
        State::DoneElsewhere => 4,
        State::Ignored => 5,
        State::Archived => 6,
    }
}

/// `requests` in state order, newest first within each state. Done uses the time the owner
/// marked the request done; other states use the time it was last asked.
pub fn sorted(requests: &[Request]) -> Vec<&Request> {
    let mut sorted: Vec<&Request> = requests.iter().collect();
    sorted.sort_by_key(|r| {
        let at = match (r.state, r.done_at) {
            (State::Done, Some(at)) => at,
            _ => r.last_asked(),
        };
        (state_rank(r.state), std::cmp::Reverse(at))
    });
    sorted
}

/// How many of `requests` are in each state, by its name, as the panel's head and the Inbox's
/// badge count them: those done here or elsewhere, archived, or snoozed at `now` are left out.
pub fn counts(requests: &[Request], now: u64) -> serde_json::Map<String, Value> {
    [State::Waiting, State::New, State::Triaged, State::Ignored]
        .into_iter()
        .map(|state| {
            let count = requests
                .iter()
                .filter(|r| r.state == state && r.snoozed_at(now).is_none())
                .count();
            (state_name(state).to_owned(), json!(count))
        })
        .collect()
}

/// How many of `requests` each of the Inbox's views lists at `now` (#3523): one per state by
/// its name, including `done`, `done_elsewhere` and `archived`, and `snoozed`. Each request
/// counts in one view only: one snoozed in `snoozed` alone, one archived in `archived` alone. The
/// requests deleted, whose delete can still be undone, are no longer among `requests`, and count
/// in none.
pub fn views(requests: &[Request], now: u64) -> serde_json::Map<String, Value> {
    let states = [
        State::Waiting,
        State::New,
        State::Triaged,
        State::Done,
        State::DoneElsewhere,
        State::Ignored,
        State::Archived,
    ];
    let mut views: Vec<(&str, u64)> = (states.into_iter())
        .map(|state| (state_name(state), 0))
        .chain([("snoozed", 0)])
        .collect();
    for request in requests {
        let view = match request.snoozed_at(now) {
            Some(_) if request.state != State::Archived => "snoozed",
            _ => state_name(request.state),
        };
        if let Some((_, n)) = views.iter_mut().find(|(name, _)| *name == view) {
            *n += 1;
        }
    }
    (views.into_iter())
        .map(|(name, n)| (name.to_owned(), json!(n)))
        .collect()
}

/// The newest item of `request`.
fn newest(request: &Request) -> Option<&Item> {
    request.items.iter().max_by_key(|item| item.at)
}

/// What `request` is about, in a line: its triage's summary, or else its newest item's subject,
/// or else the first line of its text.
pub fn headline(request: &Request) -> String {
    let summary = request
        .triage
        .as_ref()
        .map(|triage| triage.summary.trim())
        .filter(|summary| !summary.is_empty());
    let text = match summary {
        Some(summary) => summary.to_owned(),
        None => newest(request)
            .map(|item| {
                let subject = item.subject.trim();
                if subject.is_empty() {
                    item.text.lines().next().unwrap_or_default().to_owned()
                } else {
                    subject.to_owned()
                }
            })
            .unwrap_or_default(),
    };
    plain(&text, LINE_CHARS)
}

/// Why `request` is the owner's, for its row's reason chip (#2893): how its newest item that
/// says so asks them, directly or as its source says it is about them (a comment on a pull
/// request whose review is asked of them).
pub fn ask(request: &Request) -> Option<Ask> {
    let mut items: Vec<&Item> = request.items.iter().collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.at));
    items
        .into_iter()
        .find_map(|item| item.ask.or(item.standing_ask))
}

/// The link to `request`'s source: its newest place's that may be shown.
pub fn link(request: &Request) -> Option<&str> {
    request
        .places()
        .into_iter()
        .rev()
        .find_map(|place| place.link.and_then(safe_link))
}

/// The owner's grade of `request`'s current triage, if they gave one.
pub fn current_grade(request: &Request) -> Option<&Grade> {
    let triage = request.triage.as_ref()?;
    request
        .grades
        .iter()
        .find(|grade| grade.revision == triage.revision)
}

fn ms(secs: u64) -> u64 {
    secs.saturating_mul(1000)
}

/// `secs` since the Unix epoch in RFC 3339, in UTC: `2026-12-15T09:00:00Z`.
fn rfc3339(secs: u64) -> Option<String> {
    let time = DateTime::from_timestamp(i64::try_from(secs).ok()?, 0)?;
    Some(time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn grade_json(grade: &Grade) -> Value {
    json!({
        "at_ms": ms(grade.at),
        "revision": grade.revision,
        "verdict": verdict_name(grade.verdict),
        "kind": grade.kind,
        "repo": grade.repo,
        "kind_right": grade.kind_right,
        "repo_right": grade.repo_right,
        "right_kind": grade.right_kind,
    })
}

fn triage_json(triage: &Triage, request: &Request) -> Value {
    let missing: Vec<String> = triage
        .missing
        .iter()
        .map(|missing| plain(missing, LINE_CHARS))
        .collect();
    json!({
        "verdict": verdict_name(triage.verdict),
        "kind": triage.kind,
        "repo": triage.repo,
        "missing": missing,
        "confidence": triage.confidence,
        "summary": triage.summary,
        "why": plain(&triage.why, super::MAX_TEXT_CHARS),
        "at_ms": ms(triage.at),
        "model": triage.model,
        "by": if triage.model.is_some() { "model" } else { "rules" },
        "current": triage.revision == request.revision,
    })
}

fn item_json(item: &Item) -> Value {
    json!({
        "source": item.source,
        "source_name": item.source.name(),
        "id": item.id,
        "at_ms": ms(item.at),
        "sender": { "id": item.sender.id, "name": item.sender.name },
        "where": item.place_shown(),
        "link": item.link.as_deref().and_then(safe_link),
        "subject": item.subject,
        "text": item.text,
        "cc_only": item.cc_only,
        "answered": item.answered,
    })
}

/// What Proofkin checked of who sent `item` when its source read it, as the page shows it by
/// the sender's name (#2624): `tenant`, a person of the owner's Microsoft 365 tenant (the Teams
/// source counts no one else); `organization`, mail from an address in `domain`, the owner's
/// organization's (see [`super::sources::mail::domain`]), checked again here, so mail that came
/// any other way, or from a domain the owner's account is no longer in, never shows as the
/// organization's; or `unchecked`: a host's notification mail, any other mail, or an Azure Boards
/// work item or pull request, whose sender's standing no source checks.
pub fn standing(item: &Item, domain: Option<&str>) -> &'static str {
    use super::sources::mail::{in_organization, notification};
    match item.source {
        Source::Teams => "tenant",
        Source::Mail
            if !notification(&item.sender.id) && in_organization(&item.sender.id, domain) =>
        {
            "organization"
        }
        _ => "unchecked",
    }
}

/// `request` as the API answers it: where each was asked, with the link there, its triage and
/// why, its state and the owner's grades; who sent its newest item (`from`, cleaned as
/// [`plain`] does), what Proofkin checked of them (`standing`, see [`standing`], mail by the
/// owner's organization's `domain`), its text, why it is the owner's (`ask`, see [`ask`]), and
/// its snooze while it holds (`snoozed`, see [`super::Snooze`]). With `full`, its items too.
pub fn request_json(request: &Request, full: bool, domain: Option<&str>) -> Value {
    request_json_at(request, full, domain, crate::runs::unix_now())
}

pub(crate) fn request_json_at(
    request: &Request,
    full: bool,
    domain: Option<&str>,
    now: u64,
) -> Value {
    let places: Vec<Value> = request
        .places()
        .iter()
        .map(|place| {
            json!({
                "source": place.source,
                "source_name": place.source.name(),
                "where": plain(&place.shown(), LINE_CHARS),
                "link": place.link.and_then(safe_link),
                "at_ms": ms(place.at),
            })
        })
        .collect();
    let refs: Vec<String> = request.refs().iter().map(|r| r.to_string()).collect();
    let mut value = json!({
        "id": request.id,
        "state": state_name(request.state),
        "revision": request.revision,
        "asked_ms": ms(request.last_asked()),
        "headline": headline(request),
        "from": newest(request)
            .map(|item| plain(&item.sender.name, LINE_CHARS))
            .filter(|name| !name.is_empty()),
        "standing": newest(request).map(|item| standing(item, domain)),
        "text": newest(request).map(|item| item.text.as_str()),
        "ask": ask(request),
        "item_count": request.items.len(),
        "places": places,
        "link": link(request),
        "refs": refs,
        "account": request.account().map(|connected| connected.repo.to_string()),
        "triage": request.triage.as_ref().map(|triage| triage_json(triage, request)),
        "graded": current_grade(request).map(grade_json),
        "grades": request.grades.iter().map(grade_json).collect::<Vec<_>>(),
        "held": request.held.as_ref().map(|held| json!({
            "handler": held.handler,
            "at_ms": ms(held.at),
            "why": held.why,
        })),
        "back": request.back.as_ref().map(|back| json!({
            "by": back.by,
            "kind": back.kind,
            "at_ms": ms(back.at),
        })),
        "done_at": request.done_at.and_then(rfc3339),
        "done_by": request.done_by,
        "prior_state": request.prior_state.map(state_name),
        "done_elsewhere": request.done_elsewhere.as_ref().map(|done| json!({
            "reason": done.reason.name(),
            "ref": done.what,
            "at": rfc3339(done.at),
        })),
        "context": request.context,
        "snoozed": request.snoozed_at(now).map(|snooze| json!({
            "until_ms": snooze.until.map(ms),
            "at_ms": ms(snooze.at),
        })),
    });
    if full {
        value["items"] = request.items.iter().map(item_json).collect();
    }
    value
}

/// Each connected repository's Inbox settings, as the API and `proofkin inbox repo list
/// --json` answer them: those it has, or else the defaults (off), then the settings of
/// repositories no longer connected. `work_items` is what the owner set, `uses` the work items
/// it uses.
pub fn repos_json(settings: &InboxRepos, accounts: &RepoAccounts) -> Value {
    let mut shown: Vec<RepoSettings> = accounts
        .accounts
        .iter()
        .map(|connected| {
            settings
                .get(&connected.repo)
                .cloned()
                .unwrap_or_else(|| RepoSettings::new(connected.repo.clone()))
        })
        .collect();
    for kept in &settings.repos {
        if accounts.get(&kept.repo).is_none() {
            shown.push(kept.clone());
        }
    }
    let repos: Vec<Value> = shown
        .iter()
        .map(|repo| {
            let mut value = serde_json::to_value(repo).unwrap_or(Value::Null);
            value["name"] = json!(repo.repo.to_string());
            value["connected"] = json!(accounts.get(&repo.repo).is_some());
            value["work_items"] = json!(repo.work_items);
            value["uses"] = repo.work_items().map(|w| json!(w)).unwrap_or(Value::Null);
            value["channels"] = json!(repo.channels);
            value["keywords"] = json!(repo.keywords);
            value["description"] = json!(repo.description);
            value
        })
        .collect();
    json!(repos)
}

/// `repo`'s Inbox settings in a line, as `proofkin inbox repo` shows them.
pub fn describe_repo(repo: &RepoSettings, connected: bool) -> String {
    let mut parts = vec![if repo.on { "on" } else { "off" }.to_owned()];
    if !connected {
        parts.push("not connected any more".to_owned());
    }
    if repo.work {
        parts.push("a work repository".to_owned());
    }
    if !repo.description.is_empty() {
        parts.push(format!("\"{}\"", plain(&repo.description, LINE_CHARS)));
    }
    let set = if repo.work_items.is_some() {
        ""
    } else {
        " (its own)"
    };
    match repo.work_items() {
        Ok(WorkItems::AzureBoards {
            organization,
            project,
            area_paths,
        }) => {
            let mut text = format!("work items: Azure Boards {organization}/{project}{set}");
            if !area_paths.is_empty() {
                text.push_str(&format!(", area paths {}", area_paths.join(", ")));
            }
            parts.push(text);
        }
        Ok(WorkItems::Github { repo }) => parts.push(format!("work items: issues of {repo}{set}")),
        Err(e) => parts.push(format!("work items: {e:#}")),
    }
    if !repo.channels.is_empty() {
        let channels: Vec<String> = repo.channels.iter().map(ChannelRef::describe).collect();
        parts.push(format!("Teams channels: {}", channels.join(", ")));
    }
    if !repo.keywords.is_empty() {
        parts.push(format!("keywords: {}", repo.keywords.join(", ")));
    }
    format!("{}: {}", repo.repo, parts.join("; "))
}

/// `at`, in seconds since the Unix epoch, as a local time in `tz`.
fn when<Tz: TimeZone>(at: u64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(time) = i64::try_from(at)
        .ok()
        .and_then(|at| DateTime::from_timestamp(at, 0))
    else {
        return "?".to_owned();
    };
    time.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string()
}

/// `follow` as the web UI's API and `proofkin inbox action follows list --json` answer it: as
/// kept, with what it follows, until when and where it stands in words, and its times in
/// milliseconds since the Unix epoch.
pub fn follow_json(follow: &Followed) -> Value {
    let mut value = serde_json::to_value(follow).unwrap_or(Value::Null);
    let ms = |secs: u64| json!(secs.saturating_mul(1000));
    value["what"] = json!(follow.thing.describe());
    value["until_shown"] = json!(follow.until.describe());
    value["shown"] = json!(follow.describe());
    value["looks_instead"] = json!(follow.looks_instead());
    value["started_ms"] = ms(follow.started);
    value["deadline_ms"] = ms(follow.deadline);
    value["next_ms"] = follow.next.map_or(Value::Null, ms);
    value["looked_ms"] = follow.looked.map_or(Value::Null, ms);
    value["ended_ms"] = follow.ended.map_or(Value::Null, ms);
    value
}

/// `follow` as `proofkin inbox action follows list` shows it at `now`, in seconds since the
/// Unix epoch, its times local in `tz`: its ID, its handler, what it follows and until when;
/// where it stands, with its runs and looks, why it ended or waits, and what showed it was
/// done; then while it follows, when it looks next and its deadline, and its failed looks; or
/// when it ended, and its note to the people it was acting with.
pub fn describe_follow<Tz: TimeZone>(follow: &Followed, now: u64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let counted = |n: u32, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let mut text = format!(
        "{}  {} follows {} until {}\n",
        plain(&follow.id, 20),
        plain(&follow.handler, 60),
        plain(&follow.thing.describe(), LINE_CHARS),
        plain(&follow.until.describe(), LINE_CHARS)
    );
    let mut state = format!(
        "{}: {} of {}, {}",
        follow.status.name(),
        follow.runs,
        counted(follow.max_runs, "run"),
        counted(follow.looks, "look")
    );
    if !follow.why.is_empty() {
        state.push_str(&format!("; {}", plain(&follow.why, LINE_CHARS)));
    }
    if let Some(evidence) = &follow.evidence {
        state.push_str(&format!(" ({})", plain(evidence, LINE_CHARS)));
    }
    let mut rows = vec![("state", state)];
    if follow.status == FollowStatus::Following {
        let listening = follow.listening.as_ref().is_some_and(|l| l.on);
        let next = match (follow.paused, follow.next) {
            (Some(paused), _) if now < paused => when(paused, tz),
            _ if follow.seen.is_none() || follow.woken.is_some() => {
                "at the agent's next look".to_owned()
            }
            _ if listening => "when its pull request's events come: it listens to them".to_owned(),
            (_, Some(next)) => when(next, tz),
            (_, None) => "at the agent's next look".to_owned(),
        };
        rows.push(("next look", next));
        if let Some(instead) = follow.looks_instead() {
            rows.push(("listening", plain(&instead, super::MAX_TEXT_CHARS)));
        }
        rows.push(("deadline", when(follow.deadline, tz)));
        if follow.failures > 0 {
            let missed = follow.missed.as_deref().unwrap_or_default();
            rows.push((
                "failed",
                format!(
                    "its last {} in a row: {}",
                    counted(follow.failures, "look"),
                    plain(missed, LINE_CHARS)
                ),
            ));
        }
    } else {
        if let Some(ended) = follow.ended {
            rows.push(("ended", when(ended, tz)));
        }
        if let Some(note) = &follow.note {
            rows.push(("note", plain(note, LINE_CHARS)));
        }
    }
    for (name, value) in rows {
        text.push_str(&format!("  {name:<10} {value}\n"));
    }
    text
}

/// What triage said, in a few words: `act review in github.com/x/y`, `fyi`, `not triaged`.
fn verdict_words(request: &Request) -> String {
    let Some(triage) = &request.triage else {
        return "not triaged".to_owned();
    };
    let mut words = verdict_name(triage.verdict).to_owned();
    if let Some(kind) = &triage.kind {
        words.push(' ');
        words.push_str(&plain(kind, 60));
    }
    if let Some(repo) = &triage.repo {
        words.push_str(" in ");
        words.push_str(&plain(repo, 120));
    }
    words
}

/// Where `request` was last asked: `Teams: your chat with Ana`.
fn last_place(request: &Request) -> String {
    match request.places().into_iter().max_by_key(|place| place.at) {
        Some(place) => format!("{}: {}", place.source.name(), plain(&place.shown(), 80)),
        None => String::new(),
    }
}

fn done_words<Tz: TimeZone>(request: &Request, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    match (&request.done_by, request.done_at) {
        (Some(by), Some(at)) => format!("done by {} at {}", plain(by, LINE_CHARS), when(at, tz)),
        _ => "done".to_owned(),
    }
}

/// `request` on one line, as `proofkin inbox list` shows it: its ID, state, what triage said,
/// when and where it was last asked, and what it is about.
pub fn line<Tz: TimeZone>(request: &Request, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let state = match request.state {
        State::Done => done_words(request, tz),
        state => state_name(state).to_owned(),
    };
    format!(
        "{}  {:<8} {:<10} {}  {}  {}",
        request.id,
        state,
        verdict_words(request),
        when(request.last_asked(), tz),
        last_place(request),
        headline(request),
    )
}

/// `request` in full, as `proofkin inbox show` shows it: its state, each place it was asked
/// with its link, what it is about, its triage and why, the owner's grade, and its items.
pub fn describe<Tz: TimeZone>(request: &Request, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let state = match request.state {
        State::New if request.triage.is_none() => "new, not triaged yet",
        State::New => "new, to be triaged again",
        State::Waiting => "waiting for you",
        State::Triaged => "triaged, nothing waits",
        State::Done => &done_words(request, tz),
        State::DoneElsewhere => "done elsewhere",
        State::Ignored => "ignored",
        State::Archived => "archived",
    };
    let mut text = format!(
        "request {}: {state} (revision {})\n",
        request.id, request.revision
    );
    if let Some(done) = request
        .done_elsewhere
        .as_ref()
        .filter(|_| request.state == State::DoneElsewhere)
    {
        text.push_str(&format!(
            "done elsewhere: {} {} {}; bring it back with proofkin inbox unignore {}\n",
            plain(&done.what, LINE_CHARS),
            done.reason.words(),
            when(done.at, tz),
            request.id
        ));
    }
    if let Some(held) = &request.held {
        text.push_str(&format!(
            "handed over to you {} by the handler {}: {}; triage it again to give it back to the \
             handlers\n",
            when(held.at, tz),
            plain(&held.handler, 60),
            plain(&held.why, LINE_CHARS)
        ));
    }
    if let Some(back) = &request.back {
        text.push_str(&format!(
            "back: {} asked you again {}, {}; ignore it again to put it away\n",
            plain(&back.by, 60),
            when(back.at, tz),
            back.kind.words()
        ));
    }
    text.push_str("asked:\n");
    for place in request.places() {
        text.push_str(&format!(
            "  {}  {} in {}",
            when(place.at, tz),
            place.source.name(),
            plain(&place.shown(), LINE_CHARS)
        ));
        if let Some(link) = place.link.and_then(safe_link) {
            text.push_str(&format!("  {link}"));
        }
        text.push('\n');
    }
    let refs = request.refs();
    if !refs.is_empty() {
        let refs: Vec<String> = refs.iter().map(|r| plain(&r.to_string(), 120)).collect();
        text.push_str(&format!("about: {}\n", refs.join(", ")));
    }
    match &request.triage {
        None => text.push_str("triage: not yet\n"),
        Some(triage) => {
            let by = match &triage.model {
                Some(model) => format!("by {}", plain(model, 80)),
                None => "by Proofkin's rules".to_owned(),
            };
            let stale = if triage.revision == request.revision {
                ""
            } else {
                ", of an earlier revision"
            };
            text.push_str(&format!(
                "triage: {}, {}% sure ({by}, {}{stale})\n",
                verdict_words(request),
                triage.confidence,
                when(triage.at, tz)
            ));
            if !triage.summary.trim().is_empty() {
                text.push_str(&format!(
                    "  summary: {}\n",
                    plain(&triage.summary, super::MAX_TEXT_CHARS)
                ));
            }
            if !triage.why.trim().is_empty() {
                text.push_str(&format!(
                    "  why: {}\n",
                    plain(&triage.why, super::MAX_TEXT_CHARS)
                ));
            }
            for missing in &triage.missing {
                text.push_str(&format!("  missing: {}\n", plain(missing, LINE_CHARS)));
            }
            match current_grade(request) {
                Some(grade) => text.push_str(&format!(
                    "  your grade: kind {}, repository {}\n",
                    if grade.kind_right { "right" } else { "wrong" },
                    if grade.repo_right { "right" } else { "wrong" },
                )),
                None => text.push_str("  your grade: not yet\n"),
            }
        }
    }
    text.push_str("items:\n");
    for item in &request.items {
        let source = match item.source {
            Source::Mail if item.cc_only => "mail (you on Cc)",
            source => source.name(),
        };
        text.push_str(&format!(
            "  {}  {source} from {} <{}> in {}{}\n",
            when(item.at, tz),
            plain(&item.sender.name, LINE_CHARS),
            plain(&item.sender.id, LINE_CHARS),
            plain(&item.place_shown(), LINE_CHARS),
            if item.answered {
                ", you answered it"
            } else {
                ""
            },
        ));
        if !item.subject.trim().is_empty() {
            text.push_str(&format!("    {}\n", plain(&item.subject, LINE_CHARS)));
        }
        for line in plain_lines(&item.text).lines() {
            text.push_str(&format!("    | {line}\n"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::Arrived;
    use crate::inbox::Requests;
    use crate::inbox::Sender;

    fn item(source: Source, id: &str, name: &str, at: u64, text: &str) -> Item {
        let arrived = Arrived {
            id: format!("m-{at}"),
            at,
            sender: Sender {
                id: id.to_owned(),
                name: name.to_owned(),
            },
            place: "Inbox".to_owned(),
            text: text.to_owned(),
            ..Arrived::default()
        };
        Item::keep(source, arrived, at)
    }

    // Built through `Requests::add`, so it holds whatever fields a request has.
    fn request_of(item: Item) -> Request {
        let mut requests = Requests::default();
        requests.add(item);
        requests.requests.remove(0)
    }

    /// The origin the page shows by a request's text (#2624) says what its source checked of
    /// the sender: Teams counts only the owner's tenant, mail only an address in the owner's
    /// organization's domain or its subdomains, checked again as it shows (not a host's
    /// notification mail, whose sender says nothing of who acted, nor mail from elsewhere, nor
    /// any mail when the domain isn't known), and no source checks a GitHub notification's or
    /// an Azure Boards item's sender. The request sends its newest item's sender, with no
    /// invisible or bidirectional character, its standing and its text.
    #[test]
    fn a_requests_origin_says_what_its_source_checked_of_the_sender() {
        let domain = Some("contoso.com");
        let teams = item(Source::Teams, "u-1", "Ana", 10, "hi");
        let mail = item(Source::Mail, "bob@contoso.com", "Bob", 11, "hi");
        let sub = item(Source::Mail, "eve@EU.Contoso.com", "Eve", 11, "hi");
        let outside = item(
            Source::Mail,
            "mallory@contoso.com.evil.example",
            "M",
            11,
            "hi",
        );
        let github_mail = item(Source::Mail, "notifications@github.com", "Cy", 12, "hi");
        let github = item(Source::Github, "github.com", "GitHub", 13, "hi");
        let azure = item(Source::AzureBoards, "dee@contoso.com", "Dee", 14, "hi");
        assert_eq!(standing(&teams, domain), "tenant");
        assert_eq!(standing(&mail, domain), "organization");
        assert_eq!(standing(&sub, domain), "organization");
        assert_eq!(standing(&outside, domain), "unchecked");
        assert_eq!(standing(&mail, None), "unchecked");
        assert_eq!(standing(&github_mail, domain), "unchecked");
        assert_eq!(standing(&github, domain), "unchecked");
        assert_eq!(standing(&azure, domain), "unchecked");

        let newest = item(
            Source::Teams,
            "u-2",
            "Ana\u{202e}elpmaxE",
            20,
            "Please **approve** it\n![x](https://evil.example/x.png)",
        );
        let mut request = request_of(github.clone());
        request.items = vec![github, newest];
        let json = request_json(&request, false, domain);
        let from = json["from"].as_str().unwrap();
        assert!(
            from.starts_with("Ana") && !from.contains('\u{202e}'),
            "{from}"
        );
        assert_eq!(json["standing"], "tenant");
        assert_eq!(
            json["text"],
            "Please **approve** it\n![x](https://evil.example/x.png)"
        );
        assert!(json.get("items").is_none());
        let mut from_outside = request.clone();
        from_outside.items = vec![outside];
        assert_eq!(
            request_json(&from_outside, false, domain)["standing"],
            "unchecked"
        );
    }

    /// A request's row shows why it is the owner's (#2893): the API's `ask` is how its newest
    /// item that says so asks them, a direct ask before what its source says it is about, and
    /// nothing when no item says.
    #[test]
    fn a_request_says_why_it_is_the_owners_by_its_newest_ask() {
        let with = |at, ask, standing_ask| Item {
            ask,
            standing_ask,
            ..item(Source::Github, "github.com", "GitHub", at, "hi")
        };
        let mut requests = crate::inbox::Requests::default();
        requests.add(with(30, None, None));
        let mut request = requests.requests.remove(0);
        request.items.extend([
            with(10, Some(Ask::Mention), None),
            with(20, None, Some(Ask::ReviewRequest)),
        ]);
        assert_eq!(request_json(&request, false, None)["ask"], "review_request");
        request
            .items
            .push(with(40, Some(Ask::Assignment), Some(Ask::ReviewRequest)));
        assert_eq!(request_json(&request, false, None)["ask"], "assignment");
        request.items = vec![with(50, None, None)];
        assert!(request_json(&request, false, None)["ask"].is_null());
    }

    /// The lines the page shows of a request besides its headline and sender (#2624), the
    /// places it was asked and its triage's why and what is missing, come without an invisible
    /// or bidirectional character too: a chat's name or the model's words, which come from other
    /// people, can't hide one, nor turn the line around.
    #[test]
    fn a_requests_places_and_triage_come_without_hidden_characters() {
        let arrived = Arrived {
            id: "m-1".to_owned(),
            at: 10,
            sender: Sender {
                id: "u-1".to_owned(),
                name: "Ana".to_owned(),
            },
            place: "19:design@thread.v2".to_owned(),
            place_name: Some("Design\u{202e}ngised\u{200b}".to_owned()),
            text: "hi".to_owned(),
            ..Arrived::default()
        };
        let mut request = request_of(Item::keep(Source::Teams, arrived, 10));
        request.state = State::Waiting;
        request.revision = 1;
        request.triage = Some(Triage {
            verdict: Verdict::Act,
            kind: None,
            repo: None,
            missing: vec!["which\u{2066} branch".to_owned()],
            confidence: 70,
            summary: "A review".to_owned(),
            why: "Ana asks\u{200f} for a review".to_owned(),
            at: 10,
            model: None,
            revision: 1,
        });
        let json = request_json(&request, false, None);
        let shown = [
            json["places"][0]["where"].as_str().unwrap(),
            json["triage"]["why"].as_str().unwrap(),
            json["triage"]["missing"][0].as_str().unwrap(),
        ];
        let hidden = ['\u{202e}', '\u{200b}', '\u{2066}', '\u{200f}'];
        for line in shown {
            assert!(!line.contains(hidden), "{line:?}");
        }
        assert!(shown[0].starts_with("Design "), "{shown:?}");
        assert!(shown[1].starts_with("Ana asks "), "{shown:?}");
        assert!(shown[2].starts_with("which "), "{shown:?}");
    }
}
