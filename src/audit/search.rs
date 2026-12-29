//! Finding entries in the audit log (#2499), as `GET /api/audit` does: by words, by kind, by
//! who did it and where it came from, and by time, a page at a time, newest first.
//!
//! A page is read from the end of the log backwards, a chunk at a time, keeping only the
//! entries it shows: never the whole file. Its cursor is where in the log its oldest entry
//! starts, not a time: the log is in the order entries were written, and a task's entry is
//! written when the task ends, with the time it arrived, so times go back and forth in it. The
//! log is only ever appended to, so a place in it stays the same entry.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use chrono::{DateTime, Utc};

use super::{AuditRecord, ConversationEvent, ConversationWhy, PauseEvent, PlanActionFrom};
use crate::list_query;

/// The kinds of entries the log has, as `kind` names them. `merge` is the boss merging a plan's
/// pull request for its owner, which the log keeps with peers' tasks.
pub const KINDS: &[(&str, Kind)] = &[
    ("task", Kind::Task),
    ("merge", Kind::Merge),
    ("pause", Kind::Pause),
    ("control", Kind::Control),
    ("stand_in", Kind::StandIn),
    ("merge_hold", Kind::MergeHold),
    ("limits", Kind::Limits),
    ("peer_review", Kind::PeerReview),
    ("peer_approval", Kind::PeerApproval),
    ("peer_account", Kind::PeerAccount),
    ("knowledge_share", Kind::KnowledgeShare),
    ("conversation", Kind::Conversation),
    ("chat_memory", Kind::ChatMemory),
    ("chat_action", Kind::ChatAction),
    ("chat_tool_action", Kind::ChatToolAction),
    ("plan_priority", Kind::PlanPriority),
    ("plan_wait", Kind::PlanWait),
    ("plan_pause", Kind::PlanPause),
    ("peer_name", Kind::PeerName),
    ("fix_main", Kind::FixMain),
    ("owner_merge", Kind::OwnerMerge),
    ("inbox_call", Kind::InboxCall),
    ("inbox_run", Kind::InboxRun),
    ("inbox_act", Kind::InboxAct),
    ("inbox_delete", Kind::InboxDelete),
    ("inbox_done", Kind::InboxDone),
    ("branch_removed", Kind::BranchRemoved),
    ("worker_edit", Kind::WorkerEdit),
];

/// What an entry is about (see [`KINDS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Task,
    Merge,
    Pause,
    Control,
    StandIn,
    MergeHold,
    Limits,
    PeerReview,
    PeerApproval,
    PeerAccount,
    KnowledgeShare,
    Conversation,
    ChatMemory,
    ChatAction,
    ChatToolAction,
    PlanPriority,
    PlanWait,
    PlanPause,
    PeerName,
    FixMain,
    OwnerMerge,
    InboxCall,
    InboxRun,
    InboxAct,
    InboxDelete,
    InboxDone,
    BranchRemoved,
    WorkerEdit,
}

impl Kind {
    /// Its name, as `kind` takes it.
    pub fn name(self) -> &'static str {
        KINDS
            .iter()
            .find(|(_, kind)| *kind == self)
            .map_or("task", |(name, _)| name)
    }
}

/// Who did what an entry says, as `by` names them.
pub const BY: &[(&str, By)] = &[
    ("you", By::You),
    ("lead", By::Lead),
    ("boss", By::Boss),
    ("peer", By::Peer),
    ("token", By::Token),
];

/// Who did what an entry says: the owner, a lead session, the boss on its own (this agent: its
/// plans, its stand-in, its Inbox, Fix main first) or a peer (a task it asked for, a boss
/// controlling this agent, a pull request it asked to review or approve, its account).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    You,
    Lead,
    Boss,
    Peer,
    /// A link token without a known user.
    Token,
}

/// Where what an entry says came from, as `from` names them.
pub const FROM: &[(&str, Source)] = &[
    ("web_ui", Source::WebUi),
    ("cli", Source::Cli),
    ("lead", Source::Lead),
    ("schedule", Source::Schedule),
    ("api", Source::Api),
    ("idea", Source::Idea),
];

/// Where what an entry says came from, when the log knows: the web UI (its Chat, Inbox and
/// settings among it), the command line, a lead session's tools, an Idea that took its plan
/// along, or the boss's own timed work (the Inbox's looks and the changes its handlers make on
/// their own, Fix main first's watch, chat conversations' retention). An entry the log doesn't
/// know the source of has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    WebUi,
    Cli,
    Lead,
    Schedule,
    Api,
    Idea,
}

impl From<super::InboxFrom> for Source {
    fn from(from: super::InboxFrom) -> Self {
        match from {
            super::InboxFrom::WebUi => Self::WebUi,
            super::InboxFrom::CommandLine => Self::Cli,
        }
    }
}

impl From<PlanActionFrom> for Source {
    fn from(from: PlanActionFrom) -> Self {
        match from {
            PlanActionFrom::WebUi => Self::WebUi,
            PlanActionFrom::CommandLine => Self::Cli,
            PlanActionFrom::Lead => Self::Lead,
            PlanActionFrom::Api => Self::Api,
            PlanActionFrom::Idea => Self::Idea,
        }
    }
}

/// Who `by` is, as a plan's pause or a change to its waits names them, asked from `from`: none
/// for a pause kept from before that was recorded (#4359).
fn paused_by(by: &str, from: Option<PlanActionFrom>) -> By {
    match by {
        "you" => By::You,
        "a token" => By::Token,
        _ if from == Some(PlanActionFrom::Lead) || by.starts_with("lead session ") => By::Lead,
        _ => By::Peer,
    }
}

impl AuditRecord {
    /// When it happened, in Unix milliseconds.
    pub fn ts_ms(&self) -> u64 {
        match self {
            Self::Task(r) => r.ts_ms,
            Self::Pause(r) => r.ts_ms,
            Self::Control(r) => r.ts_ms,
            Self::StandIn(r) => r.ts_ms,
            Self::MergeHold(r) => r.ts_ms,
            Self::Limits(r) => r.ts_ms,
            Self::PeerReview(r) => r.ts_ms,
            Self::PeerApproval(r) => r.ts_ms,
            Self::PeerAccount(r) => r.ts_ms,
            Self::KnowledgeShare(r) => r.ts_ms,
            Self::Conversation(r) => r.ts_ms,
            Self::ChatAction(r) => r.ts_ms,
            Self::PlanPriority(r) => r.ts_ms,
            Self::PlanWait(r) => r.ts_ms,
            Self::PlanPause(r) => r.ts_ms,
            Self::ChatToolAction(r) => r.ts_ms,
            Self::PeerName(r) => r.ts_ms,
            Self::FixMain(r) => r.ts_ms,
            Self::OwnerMerge(r) => r.ts_ms,
            Self::InboxCall(r) => r.ts_ms,
            Self::ChatMemory(r) => r.ts_ms,
            Self::InboxRun(r) => r.ts_ms,
            Self::InboxAct(r) => r.ts_ms,
            Self::InboxDelete(r) => r.ts_ms,
            Self::InboxDone(r) => r.ts_ms,
            Self::BranchRemoved(r) => r.ts_ms,
            Self::WorkerEdit(r) => r.ts_ms,
        }
    }

    /// What it is about.
    pub fn kind(&self) -> Kind {
        match self {
            Self::Task(r) if r.is_automatic_merge() => Kind::Merge,
            Self::Task(_) => Kind::Task,
            Self::Pause(_) => Kind::Pause,
            Self::Control(_) => Kind::Control,
            Self::StandIn(_) => Kind::StandIn,
            Self::MergeHold(_) => Kind::MergeHold,
            Self::Limits(_) => Kind::Limits,
            Self::PeerReview(_) => Kind::PeerReview,
            Self::PeerApproval(_) => Kind::PeerApproval,
            Self::PeerAccount(_) => Kind::PeerAccount,
            Self::KnowledgeShare(_) => Kind::KnowledgeShare,
            Self::Conversation(_) => Kind::Conversation,
            Self::ChatAction(_) => Kind::ChatAction,
            Self::PlanPriority(_) => Kind::PlanPriority,
            Self::PlanWait(_) => Kind::PlanWait,
            Self::PlanPause(_) => Kind::PlanPause,
            Self::ChatToolAction(_) => Kind::ChatToolAction,
            Self::PeerName(_) => Kind::PeerName,
            Self::FixMain(_) => Kind::FixMain,
            Self::OwnerMerge(_) => Kind::OwnerMerge,
            Self::InboxCall(_) => Kind::InboxCall,
            Self::ChatMemory(_) => Kind::ChatMemory,
            Self::InboxRun(_) => Kind::InboxRun,
            Self::InboxAct(_) => Kind::InboxAct,
            Self::InboxDelete(_) => Kind::InboxDelete,
            Self::InboxDone(_) => Kind::InboxDone,
            Self::BranchRemoved(_) => Kind::BranchRemoved,
            Self::WorkerEdit(_) => Kind::WorkerEdit,
        }
    }

    /// Who did it (see [`By`]).
    pub fn by(&self) -> By {
        use super::FixMainEvent;
        use crate::inbox::actions::{Policy, Status};
        match self {
            Self::Task(r) if r.is_automatic_merge() => By::Boss,
            Self::Task(_) | Self::Control(_) => By::Peer,
            Self::PeerReview(_) | Self::PeerApproval(_) | Self::PeerAccount(_) => By::Peer,
            Self::Limits(r) if r.requester.is_some() => By::Peer,
            Self::Pause(_) | Self::Limits(_) | Self::PeerName(_) => By::You,
            Self::InboxDelete(_) | Self::InboxDone(_) | Self::WorkerEdit(_) => By::You,
            Self::ChatAction(_) | Self::ChatToolAction(_) | Self::ChatMemory(_) => By::You,
            Self::StandIn(_) | Self::InboxCall(_) | Self::InboxRun(_) => By::Boss,
            Self::BranchRemoved(_) => By::Boss,
            // A step's pause, carried over by a resume of its run (#2454).
            Self::MergeHold(r) if r.merge_hold == super::MergeHoldEvent::StepHold => {
                paused_by(&r.by, r.from)
            }
            Self::MergeHold(r) => match r.from {
                Some(PlanActionFrom::Lead) => By::Lead,
                // The plan's own merge=hold.
                None => By::Boss,
                Some(_) if r.by == "boss" => By::Boss,
                Some(_) => By::You,
            },
            Self::KnowledgeShare(r) if r.approved_by.as_deref() == Some("you") => By::You,
            Self::KnowledgeShare(_) => By::Boss,
            Self::Conversation(r) => match (r.conversation, r.why) {
                (ConversationEvent::Purged, _) | (_, Some(ConversationWhy::Retention)) => By::Boss,
                _ => By::You,
            },
            Self::PlanPriority(r) if r.by == "you" => By::You,
            Self::PlanPriority(_) => By::Boss,
            Self::PlanWait(super::PlanWaitRecord { by, from, .. })
            | Self::PlanPause(super::PlanPauseRecord { by, from, .. }) => {
                paused_by(by, Some(*from))
            }
            Self::FixMain(r) => match r.fix_main {
                FixMainEvent::RevertApproved
                | FixMainEvent::RevertDeclined
                | FixMainEvent::MergeAnyway => By::You,
                _ => By::Boss,
            },
            Self::InboxAct(r) if r.status == Status::Undone => By::You,
            Self::InboxAct(r) if r.policy == Policy::Auto => By::Boss,
            Self::InboxAct(_) => By::You,
            Self::OwnerMerge(r) => match r.owner_merge {
                super::OwnerMergeEvent::Approved => By::You,
                super::OwnerMergeEvent::Dropped => By::Boss,
            },
        }
    }

    /// Where it came from, when the log knows (see [`Source`]).
    pub fn source(&self) -> Option<Source> {
        match self {
            Self::MergeHold(r) => match r.from? {
                PlanActionFrom::Api => None,
                from => Some(from.into()),
            },
            Self::PlanWait(r) => Some(r.from.into()),
            Self::PlanPause(r) => Some(r.from.into()),
            Self::ChatAction(_) | Self::ChatToolAction(_) | Self::ChatMemory(_) => {
                Some(Source::WebUi)
            }
            Self::PeerName(_) | Self::WorkerEdit(_) => Some(Source::WebUi),
            Self::InboxDelete(r) => Some(r.from.into()),
            Self::InboxDone(r) => Some(r.from.into()),
            Self::Conversation(_) | Self::PlanPriority(_) | Self::InboxAct(_) => {
                Some(match self.by() {
                    By::Boss => Source::Schedule,
                    _ => Source::WebUi,
                })
            }
            Self::FixMain(_) if self.by() == By::Boss => Some(Source::Schedule),
            Self::InboxCall(_) | Self::InboxRun(_) => Some(Source::Schedule),
            _ => None,
        }
    }

    /// It in words, as the web UI's audit log and `proofkin audit` say it.
    pub fn words(&self) -> String {
        match self {
            Self::Task(r) if r.is_automatic_merge() => r
                .origin
                .clone()
                .unwrap_or_else(|| "The boss merged a pull request.".to_owned()),
            Self::Task(r) => {
                let part = r
                    .origin
                    .as_deref()
                    .map_or_else(String::new, |origin| format!(", part of {origin}"));
                format!("Task {} from {}{part}", r.task_id, r.peer)
            }
            Self::Pause(r) => match r.event {
                PauseEvent::Pause => "Paused by its owner".to_owned(),
                PauseEvent::Resume => "Resumed by its owner".to_owned(),
            },
            Self::Control(r) => {
                let text = crate::agent::describe_control_status("This agent", r.state, &r.status);
                let origin = r
                    .origin
                    .as_ref()
                    .map_or_else(String::new, |origin| format!(" ({origin})"));
                format!("{} asked: {text}{origin}", r.requested_by)
            }
            Self::StandIn(r) => {
                format!("The stand-in decided a question: {}", r.standin.name())
            }
            Self::MergeHold(r) => r.text(),
            Self::Limits(r) => r.describe(),
            Self::PeerReview(r) => r.describe(),
            Self::PeerApproval(r) => r.describe(),
            Self::PeerAccount(r) => r.describe(),
            Self::KnowledgeShare(r) => r.describe(),
            Self::Conversation(r) => r.describe(),
            Self::ChatAction(r) => r.describe(),
            Self::PlanPriority(r) => r.describe(),
            Self::PlanWait(r) => r.describe(),
            Self::PlanPause(r) => r.text(),
            Self::ChatToolAction(r) => r.describe(),
            Self::PeerName(r) => r.describe(),
            Self::FixMain(r) => r.describe(),
            Self::OwnerMerge(r) => r.describe(),
            Self::InboxCall(r) => r.describe(),
            Self::ChatMemory(r) => r.describe(),
            Self::InboxRun(r) => r.describe(),
            Self::InboxAct(r) => r.describe(),
            Self::InboxDelete(r) => r.describe(),
            Self::InboxDone(r) => r.describe(),
            Self::BranchRemoved(r) => r.describe(),
            Self::WorkerEdit(r) => r.describe(),
        }
    }

    /// What a search looks in, lowercased: its words, each text it records (its peer, step,
    /// run, pull request, origin and error among them) but keys and hashes, and the numbers
    /// that name something (a plan, an issue, a pull request, a task).
    fn haystack(&self) -> String {
        let mut text = self.words();
        if let Ok(value) = serde_json::to_value(self) {
            gather(&value, None, &mut text);
        }
        text.to_lowercase()
    }
}

/// The fields whose numbers name something a search can look for.
const NAMING_NUMBERS: &[&str] = &[
    "plan",
    "issue",
    "pull",
    "task_id",
    "proposal",
    "resumes_plan",
];
/// The fields a search doesn't look in: keys and hashes, whose letters and digits would match
/// most short words by chance.
const UNSEARCHED: &[&str] = &["peer_id", "prompt_sha256", "sha256", "digest"];

fn gather(value: &serde_json::Value, key: Option<&str>, out: &mut String) {
    use serde_json::Value;
    if key.is_some_and(|key| UNSEARCHED.contains(&key)) {
        return;
    }
    match value {
        Value::String(text) => {
            out.push('\n');
            out.push_str(text);
        }
        Value::Number(n) if key.is_some_and(|key| NAMING_NUMBERS.contains(&key)) => {
            out.push('\n');
            out.push_str(&n.to_string());
        }
        Value::Array(items) => items.iter().for_each(|item| gather(item, key, out)),
        Value::Object(fields) => fields
            .iter()
            .for_each(|(key, value)| gather(value, Some(key), out)),
        _ => {}
    }
}

/// Which entries a search keeps: each of its words, one of its kinds, by one of its `by`, from
/// one of its `from`, and in its time. What it leaves empty keeps every entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub words: Vec<String>,
    pub kinds: Vec<Kind>,
    pub by: Vec<By>,
    pub from: Vec<Source>,
    /// From this time on, in Unix milliseconds.
    pub since_ms: Option<u64>,
    /// Before this time.
    pub until_ms: Option<u64>,
}

impl Filter {
    /// The filter `GET /api/audit` asks for: `q` its words, `kind`, `by` and `from` lists
    /// separated by commas, `since` and `until` times (see [`list_query::time_ms`]). One that
    /// isn't what it takes is refused, saying why.
    pub fn of_query(
        q: Option<&str>,
        kind: Option<&str>,
        by: Option<&str>,
        from: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Self, String> {
        Ok(Self {
            words: list_query::words(q),
            kinds: list_query::one_of("kind", kind, KINDS)?,
            by: list_query::one_of("by", by, BY)?,
            from: list_query::one_of("from", from, FROM)?,
            since_ms: list_query::time_ms("since", since, now)?,
            until_ms: list_query::time_ms("until", until, now)?,
        })
    }

    pub fn matches(&self, record: &AuditRecord) -> bool {
        let ts = record.ts_ms();
        (self.kinds.is_empty() || self.kinds.contains(&record.kind()))
            && (self.by.is_empty() || self.by.contains(&record.by()))
            && (self.from.is_empty()
                || record
                    .source()
                    .is_some_and(|source| self.from.contains(&source)))
            && self.since_ms.is_none_or(|since| ts >= since)
            && self.until_ms.is_none_or(|until| ts < until)
            && (self.words.is_empty() || list_query::has_words(&record.haystack(), &self.words))
    }
}

/// A page of the log's entries, newest first, and the cursor of the page before it: where the
/// oldest entry of this one starts in the log, none when no older entry matches.
#[derive(Debug)]
pub struct Page {
    pub records: Vec<AuditRecord>,
    pub next: Option<u64>,
}

/// The log at `path`'s newest `limit` entries `filter` keeps that start before `before` (a
/// page's [`Page::next`]; none: its end), newest first. Lines it can't read are skipped, as
/// [`super::AuditLog::read_records`] does; a log not written yet has none.
pub fn read_page(
    path: &Path,
    filter: &Filter,
    before: Option<u64>,
    limit: usize,
) -> std::io::Result<Page> {
    let mut lines = match Backward::open(path, before) {
        Ok(lines) => lines,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Page {
                records: Vec::new(),
                next: None,
            });
        }
        Err(e) => return Err(e),
    };
    let mut records = Vec::new();
    let mut oldest = 0;
    while let Some((start, line)) = lines.next_line()? {
        let Ok(record) = serde_json::from_slice::<AuditRecord>(&line) else {
            continue;
        };
        if !filter.matches(&record) {
            continue;
        }
        if records.len() >= limit {
            return Ok(Page {
                records,
                next: Some(oldest),
            });
        }
        records.push(record);
        oldest = start;
    }
    Ok(Page {
        records,
        next: None,
    })
}

/// How much of the log it reads at a time.
const CHUNK: u64 = 64 * 1024;

/// A file's lines from its end backwards, each with where it starts: only the chunk being read
/// and the part of a line it hasn't returned yet are kept.
struct Backward {
    file: std::fs::File,
    /// Where in the file `pending` starts.
    start: u64,
    /// The bytes from `start` up to the end of the next line to return, without its newline.
    pending: Vec<u8>,
}

impl Backward {
    /// The lines of the file at `path` that end before `before` (none, or past its end: all).
    fn open(path: &Path, before: Option<u64>) -> std::io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            start: before.map_or(len, |before| before.min(len)),
            pending: Vec::new(),
        })
    }

    /// The next line back that isn't blank, and where it starts.
    fn next_line(&mut self) -> std::io::Result<Option<(u64, Vec<u8>)>> {
        loop {
            if let Some(newline) = self.pending.iter().rposition(|b| *b == b'\n') {
                let line = self.pending.split_off(newline + 1);
                self.pending.truncate(newline);
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                return Ok(Some((self.start + newline as u64 + 1, line)));
            }
            if self.start == 0 {
                let line = std::mem::take(&mut self.pending);
                if line.iter().all(u8::is_ascii_whitespace) {
                    return Ok(None);
                }
                return Ok(Some((0, line)));
            }
            let size = self.start.min(CHUNK);
            self.start -= size;
            let mut chunk = vec![0; size as usize];
            self.file.seek(SeekFrom::Start(self.start))?;
            self.file.read_exact(&mut chunk)?;
            chunk.append(&mut self.pending);
            self.pending = chunk;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{By, Filter, Kind, Page, Source, read_page};

    fn hold(
        ts_ms: u64,
        by: &str,
        from: Option<MergeHoldFrom>,
        step: &str,
        pull: u64,
    ) -> MergeHoldRecord {
        MergeHoldRecord {
            ts_ms,
            merge_hold: MergeHoldEvent::Hold,
            by: by.into(),
            from,
            run: Some("run-1".into()),
            step: Some(step.into()),
            pull: Some(format!("https://github.com/acme/app/pull/{pull}")),
            carried: None,
        }
    }

    fn priority(ts_ms: u64, plan: u64, by: &str) -> PlanPriorityRecord {
        PlanPriorityRecord {
            ts_ms,
            plan_priority: crate::plan::Priority::default(),
            was: crate::plan::Priority::default(),
            plan,
            run: None,
            by: by.into(),
        }
    }

    fn task(ts_ms: u64, peer: &str, task_id: u64, origin: Option<&str>) -> AuditEntry {
        let id = iroh::SecretKey::generate().public();
        let job = LlmTask::new(Provider::Copilot, "the prompt");
        let ok: anyhow::Result<String> = Ok(String::new());
        let mut entry = AuditEntry::new(peer, &id, task_id, &job, None, &ok, SystemTime::now());
        entry.ts_ms = ts_ms;
        entry.origin = origin.map(Into::into);
        entry
    }

    fn query(q: &str, kind: &str, by: &str, from: &str, since: &str, until: &str) -> Filter {
        let now = chrono::DateTime::from_timestamp_millis(100_000).unwrap();
        let given = |text: &str| Some(text.to_owned()).filter(|text| !text.is_empty());
        Filter::of_query(
            given(q).as_deref(),
            given(kind).as_deref(),
            given(by).as_deref(),
            given(from).as_deref(),
            given(since).as_deref(),
            given(until).as_deref(),
            now,
        )
        .unwrap()
    }

    #[test]
    fn plan_wait_search_finds_named_leads_peers_and_released_issue_and_pull_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let mut record = PlanWaitRecord {
            ts_ms: 1_000,
            plan_wait: PlanWaitAction::StartNow,
            plan: 3497,
            run: "run-1".into(),
            by: "lead session \"release\"".into(),
            from: PlanActionFrom::Lead,
            waits: vec![
                crate::plan::Wait::parse("#123").unwrap(),
                crate::plan::Wait::parse("acme/app#456").unwrap(),
            ],
        };
        log.record_plan_wait(&record);
        record.by = "peer alice".into();
        record.from = PlanActionFrom::WebUi;
        log.record_plan_wait(&record);
        for (by, from, actor) in [
            ("lead", "lead", "lead session \"release\", lead"),
            ("peer", "web_ui", "peer alice, web UI"),
        ] {
            let filter = query("3497 #123 acme/app#456", "plan_wait", by, from, "", "");
            let page = read_page(log.path(), &filter, None, 10).unwrap();
            assert_eq!(page.records.len(), 1);
            assert_eq!(
                page.records[0].words(),
                format!("Plan 3497 starts now (by {actor}): it waited for #123 and acme/app#456")
            );
        }
    }

    /// #4359: a plan's pause is by who asked, as a change to its waits is: the owner, a lead
    /// session, another GitHub account or a token.
    #[test]
    fn a_plan_pause_is_by_who_asked_for_it() {
        for (by, from, who) in [
            ("you", PlanActionFrom::WebUi, By::You),
            ("you", PlanActionFrom::Idea, By::You),
            ("lead session \"release\"", PlanActionFrom::Lead, By::Lead),
            ("peer bob", PlanActionFrom::WebUi, By::Peer),
            ("peer bob", PlanActionFrom::Idea, By::Peer),
            ("a token", PlanActionFrom::CommandLine, By::Token),
        ] {
            let record = AuditRecord::PlanPause(PlanPauseRecord {
                ts_ms: 1,
                plan_pause: PlanPauseEvent::Pause,
                by: by.into(),
                from,
                place: None,
                plan: 12,
                run: "run-1".into(),
                step: None,
                held: "no step starts until you resume it".into(),
            });
            assert_eq!(record.by(), who, "{by}, {from:?}");
        }
        // Carried over by a resume of its run, a step's pause is still its caller's, also one
        // kept from before where it came from was.
        let (web, lead) = (Some(PlanActionFrom::WebUi), Some(PlanActionFrom::Lead));
        for (by, from, who) in [
            ("you", web, By::You),
            ("you", None, By::You),
            ("lead session \"release\"", lead, By::Lead),
            ("lead session \"release\"", None, By::Lead),
            ("peer bob", web, By::Peer),
            ("a token", Some(PlanActionFrom::Api), By::Token),
        ] {
            let record = AuditRecord::MergeHold(MergeHoldRecord {
                merge_hold: MergeHoldEvent::StepHold,
                pull: None,
                carried: Some(HoldCarried {
                    run: "run-0".into(),
                    plan: Some(11),
                }),
                ..hold(1, by, from, "build", 0)
            });
            assert_eq!(record.by(), who, "{by}, {from:?}");
        }
    }

    /// #2499: the audit API's search keeps the entries with each of its words (in the entry's
    /// text, step, pull request, plan or peer), of its kinds, by whom and from where it names,
    /// and in its time; and refuses a kind, by or from it doesn't know.
    #[test]
    fn the_audit_search_keeps_entries_by_words_kind_who_where_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        log.record(&task(1_000, "carol", 4, Some("step docs of run r-7")));
        let mut merged = task(2_000, "you", 0, Some("The boss merged acme/app#9"));
        merged.automatic_merge = true;
        log.record(&merged);
        let (web, cli) = (Some(MergeHoldFrom::WebUi), Some(MergeHoldFrom::CommandLine));
        log.record_merge_hold(&hold(3_000, "you", web, "ship", 7));
        log.record_merge_hold(&hold(4_000, "you", cli, "fix", 8));
        log.record_merge_hold(&hold(5_000, "lead", Some(MergeHoldFrom::Lead), "docs", 12));
        log.record_merge_hold(&hold(6_000, "planned", None, "ship", 13));
        // Written as they are, with their times.
        log.append(&priority(7_000, 12, "you"));
        log.append(&priority(8_000, 31, "Fix main first"));
        let path = log.path();
        let found = |filter: &Filter| -> Vec<u64> {
            let page = read_page(path, filter, None, 100).unwrap();
            page.records.iter().map(AuditRecord::ts_ms).collect()
        };

        assert_eq!(
            found(&Filter::default()),
            [8_000, 7_000, 6_000, 5_000, 4_000, 3_000, 2_000, 1_000]
        );
        // Words, in any case, each somewhere: the peer, the step, the pull request, the plan.
        assert_eq!(found(&query("CAROL", "", "", "", "", "")), [1_000]);
        assert_eq!(found(&query("docs", "", "", "", "", "")), [5_000, 1_000]);
        assert_eq!(found(&query("docs r-7", "", "", "", "", "")), [1_000]);
        assert_eq!(found(&query("pull/8", "", "", "", "", "")), [4_000]);
        assert_eq!(found(&query("12", "", "", "", "", "")), [7_000, 5_000]);
        assert!(found(&query("nothing-like-it", "", "", "", "", "")).is_empty());
        // Kinds, one or several.
        assert_eq!(found(&query("", "task", "", "", "", "")), [1_000]);
        assert_eq!(found(&query("", "merge", "", "", "", "")), [2_000]);
        assert_eq!(
            found(&query("", "plan_priority,task", "", "", "", "")),
            [8_000, 7_000, 1_000]
        );
        // Who.
        assert_eq!(found(&query("", "", "peer", "", "", "")), [1_000]);
        assert_eq!(found(&query("", "", "lead", "", "", "")), [5_000]);
        assert_eq!(
            found(&query("", "", "boss", "", "", "")),
            [8_000, 6_000, 2_000]
        );
        assert_eq!(
            found(&query("", "", "you", "", "", "")),
            [7_000, 4_000, 3_000]
        );
        // Where from: an entry whose source the log doesn't know matches none.
        assert_eq!(found(&query("", "", "", "web_ui", "", "")), [7_000, 3_000]);
        assert_eq!(found(&query("", "", "", "cli", "", "")), [4_000]);
        assert_eq!(found(&query("", "", "", "lead", "", "")), [5_000]);
        assert_eq!(found(&query("", "", "", "schedule", "", "")), [8_000]);
        // Time: since is in, until is not.
        assert_eq!(
            found(&query("", "", "", "", "3000", "6000")),
            [5_000, 4_000, 3_000]
        );
        // Together.
        assert_eq!(
            found(&query("ship", "merge_hold", "you", "web_ui", "", "")),
            [3_000]
        );

        let now = chrono::Utc::now();
        for (kind, by, from, refused) in [
            ("tasks", "", "", "kind is one of task, merge,"),
            (
                "",
                "someone",
                "",
                "by is one of you, lead, boss, peer, token, not \"someone\"",
            ),
            (
                "",
                "",
                "mail",
                "from is one of web_ui, cli, lead, schedule, api, idea, not \"mail\"",
            ),
        ] {
            let error = Filter::of_query(None, Some(kind), Some(by), Some(from), None, None, now)
                .unwrap_err();
            assert!(error.starts_with(refused), "{error}");
        }
        assert_eq!(Kind::ChatToolAction.name(), "chat_tool_action");
        let api = AuditRecord::MergeHold(hold(1, "you", Some(MergeHoldFrom::Api), "s", 1));
        assert_eq!((api.by(), api.source()), (By::You, None));
        let relabeled = AuditRecord::PlanPriority(priority(1, 3, "Fix main first"));
        assert_eq!(
            (relabeled.by(), relabeled.source()),
            (By::Boss, Some(Source::Schedule))
        );
    }

    /// #2499: pages go back through the whole log, newest first: each page's cursor gives the
    /// next older one, past entries of the same time and out of time order (a task's entry is
    /// written when it ends), with no entry twice and none left out, a filter's entries alone,
    /// and the last page has no cursor. Lines it can't read, an unfinished last line and lines
    /// longer than the chunks it reads are handled; a log not written yet has no entries.
    #[test]
    fn audit_pages_go_back_through_the_whole_log_from_its_end_without_gaps_or_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let path = log.path().to_path_buf();
        let append = |bytes: &[u8]| {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(bytes)
                .unwrap()
        };
        // Written in this order: times go back and forth, and repeat.
        for i in 0..300u64 {
            let ts = 1_000 + (i * 37 % 101) * 10 + if i % 50 == 0 { 0 } else { i % 3 };
            // A long origin now and then, so lines cross the 64 KiB chunks it reads.
            let origin = if i % 97 == 0 {
                format!("step big-{i} {}", "x".repeat(70_000))
            } else {
                format!("step s-{i} of run r-{}", i % 4)
            };
            log.record(&task(ts, "carol", i, Some(&origin)));
            if i == 150 {
                append(b"not json\n\n");
            }
        }
        // An entry still being written.
        append(br#"{"ts_ms": 9"#);

        let ids = |page: &Page| -> Vec<u64> {
            page.records
                .iter()
                .map(|record| match record {
                    AuditRecord::Task(task) => task.task_id,
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        let all_pages = |filter: &Filter, limit: usize| {
            let (mut seen, mut before, mut pages) = (Vec::new(), None, 0);
            loop {
                let page = read_page(&path, filter, before, limit).unwrap();
                assert!(page.records.len() <= limit);
                seen.extend(ids(&page));
                pages += 1;
                match page.next {
                    Some(next) => before = Some(next),
                    None => return (seen, pages),
                }
            }
        };
        let newest_first: Vec<u64> = (0..300).rev().collect();
        assert_eq!(all_pages(&Filter::default(), 50), (newest_first.clone(), 6));
        assert_eq!(all_pages(&Filter::default(), 7).0, newest_first);
        assert_eq!(all_pages(&Filter::default(), 1000), (newest_first, 1));
        let of_run_1 = Filter {
            words: vec!["r-1".into()],
            ..Filter::default()
        };
        let expected: Vec<u64> = (0..300)
            .rev()
            .filter(|i| i % 4 == 1 && i % 97 != 0)
            .collect();
        assert_eq!(all_pages(&of_run_1, 10).0, expected);
        let big = Filter {
            words: vec!["big-".into()],
            ..Filter::default()
        };
        assert_eq!(all_pages(&big, 1), (vec![291, 194, 97, 0], 4));
        // A cursor past the log's end reads from its end.
        let past = read_page(&path, &Filter::default(), Some(u64::MAX), 1).unwrap();
        assert_eq!(ids(&past), [299]);
        let none = read_page(&dir.path().join("none.jsonl"), &Filter::default(), None, 5).unwrap();
        assert!(none.records.is_empty() && none.next.is_none());
    }
}
