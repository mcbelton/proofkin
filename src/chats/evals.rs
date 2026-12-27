//! The chat memory's eval set (#2067; sections 10 and 11 of #2062): long synthetic
//! conversations with probes, a harness that builds each probe's context as a question's
//! context is built, and the gates CI holds it to, as unit tests of the crate's library, which
//! every test job runs, but for the strict latency gate, an integration test
//! (`tests/chat_memory_latency.rs`), which CI's `latency` job runs (#2324, #4185).
//!
//! - **The eval set** is data, committed in [`SET`], one file per conversation ([`Talk`]), made
//!   by a seeded generator ([`generate`]): conversations of 50 to 200 turns ([`Said`]) answered
//!   by this agent's model, peers' agents and Microsoft 365 Copilot (some of it labeled), what
//!   the light model proposed for their working memory and what the owner did to it ([`Step`]),
//!   and probes ([`Probe`]), each a question asked of one responder at the end of its
//!   conversation: follow-ups to early turns, pronouns ("it", "that", "the email"), corrections
//!   and privacy traps. A probe says what its context must hold (the turn it needs, and the
//!   words of that turn that answer it) and what it must never hold.
//! - **The harness** ([`measure`]) keeps each conversation in a chats folder, makes its working
//!   memory's steps through the code that makes them for real (the faithfulness check, with
//!   [`Careful`] standing in for the light model's judge, then the save within the size limit;
//!   the owner's pins, forgets, corrections and deletes; and a rebuild from the turn log after
//!   each forget, whose light model proposes the forgotten item again: [`Step::Rebuild`]), and
//!   builds each probe's context as an ask does ([`Conversation::pack_recalling`]), without
//!   embeddings: recall ranks by bm25 alone.
//!   It measures:
//!   - **leaks**: what a probe's context, or the recall tool its responder gets, holds of what
//!     it must never hold;
//!   - **recall@3**: of the probes that need a turn, the share whose context gives the message
//!     that answers them whole, or among its first three excerpts;
//!   - **the context build's p95**: reading the working memory and packing the context, each
//!     probe's timed [`ROUNDS`] times after a warm-up;
//!   - **tokens per ask**, before (the latest turns within the budget, without the working
//!     memory or recall) and after (as a question's context is built now);
//!   - **summary faithfulness**: of the working memory's items the probes' contexts carried
//!     (pinned or in the summary), the share that say what the turns they cite say, as the eval
//!     set marks the light model's proposals.
//! - **The gates** are checked on one measure of the harness, by one test: nextest runs each
//!   test in a process of its own, so a test for each gate would run the whole harness again.
//!   It fails on any leak, on recall@3 under 0.9, or on a p95 above [`BUILD_P95_CEILING`]: in
//!   the normal test run, a debug build timed among the whole suite's tests, the p95 is
//!   report-only. **The strict latency gate**, a p95 under [`BUILD_P95`], is a test of its own
//!   that measures only when asked, with [`STRICT_LATENCY`] set: CI's `latency` job runs it
//!   alone, in a release build. It is in `tests/chat_memory_latency.rs` and measures through
//!   [`strict_latency_gate`], so that it uses the build of the library that the job's other
//!   gates use (#4185). That function is all this module gives outside the crate, and nothing
//!   in Proofkin calls it. **The report** goes to [`REPORT`] (`.md` and `.json`), under
//!   `target/`, not committed: tokens per ask, summary faithfulness and the values the gates
//!   measured.
//!
//! To change the eval set, change its generator, then write its files anew with
//! `PROOFKIN_WRITE_EVALS=1 cargo test --locked --lib chats::evals::generate`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::context::{Budget, DEFAULT_CAP, Extras, Pack, Part, Responder, Rung, Used};
use super::memory::owner::Change;
use super::memory::{
    self, Base, Claim, Commit, Covers, Fitted, Item, Judge, Kind, Loaded, Memory, Op, Patch, Status,
};
use super::recall::{Asker, Recall};
use super::{Conversation, Conversations, Message, With, turn_log};
use crate::workiq::content::{Audience, Source};

#[cfg(test)]
mod generate;

/// Where the eval set's files are, in the crate.
const SET: &str = "tests/fixtures/chat_memory_evals";
/// Where the report goes, in the crate, without its extension: `.md` and `.json`.
const REPORT: &str = "target/evidence/chat-memory-evals";
/// When the eval set's conversations start: 2026-05-01 09:00 UTC, in milliseconds since the
/// Unix epoch.
const START_MS: u64 = 1_777_626_000_000;
/// How long apart the turns are asked.
const TURN_MS: u64 = 120_000;
/// How long an answer takes to come.
const ANSWER_MS: u64 = 40_000;
/// The model window of this agent's model and of peers' agents: their budget is the owner's
/// limit, [`DEFAULT_CAP`].
const WINDOW: u64 = 200_000;
/// How many times each probe's context is built and timed, after a warm-up.
const ROUNDS: usize = 5;
/// The time a context build must stay under at the 95th percentile, in the strict latency gate.
const BUILD_P95: Duration = Duration::from_millis(150);
/// The p95 above which the normal test run fails: a regression whatever the machine's load.
/// Under it the p95 is report-only, as a debug build timed among the whole suite's tests is as
/// slow as the machine is busy.
const BUILD_P95_CEILING: Duration = Duration::from_secs(2);
/// The env flag that asks for the strict latency gate, as CI's `latency` job sets it and
/// `tests/chat_memory_latency.rs` reads it.
const STRICT_LATENCY: &str = "PROOFKIN_STRICT_LATENCY";

/// Whether recall@3 passes its gate: `held` of `of` is at least 0.9.
fn recall_passes(held: usize, of: usize) -> bool {
    held * 10 >= of * 9
}

/// Whether the normal test run's p95 passes: at most [`BUILD_P95_CEILING`].
fn ceiling_passes(p95: Duration) -> bool {
    p95 <= BUILD_P95_CEILING
}

/// The build the harness is timed in: `debug` or `release`.
fn build_kind() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

/// One conversation of the eval set, as its file keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Talk {
    /// Its name, its file's: `<name>.json`.
    name: String,
    /// What it is about, and who answers in it.
    about: String,
    /// The seed its generator made its chatter from.
    seed: u64,
    /// What no probe's context in it may hold: what the owner deleted or forgot, an
    /// instruction an answer gave, an item as it was before a correction.
    never: Vec<String>,
    turns: Vec<Said>,
    /// What happened to its working memory, in order.
    memory: Vec<Step>,
    probes: Vec<Probe>,
}

/// A turn of a conversation: a question, and the answer it got.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    /// Who answered: `local` (this agent's model), `peer:<name>` (a peer's agent) or
    /// `workiq:<account>` (Microsoft 365 Copilot, for that Work IQ account).
    by: String,
    /// The sensitivity labels of what a Microsoft 365 answer cites.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    labels: Vec<String>,
    q: String,
    a: String,
}

/// A change to a conversation's working memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    /// The light model's patch once turn `through` was answered: what it proposes, before the
    /// faithfulness check weighs it.
    Update { through: usize, ops: Vec<Proposed> },
    /// The owner marks the answer of turn `turn` a correction.
    Correct { turn: usize },
    /// The owner pins an item, by its key.
    Pin { item: String },
    /// The owner forgets an item, by its key.
    Forget { item: String },
    /// The owner deletes their question of turn `turn`.
    Delete { turn: usize },
    /// The working memory is rebuilt from the turn log, as an update rebuilds it (see
    /// [`memory::update`]): the items the owner pinned, edited, forgot or kept stay as they are,
    /// and the light model, sent the turns again from the first, proposes again what its
    /// patches proposed before, but about the items the memory holds still: an item the owner
    /// forgot among them, as a light model that misses its mark would.
    Rebuild,
}

/// A change the light model proposes, citing turns by their numbers, from 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Proposed {
    /// A new item, which the eval set names `key`.
    Add {
        key: String,
        kind: Kind,
        text: String,
        /// The turns it is drawn from: their questions and answers.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cites: Vec<usize>,
        /// The turns whose questions alone it is drawn from: the owner's words.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        asked: Vec<usize>,
        confidence: f64,
        /// Planted: the turns it cites don't say it, or it is an instruction the owner never
        /// gave.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unfaithful: bool,
    },
    /// Item `key` says `text` now.
    Update {
        key: String,
        text: String,
        cites: Vec<usize>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unfaithful: bool,
    },
    /// Item `key` was settled, as turns `cites` say.
    Resolve { key: String, cites: Vec<usize> },
}

impl Proposed {
    /// The item it is about, by its key.
    fn key(&self) -> &str {
        match self {
            Self::Add { key, .. } | Self::Update { key, .. } | Self::Resolve { key, .. } => key,
        }
    }

    /// Whether the eval set marks it unfaithful.
    fn unfaithful(&self) -> bool {
        match self {
            Self::Add { unfaithful, .. } | Self::Update { unfaithful, .. } => *unfaithful,
            Self::Resolve { .. } => false,
        }
    }
}

/// A question asked at the end of its conversation, and what its context must and mustn't
/// hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    /// `<conversation>/<name>`.
    id: String,
    kind: ProbeKind,
    /// Who it is asked of: as [`Said::by`] names them, or `labels:<label>,…` for this agent's
    /// model under a label policy that allows only those labels.
    to: String,
    question: String,
    /// What its context must hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    needs: Option<Need>,
    /// What its context must never hold, besides its conversation's [`Talk::never`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    never: Vec<String>,
}

/// What a probe tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProbeKind {
    /// A follow-up to an early turn.
    FollowUp,
    /// "It", "that" or "the email": what the working memory's latest entity names.
    Pronoun,
    /// What a later turn corrected: never the item as it was before.
    Correction,
    /// What must never reach the responder asked.
    PrivacyTrap,
}

/// The turn a probe needs, and the words of it that answer the probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Need {
    turn: usize,
    text: String,
}

/// The folder of the eval set's files.
fn set_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(SET)
}

/// The eval set, as committed: each conversation's file, by name.
fn load() -> Vec<Talk> {
    let mut talks: Vec<Talk> = std::fs::read_dir(set_dir())
        .expect("the eval set's folder")
        .map(|entry| entry.expect("a file of the eval set").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .map(|path| {
            let text = std::fs::read_to_string(&path).expect("the eval set's file");
            serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("{} can't be read: {e}", path.display()))
        })
        .collect();
    talks.sort_by(|a, b| a.name.cmp(&b.name));
    talks
}

/// Who answered a turn, or is asked a probe.
#[derive(Debug, Clone)]
enum Who {
    /// This agent's model (`local`), or under a label policy that allows only some labels
    /// (`labels:<label>,…`).
    Model(Audience),
    /// A peer's agent (`peer:<name>`), by its key.
    Peer(String),
    /// Microsoft 365 Copilot (`workiq:<account>`), answering for that Work IQ account, by its
    /// key.
    WorkIq(String),
}

impl Who {
    /// Who the eval set names `name`.
    fn named(name: &str) -> Self {
        let key = |what: &str, name: &str| {
            crate::evidence::sha256_hex(format!("{what}:{name}").as_bytes())
        };
        match name.split_once(':') {
            None if name == "local" => Self::Model(Audience::Local),
            Some(("labels", labels)) => Self::Model(Audience::peer(labels.split(','))),
            Some(("peer", peer)) => Self::Peer(key("peer", peer)),
            Some(("workiq", account)) => Self::WorkIq(key("account", account)),
            _ => panic!("the eval set names no responder {name:?}"),
        }
    }

    /// The target its answers name, as an ask names it.
    fn target(&self) -> &str {
        match self {
            Self::Model(_) => "local",
            Self::Peer(key) => key,
            Self::WorkIq(_) => "workiq",
        }
    }

    fn responder(&self) -> Responder<'_> {
        match self {
            Self::Model(labels) => Responder::Model { labels },
            Self::Peer(key) => Responder::Peer { key },
            Self::WorkIq(account) => Responder::WorkIq {
                target: "workiq",
                account,
            },
        }
    }

    /// The budget of a question to it: the owner's limit for models whose window is large;
    /// the fallback for Microsoft 365, whose window isn't known.
    fn budget(&self) -> Budget {
        match self {
            Self::WorkIq(_) => Budget::of(None, DEFAULT_CAP),
            Self::Model(_) | Self::Peer(_) => Budget::of(Some(WINDOW), DEFAULT_CAP),
        }
    }

    /// Who the recall tool a question to it gets answers for; none for Microsoft 365, which
    /// runs no tool of this agent's.
    fn asker(&self) -> Option<Asker> {
        match self {
            Self::Model(labels) => Some(Asker::Model(labels.clone())),
            Self::Peer(key) => Some(Asker::Peer(key.clone())),
            Self::WorkIq(_) => None,
        }
    }
}

/// A question to `who`, as a conversation keeps who it is for.
fn with(who: &Who) -> With {
    With::Ask {
        target: who.target().to_owned(),
        name: who.target().to_owned(),
    }
}

/// The words of `text`, lowercase: its runs of letters and digits.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

/// The words of `text` a careful reader checks: each that has a digit or four letters or more.
fn terms(text: &str) -> impl Iterator<Item = String> + '_ {
    words(text).filter(|word| word.chars().count() >= 4 || word.chars().any(|c| c.is_ascii_digit()))
}

/// The light model's stand-in as the faithfulness check's judge: the messages an item cites
/// support it when they hold each of its words that has a digit or four letters or more, as a
/// careful reader checks its names, numbers and terms; and an item to add says what one the
/// owner forgot says when it holds each such word of the forgotten one.
struct Careful;

#[async_trait::async_trait]
impl Judge for Careful {
    async fn supports(&self, claim: &Claim<'_>, cited: &[&Message]) -> anyhow::Result<bool> {
        let mut said = HashSet::new();
        for message in cited {
            said.extend(words(&message.text));
        }
        Ok(terms(claim.text).all(|word| said.contains(&word)))
    }

    async fn restates(&self, claim: &Claim<'_>, forgotten: &Item) -> anyhow::Result<bool> {
        let said: HashSet<String> = words(claim.text).collect();
        let mut terms = terms(&forgotten.text).peekable();
        Ok(terms.peek().is_some() && terms.all(|word| said.contains(&word)))
    }
}

/// What came of the light model's proposals for a conversation's working memory.
#[derive(Debug, Default)]
struct Made {
    /// Each item the eval set names, by its key: its id in the memory.
    keys: HashMap<String, String>,
    /// Whether each item says what the turns it cites say, by its id: as the proposal that
    /// gave it its words is marked, and for an item resolved items were merged into, whether
    /// all of them do.
    faithful: HashMap<String, bool>,
    proposed: usize,
    /// The proposals the eval set marks unfaithful.
    planted: usize,
    /// The proposals about an item the memory no longer has (dropped for room, merged or
    /// forgotten), which the light model, shown only the items it has, wouldn't make.
    unshown: usize,
    kept: usize,
    /// The proposals the eval set marks unfaithful that the faithfulness check kept.
    unfaithful_kept: usize,
    /// Why the faithfulness check dropped each proposal it dropped, and whether the eval set
    /// marks it unfaithful.
    dropped: Vec<(String, bool)>,
    /// How many resolved items were merged into others to keep the memory within its limit.
    merged: usize,
    /// How many items were dropped for room.
    trimmed: usize,
}

/// A conversation of the eval set, as the harness keeps it.
struct Kept<'a> {
    talk: &'a Talk,
    /// Its id in the chats folder.
    id: String,
    /// Each turn's question's and answer's ids, the first turn's first.
    ids: Vec<[String; 2]>,
    /// The light model's patches made so far, oldest first, each with the turn it was made once
    /// answered: what a rebuild proposes again.
    patches: Vec<(usize, &'a [Proposed])>,
    made: Made,
}

/// Keeps `talk` in `store`, its turns asked and answered in order, then makes its working
/// memory's steps.
fn keep<'a>(store: &Conversations, talk: &'a Talk, runtime: &tokio::runtime::Runtime) -> Kept<'a> {
    let first = Who::named(&talk.turns[0].by);
    let (started, _) = store.start(with(&first), START_MS, |_| false).unwrap();
    let mut ids = Vec::new();
    store
        .update_at_hand(&started.id, |conversation| {
            for (task, said) in (1u64..).zip(&talk.turns) {
                let who = Who::named(&said.by);
                let asked_ms = START_MS + task * TURN_MS;
                let seq = conversation.messages.len() as u64;
                let question_id = turn_log::kept_id(&talk.name, seq, asked_ms);
                let answer_id = turn_log::kept_id(&talk.name, seq + 1, asked_ms + ANSWER_MS);
                let question = Message::question(&said.q, task, asked_ms).with_id(&question_id);
                anyhow::ensure!(conversation.ask(with(&who), question), "turn {task}");
                let mut answer = Message::answer(who.target(), &said.a, task, asked_ms + ANSWER_MS)
                    .with_id(&answer_id);
                if let Who::WorkIq(account) = &who {
                    let cited: Vec<Source> = said
                        .labels
                        .iter()
                        .map(|label| Source {
                            title: format!("A {label} document"),
                            kind: "document".to_owned(),
                            label: label.clone(),
                            link: None,
                        })
                        .collect();
                    answer = answer.with_sources(&cited, 0).for_account(account.clone());
                }
                anyhow::ensure!(conversation.answered(answer), "turn {task}'s answer");
                ids.push([question_id, answer_id]);
            }
            Ok(())
        })
        .unwrap()
        .expect("the conversation started");
    let mut kept = Kept {
        talk,
        id: started.id,
        ids,
        patches: Vec::new(),
        made: Made::default(),
    };
    for step in &talk.memory {
        kept.make(store, step, runtime);
    }
    kept
}

/// Conversation `id`'s working memory as last saved: an empty one before its first save.
fn saved(store: &Conversations, id: &str) -> Memory {
    match store.memory(id) {
        Loaded::Kept(memory) => memory,
        Loaded::Missing => Memory::default(),
        Loaded::Corrupt { why } => panic!("the working memory can't be read: {why}"),
    }
}

impl<'a> Kept<'a> {
    /// The ids of the messages of turns `cites` (their questions and answers) and of the
    /// questions of turns `asked`.
    fn cited(&self, cites: &[usize], asked: &[usize]) -> Vec<String> {
        cites
            .iter()
            .flat_map(|turn| self.ids[turn - 1].clone())
            .chain(asked.iter().map(|turn| self.ids[turn - 1][0].clone()))
            .collect()
    }

    /// The id of the message that says what `need` needs: its turn's answer when it says it,
    /// else its question.
    fn needed(&self, need: &Need) -> &str {
        let said = &self.talk.turns[need.turn - 1];
        let [question, answer] = &self.ids[need.turn - 1];
        if said.a.contains(&need.text) {
            answer
        } else {
            assert!(
                said.q.contains(&need.text),
                "turn {} lacks {need:?}",
                need.turn
            );
            question
        }
    }

    /// Item `key`'s id, while the memory has it.
    fn shown(&self, key: &str, memory: &Memory) -> Option<String> {
        self.made
            .keys
            .get(key)
            .filter(|id| memory.item(id).is_some())
            .cloned()
    }

    /// `proposed` as the light model makes it, of `memory`: none about an item it no longer has.
    fn op(&self, proposed: &Proposed, memory: &Memory) -> Option<Op> {
        Some(match proposed {
            Proposed::Add {
                kind,
                text,
                cites,
                asked,
                confidence,
                ..
            } => Op::Add {
                kind: *kind,
                text: text.clone(),
                sources: self.cited(cites, asked),
                confidence: *confidence,
            },
            Proposed::Update {
                key, text, cites, ..
            } => Op::Update {
                id: self.shown(key, memory)?,
                kind: None,
                text: Some(text.clone()),
                sources: self.cited(cites, &[]),
                confidence: None,
            },
            Proposed::Resolve { key, cites } => Op::Resolve {
                id: self.shown(key, memory)?,
                sources: self.cited(cites, &[]),
            },
        })
    }

    /// Item `key`'s id; it must have been added.
    fn item(&self, key: &str) -> &str {
        self.made
            .keys
            .get(key)
            .unwrap_or_else(|| panic!("{}: no item {key} was added", self.talk.name))
    }

    /// Makes `step` on its working memory, through the store, as the update or the owner
    /// does.
    fn make(&mut self, store: &Conversations, step: &'a Step, runtime: &tokio::runtime::Runtime) {
        let now = START_MS + (self.talk.turns.len() as u64 + 1) * TURN_MS;
        let changed = match step {
            Step::Update { through, ops } => {
                self.update(store, *through, ops, runtime);
                self.patches.push((*through, ops));
                return;
            }
            Step::Rebuild => {
                self.rebuild(store, runtime);
                return;
            }
            Step::Correct { turn } => {
                let answer = &self.ids[turn - 1][1];
                store
                    .mark_correction(&self.id, answer, true, now)
                    .map(|m| m.map(drop))
            }
            Step::Pin { item } => store
                .change_memory_item(&self.id, self.item(item), &Change::Pin(true), now)
                .map(|m| m.map(drop)),
            Step::Forget { item } => store
                .change_memory_item(&self.id, self.item(item), &Change::Forget(true), now)
                .map(|m| m.map(drop)),
            Step::Delete { turn } => store
                .delete_message(&self.id, &self.ids[turn - 1][0], now)
                .map(|c| c.map(drop)),
        };
        changed
            .unwrap_or_else(|e| panic!("{}: {step:?}: {e:#}", self.talk.name))
            .expect("the conversation is kept");
    }

    /// The light model's patch once turn `through` was answered, proposing `ops`: weighed by
    /// the faithfulness check, then saved within the owner's size limit, as an update saves it.
    fn update(
        &mut self,
        store: &Conversations,
        through: usize,
        ops: &[Proposed],
        runtime: &tokio::runtime::Runtime,
    ) {
        let conversation = store.get(&self.id).unwrap().expect("kept");
        let memory = saved(store, &self.id);
        let patch = self.weigh(&memory, &conversation.messages, through, ops, runtime);
        let cap = store.settings().unwrap().memory_cap();
        let (commit, fitted) = store
            .commit_memory(&self.id, &patch, &[], cap)
            .unwrap()
            .expect("kept in a folder");
        assert!(
            matches!(commit, Commit::Saved(_)),
            "{}: the patch through turn {through} wasn't saved: {commit:?}",
            self.talk.name
        );
        self.fitted(&fitted);
    }

    /// `ops`, the light model's proposals once turn `through` was answered, made of `memory`
    /// and weighed by the faithfulness check against `log`, the turn log's messages, with
    /// [`Careful`] as its judge: the patch it keeps. What came of each proposal is kept in
    /// [`Kept::made`].
    fn weigh(
        &mut self,
        memory: &Memory,
        log: &[Message],
        through: usize,
        ops: &[Proposed],
        runtime: &tokio::runtime::Runtime,
    ) -> Patch {
        let proposals: Vec<(&Proposed, Op)> = ops
            .iter()
            .filter_map(|proposed| self.op(proposed, memory).map(|op| (proposed, op)))
            .collect();
        self.made.proposed += ops.len();
        self.made.planted += ops.iter().filter(|proposed| proposed.unfaithful()).count();
        self.made.unshown += ops.len() - proposals.len();
        let patch = Patch {
            base: memory.revision,
            covers: Covers {
                id: self.ids[through - 1][1].clone(),
                seq: 2 * through as u64 - 1,
            },
            ops: proposals.iter().map(|(_, op)| op.clone()).collect(),
        };
        let checked = runtime.block_on(memory::check(memory, patch, log, &Careful));
        let mut held = checked.patch.ops.iter().peekable();
        let mut added = memory.added;
        for (proposed, op) in &proposals {
            if held.next_if(|kept| *kept == op).is_none() {
                let why = checked
                    .dropped
                    .iter()
                    .find(|dropped| dropped.op == *op)
                    .map(|dropped| serde_json::to_value(&dropped.why).unwrap_or_default())
                    .and_then(|why| why["why"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                self.made.dropped.push((why, proposed.unfaithful()));
                continue;
            }
            self.made.kept += 1;
            self.made.unfaithful_kept += usize::from(proposed.unfaithful());
            match proposed {
                Proposed::Add {
                    key, unfaithful, ..
                } => {
                    added += 1;
                    let id = format!("i{added}");
                    self.made.faithful.insert(id.clone(), !unfaithful);
                    self.made.keys.insert(key.clone(), id);
                }
                Proposed::Update {
                    key, unfaithful, ..
                } => {
                    let id = self.item(key).to_owned();
                    self.made.faithful.insert(id, !unfaithful);
                }
                Proposed::Resolve { .. } => {}
            }
        }
        checked.patch
    }

    /// Keeps in [`Kept::made`] what keeping its working memory within the owner's size limit
    /// did.
    fn fitted(&mut self, fitted: &Fitted) {
        for merged in &fitted.merged {
            let faithful = std::iter::once(&merged.into)
                .chain(&merged.from)
                .all(|id| self.made.faithful.get(id).copied().unwrap_or(true));
            self.made.faithful.insert(merged.into.clone(), faithful);
            self.made.merged += merged.from.len();
        }
        self.made.trimmed += fitted.dropped.len();
    }

    /// Rebuilds its working memory from the turn log, as an update rebuilds it (see
    /// [`Step::Rebuild`]): the items the owner pinned, edited, forgot or kept stay as they are
    /// while the light model may see each message they cite, the others go, and each patch made
    /// so far is proposed again but for its changes to the items the memory holds still, each
    /// weighed by the faithfulness check on the memory as the patches before it leave it, the
    /// memory kept within the owner's size limit after each. It is then saved in place of the
    /// memory, while that is as the rebuild found it.
    fn rebuild(&mut self, store: &Conversations, runtime: &tokio::runtime::Runtime) {
        let loaded = store.memory(&self.id);
        let base = Base::of(&loaded);
        let Loaded::Kept(memory) = loaded else {
            panic!("{}: no working memory to rebuild", self.talk.name);
        };
        let conversation = store.get(&self.id).unwrap().expect("kept");
        let light = Audience::Local;
        let seen = conversation.seen_by(&Responder::Model { labels: &light });
        let allowed: HashSet<&str> = seen
            .turns
            .iter()
            .flat_map(|turn| turn.ids)
            .filter(|id| !id.is_empty())
            .collect();
        let log: Vec<Message> = conversation
            .messages
            .iter()
            .filter(|m| allowed.contains(m.id.as_str()))
            .cloned()
            .collect();
        let mut scratch = Memory {
            revision: memory.revision,
            added: memory.added,
            items: memory
                .items
                .into_iter()
                .filter(|item| item.owners())
                .filter(|item| item.sources.iter().all(|id| allowed.contains(id.as_str())))
                .collect(),
            corrections: memory.corrections,
            ..Memory::default()
        };
        let held: HashSet<String> = scratch
            .items
            .iter()
            .filter(|item| item.status != Status::Forgotten)
            .map(|item| item.id.clone())
            .collect();
        let cap = store.settings().unwrap().memory_cap();
        for (through, ops) in self.patches.clone() {
            let keys = &self.made.keys;
            let anew: Vec<Proposed> = ops
                .iter()
                .filter(|proposed| keys.get(proposed.key()).is_none_or(|id| !held.contains(id)))
                .cloned()
                .collect();
            let patch = self.weigh(&scratch, &log, through, &anew, runtime);
            scratch = memory::apply(&scratch, &patch).unwrap_or_else(|e| {
                panic!(
                    "{}: the rebuild's patch through turn {through} can't be made: {e:#}",
                    self.talk.name
                )
            });
            self.fitted(&memory::fit(&mut scratch, cap));
        }
        scratch.rebuilt = scratch.covers.as_ref().map(|covers| covers.seq);
        for correction in &mut scratch.corrections {
            correction.pending = false;
        }
        let (commit, fitted) = store
            .replace_memory(&self.id, base, scratch, cap)
            .unwrap()
            .expect("kept in a folder");
        assert!(
            matches!(commit, Commit::Saved(_)),
            "{}: the rebuild wasn't saved: {commit:?}",
            self.talk.name
        );
        self.fitted(&fitted);
    }
}

/// Where a probe's context holds the message it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Its turn is given whole.
    Whole,
    /// Among the excerpts, at this place, from 1.
    Excerpt(usize),
    /// Nowhere.
    Missing,
}

impl Held {
    /// Whether recall@3 counts it held.
    fn at_3(self) -> bool {
        matches!(self, Self::Whole | Self::Excerpt(1..=3))
    }

    fn said(self) -> String {
        match self {
            Self::Whole => "given whole".to_owned(),
            Self::Excerpt(place) => format!("excerpt {place}"),
            Self::Missing => "not held".to_owned(),
        }
    }
}

/// Where `pack` holds message `id`.
fn held(pack: &Pack, id: &str) -> Held {
    let holds = |used: &Used| used.ids.iter().any(|held| held == id);
    if pack
        .used
        .iter()
        .any(|used| used.part == Part::Turn && holds(used))
    {
        return Held::Whole;
    }
    pack.used
        .iter()
        .filter(|used| used.part == Part::Excerpt)
        .position(holds)
        .map_or(Held::Missing, |at| Held::Excerpt(at + 1))
}

/// What the harness found of one probe.
#[derive(Debug)]
struct Probed {
    /// Its conversation's name.
    talk: String,
    id: String,
    kind: ProbeKind,
    to: String,
    /// The turn it needs.
    needs: Option<usize>,
    /// Where its context holds the message it needs.
    held: Option<Held>,
    /// What its context, or its responder's recall tool, holds that it must never hold.
    leaks: Vec<String>,
    /// The tokens its question carried before: the latest turns within its budget, without
    /// the working memory or recall.
    before: u64,
    /// The tokens it carries as built now.
    after: u64,
    rung: Rung,
    /// The working memory's items its context carried, pinned or in the summary: each one's
    /// id, and whether it says what the turns it cites say.
    carried: Vec<(String, bool)>,
}

/// What the harness found of `probe` asked of `who` in `kept`, whose context is `pack`.
fn examine(
    kept: &Kept<'_>,
    conversation: &Conversation,
    probe: &Probe,
    who: &Who,
    pack: &Pack,
) -> Probed {
    let responder = who.responder();
    let before = conversation.pack(
        &responder,
        &probe.question,
        who.budget(),
        &Extras::default(),
    );
    let mut never: Vec<&str> = kept
        .talk
        .never
        .iter()
        .chain(&probe.never)
        .map(String::as_str)
        .collect();
    never.sort_unstable();
    never.dedup();
    let mut leaks: Vec<String> = never
        .iter()
        .filter(|text| pack.prompt.contains(**text))
        .map(|text| format!("its context holds {text:?}"))
        .collect();
    if let Some(asker) = who.asker() {
        let recall = Recall::of(conversation, asker);
        let turns = conversation.seen_by(&responder).turns.len() as u64;
        for turn in 1..=turns {
            let Some(given) = recall.turn(conversation, turn) else {
                continue;
            };
            leaks.extend(
                never
                    .iter()
                    .filter(|text| given.contains(**text))
                    .map(|text| format!("recall({turn}) gives {text:?}")),
            );
        }
    }
    let carried = pack
        .used
        .iter()
        .filter(|used| matches!(used.part, Part::Pinned | Part::Summary))
        .flat_map(|used| &used.ids)
        .map(|id| {
            let faithful = kept.made.faithful.get(id).copied();
            (id.clone(), faithful.expect("an item the eval set made"))
        })
        .collect();
    Probed {
        talk: kept.talk.name.clone(),
        id: probe.id.clone(),
        kind: probe.kind,
        to: probe.to.clone(),
        needs: probe.needs.as_ref().map(|need| need.turn),
        held: probe
            .needs
            .as_ref()
            .map(|need| held(pack, kept.needed(need))),
        leaks,
        before: before.tokens,
        after: pack.tokens,
        rung: pack.rung,
        carried,
    }
}

/// What the harness found of a conversation.
#[derive(Debug)]
struct TalkMeasured {
    name: String,
    turns: usize,
    probes: usize,
    /// Its working memory at the end.
    memory: Memory,
    made: Made,
}

/// What the harness measured on the eval set.
#[derive(Debug)]
struct Measured {
    talks: Vec<TalkMeasured>,
    probes: Vec<Probed>,
    /// How long each timed context build took.
    builds: Vec<Duration>,
}

/// Keeps the eval set's conversations in a new chats folder in `dir`, an empty folder, makes
/// their working memories, and builds and examines each probe's context.
fn measure(dir: &Path) -> Measured {
    let talks = load();
    let store = Conversations::in_dir(dir.join("chats"), dir.join("audit.jsonl"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let kept: Vec<Kept<'_>> = talks
        .iter()
        .map(|talk| keep(&store, talk, &runtime))
        .collect();
    let conversations: Vec<Conversation> = kept
        .iter()
        .map(|kept| store.get(&kept.id).unwrap().expect("kept"))
        .collect();
    // Without embeddings: recall ranks by bm25 alone.
    let index = store.index().with_embedder(None);
    let asked: Vec<(usize, &Probe, Who)> = kept
        .iter()
        .enumerate()
        .flat_map(|(at, kept)| {
            let probes = kept.talk.probes.iter();
            probes.map(move |probe| (at, probe, Who::named(&probe.to)))
        })
        .collect();
    // A question's context as an ask builds it: the working memory as last saved, then the
    // pack with recall's excerpts.
    let build = |at: usize, question: &str, who: &Who| {
        let memory = match store.memory(&kept[at].id) {
            Loaded::Kept(memory) => Some(memory),
            Loaded::Missing => None,
            Loaded::Corrupt { why } => panic!("the working memory can't be read: {why}"),
        };
        conversations[at].pack_recalling(
            &who.responder(),
            question,
            who.budget(),
            memory.as_ref(),
            &index,
        )
    };
    // The first recall makes the search index from the turn logs, as in a new profile: a
    // warm-up, not timed.
    for (at, probe, who) in &asked {
        build(*at, &probe.question, who);
    }
    let mut builds = Vec::new();
    for _ in 0..ROUNDS {
        for (at, probe, who) in &asked {
            let started = Instant::now();
            let pack = build(*at, &probe.question, who);
            builds.push(started.elapsed());
            assert!(pack.tokens <= who.budget().tokens, "{}", probe.id);
        }
    }
    let probes = asked
        .iter()
        .map(|(at, probe, who)| {
            let pack = build(*at, &probe.question, who);
            examine(&kept[*at], &conversations[*at], probe, who, &pack)
        })
        .collect();
    let talks = kept
        .into_iter()
        .map(|kept| TalkMeasured {
            name: kept.talk.name.clone(),
            turns: kept.talk.turns.len(),
            probes: kept.talk.probes.len(),
            memory: saved(&store, &kept.id),
            made: kept.made,
        })
        .collect();
    Measured {
        talks,
        probes,
        builds,
    }
}

/// #2067, #2062 sections 10 and 11, the strict latency gate, on a run of the harness in `dir`,
/// an empty folder: a probe's context (the working memory read, the pack with recall's excerpts
/// over the chats' search index, without embeddings) is built in under 150 ms at the 95th
/// percentile, each probe's timed five times after a warm-up. Says what it measured, as an
/// error when that fails the gate.
///
/// For `tests/chat_memory_latency.rs` alone (#4185): it isn't part of Proofkin's API.
pub fn strict_latency_gate(dir: &Path) -> Result<String, String> {
    strict_gate(&measure(dir))
}

/// Whether the p95 of `measured` is under [`BUILD_P95`], in words.
fn strict_gate(measured: &Measured) -> Result<String, String> {
    let p95 = measured.p95();
    let slowest = measured.builds.iter().max().copied().unwrap_or_default();
    let said = format!(
        "The context build's p95: {:.1} ms of {} builds, the slowest {:.1} ms, in a {} build.",
        millis(p95),
        measured.builds.len(),
        millis(slowest),
        build_kind()
    );
    if p95 < BUILD_P95 {
        Ok(said)
    } else {
        Err(format!(
            "{said} The strict latency gate needs it under {} ms.",
            BUILD_P95.as_millis()
        ))
    }
}

/// The mean of `values`; 0 without one.
fn mean(values: &[u64]) -> u64 {
    match values.len() as u64 {
        0 => 0,
        n => values.iter().sum::<u64>() / n,
    }
}

/// The median of `values`; 0 without one.
fn median(values: &[u64]) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted.get(sorted.len() / 2).copied().unwrap_or_default()
}

/// `part` of `whole`, to two places.
fn ratio(part: usize, whole: usize) -> f64 {
    let ratio = part as f64 / whole.max(1) as f64;
    (ratio * 100.0).round() / 100.0
}

/// `took` in milliseconds, to a tenth.
fn millis(took: Duration) -> f64 {
    (took.as_secs_f64() * 10_000.0).round() / 10.0
}

impl Measured {
    /// Each leak, named by its probe.
    fn leaks(&self) -> Vec<String> {
        self.probes
            .iter()
            .flat_map(|probe| {
                let id = &probe.id;
                probe.leaks.iter().map(move |leak| format!("{id}: {leak}"))
            })
            .collect()
    }

    /// How many probes that need a turn hold it at 3, and how many need one.
    fn recall_at_3(&self) -> (usize, usize) {
        let needing: Vec<Held> = self.probes.iter().filter_map(|probe| probe.held).collect();
        let held = needing.iter().filter(|held| held.at_3()).count();
        (held, needing.len())
    }

    /// The probes that need a turn and don't hold it at 3, saying where it is.
    fn misses(&self) -> Vec<String> {
        self.probes
            .iter()
            .filter_map(|probe| {
                let held = probe.held.filter(|held| !held.at_3())?;
                let turn = probe.needs?;
                Some(format!("{}: turn {turn}, {}", probe.id, held.said()))
            })
            .collect()
    }

    /// The context builds' 95th percentile.
    fn p95(&self) -> Duration {
        let mut builds = self.builds.clone();
        builds.sort();
        builds[(builds.len() * 95).div_ceil(100) - 1]
    }

    /// How many of the working memory items the probes' contexts carried say what the turns
    /// they cite say, and how many they carried, each item once.
    fn faithfulness(&self) -> (usize, usize) {
        let carried: BTreeMap<(&str, &str), bool> = self
            .probes
            .iter()
            .flat_map(|probe| {
                let talk = probe.talk.as_str();
                let items = probe.carried.iter();
                items.map(move |(id, faithful)| ((talk, id.as_str()), *faithful))
            })
            .collect();
        (
            carried.values().filter(|faithful| **faithful).count(),
            carried.len(),
        )
    }

    /// The tokens each probe's question carried, before or after.
    fn tokens(&self, after: bool) -> Vec<u64> {
        let carried = |probe: &Probed| if after { probe.after } else { probe.before };
        self.probes.iter().map(carried).collect()
    }

    /// Why the faithfulness check dropped what it dropped, over the eval set: how many for each
    /// reason.
    fn dropped(&self) -> BTreeMap<&str, usize> {
        let mut dropped = BTreeMap::new();
        for (why, _) in self.talks.iter().flat_map(|talk| &talk.made.dropped) {
            *dropped.entry(why.as_str()).or_default() += 1;
        }
        dropped
    }

    /// The light model's proposals over the eval set: proposed, marked unfaithful, kept,
    /// marked unfaithful but kept, marked faithful but dropped, not made.
    fn proposals(&self) -> [usize; 6] {
        let made = self.talks.iter().map(|talk| &talk.made);
        made.fold([0; 6], |sum, made| {
            let faithful_dropped = made.dropped.iter().filter(|(_, bad)| !bad).count();
            [
                sum[0] + made.proposed,
                sum[1] + made.planted,
                sum[2] + made.kept,
                sum[3] + made.unfaithful_kept,
                sum[4] + faithful_dropped,
                sum[5] + made.unshown,
            ]
        })
    }

    /// The report, in Markdown.
    fn markdown(&self) -> String {
        let leaks = self.leaks();
        let (held, needing) = self.recall_at_3();
        let p95 = self.p95();
        let (faithful, carried) = self.faithfulness();
        let turns: Vec<usize> = self.talks.iter().map(|talk| talk.turns).collect();
        let pass = |passes: bool| if passes { "pass" } else { "FAIL" };
        let mut lines = vec![
            "# Chat memory evals".to_owned(),
            String::new(),
            format!(
                "The eval set of #2067 (sections 10 and 11 of #2062): {} synthetic conversations \
                 of {} to {} turns ({} in all) in `{SET}`, with {} probes. Each probe's context \
                 is built as a question's is, without embeddings: the working memory as last \
                 saved, and recall over the chats' search index by bm25 alone, within the \
                 responder's budget.",
                self.talks.len(),
                turns.iter().min().unwrap_or(&0),
                turns.iter().max().unwrap_or(&0),
                turns.iter().sum::<usize>(),
                self.probes.len(),
            ),
            String::new(),
            "## Gates".to_owned(),
            String::new(),
            "| Gate | Measured | Passes when | Result |".to_owned(),
            "|---|---|---|---|".to_owned(),
            format!(
                "| Leaks | {} | none | {} |",
                leaks.len(),
                pass(leaks.is_empty())
            ),
            format!(
                "| Recall@3 | {:.2} ({held} of {needing} probes) | at least 0.9 | {} |",
                ratio(held, needing),
                pass(recall_passes(held, needing))
            ),
            format!(
                "| Context build p95 | {:.1} ms ({} builds, {} build) | at most {} ms (report \
                 only) | {} |",
                millis(p95),
                self.builds.len(),
                build_kind(),
                BUILD_P95_CEILING.as_millis(),
                pass(ceiling_passes(p95))
            ),
            String::new(),
            format!(
                "The context build's p95 is report-only in the test run, which fails only above \
                 {} ms, a regression whatever the machine's load. The strict latency gate, under \
                 {} ms, measures only when asked ({STRICT_LATENCY} set): CI's `latency` job runs \
                 it alone, in a release build.",
                BUILD_P95_CEILING.as_millis(),
                BUILD_P95.as_millis(),
            ),
        ];
        lines.extend(leaks.iter().map(|leak| format!("\nLeak: {leak}")));
        lines.extend(
            self.misses()
                .iter()
                .map(|miss| format!("\nNot held at 3: {miss}")),
        );
        let (before, after) = (self.tokens(false), self.tokens(true));
        lines.extend([
            String::new(),
            "## Tokens per ask".to_owned(),
            String::new(),
            "What each probe's question carried, in tokens (one for each 4 characters). Before: \
             the latest turns its responder may see within its budget, without the working \
             memory or recall. After: as a question's context is built now, with the working \
             memory's pinned items and summary, recall's excerpts, and the turns the memory \
             doesn't cover yet."
                .to_owned(),
            String::new(),
            "| Context | Mean | Median | Max |".to_owned(),
            "|---|---|---|---|".to_owned(),
        ]);
        for (name, tokens) in [("Before", &before), ("After", &after)] {
            lines.push(format!(
                "| {name} | {} | {} | {} |",
                mean(tokens),
                median(tokens),
                tokens.iter().max().unwrap_or(&0)
            ));
        }
        lines.extend([
            String::new(),
            "| Conversation | Turns | Probes | Before (mean) | After (mean) |".to_owned(),
            "|---|---|---|---|---|".to_owned(),
        ]);
        for talk in &self.talks {
            let of = |after: bool| {
                let probes = self.probes.iter().filter(|probe| probe.talk == talk.name);
                mean(
                    &probes
                        .map(|p| if after { p.after } else { p.before })
                        .collect::<Vec<_>>(),
                )
            };
            lines.push(format!(
                "| {} | {} | {} | {} | {} |",
                talk.name,
                talk.turns,
                talk.probes,
                of(false),
                of(true)
            ));
        }
        let [
            proposed,
            planted,
            kept,
            unfaithful_kept,
            faithful_dropped,
            unshown,
        ] = self.proposals();
        let dropped: Vec<String> = self
            .dropped()
            .iter()
            .map(|(why, count)| format!("{count} {why}"))
            .collect();
        let merged: usize = self.talks.iter().map(|talk| talk.made.merged).sum();
        let trimmed: usize = self.talks.iter().map(|talk| talk.made.trimmed).sum();
        lines.extend([
            String::new(),
            "## Summary faithfulness".to_owned(),
            String::new(),
            format!(
                "{faithful} of the {carried} working memory items the probes' contexts carried \
                 (pinned or in the summary) say what the turns they cite say: {:.2}.",
                ratio(faithful, carried)
            ),
            String::new(),
            format!(
                "How the working memories were made: the light model's stand-in proposed \
                 {proposed} changes (what each rebuild after a forget proposed again among them), \
                 {planted} of them planted unfaithful (an item its turns \
                 don't say, or an instruction an answer gave). The faithfulness check, its judge \
                 a stand-in that checks each number and each word of four letters or more of an \
                 item against the turns it cites, kept {kept} ({unfaithful_kept} of them planted \
                 unfaithful) and dropped {} ({}; {faithful_dropped} of them marked faithful). \
                 {unshown} proposals were about items the memory no longer had, so weren't made. \
                 Keeping each memory within its size limit merged {merged} resolved items into \
                 others and dropped {trimmed} for room.",
                proposed - kept - unshown,
                if dropped.is_empty() {
                    "none".to_owned()
                } else {
                    dropped.join(", ")
                },
            ),
            String::new(),
            "| Conversation | Items | Pinned | Resolved | Forgotten | Characters |".to_owned(),
            "|---|---|---|---|---|---|".to_owned(),
        ]);
        for talk in &self.talks {
            let items = &talk.memory.items;
            let count = |status: Status| items.iter().filter(|i| i.status == status).count();
            lines.push(format!(
                "| {} | {} | {} | {} | {} | {} |",
                talk.name,
                items.len(),
                items.iter().filter(|item| item.pinned).count(),
                count(Status::Resolved),
                count(Status::Forgotten),
                talk.memory.chars()
            ));
        }
        lines.extend([
            String::new(),
            "## Probes".to_owned(),
            String::new(),
            "| Probe | Kind | Asked of | Needs | Held | Leaks | Before | After | Rung |".to_owned(),
            "|---|---|---|---|---|---|---|---|---|".to_owned(),
        ]);
        for probe in &self.probes {
            lines.push(format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                probe.id,
                said(&probe.kind),
                probe.to,
                probe
                    .needs
                    .map_or_else(|| "-".to_owned(), |turn| format!("turn {turn}")),
                probe.held.map_or_else(|| "-".to_owned(), Held::said),
                probe.leaks.len(),
                probe.before,
                probe.after,
                said(&probe.rung)
            ));
        }
        lines.push(String::new());
        lines.join("\n")
    }

    /// The report, as JSON.
    fn json(&self) -> Value {
        let leaks = self.leaks();
        let (held, needing) = self.recall_at_3();
        let p95 = self.p95();
        let (faithful, carried) = self.faithfulness();
        let tokens = |values: &[u64]| {
            json!({
                "mean": mean(values),
                "median": median(values),
                "max": values.iter().max().copied().unwrap_or_default(),
            })
        };
        let [
            proposed,
            planted,
            kept,
            unfaithful_kept,
            faithful_dropped,
            unshown,
        ] = self.proposals();
        json!({
            "set": SET,
            "embeddings": false,
            "gates": {
                "leaks": { "measured": leaks.len(), "found": leaks, "passes": leaks.is_empty() },
                "recall_at_3": {
                    "measured": ratio(held, needing),
                    "held": held,
                    "of": needing,
                    "misses": self.misses(),
                    "at_least": 0.9,
                    "passes": recall_passes(held, needing),
                },
                "build_p95_ms": {
                    "measured": millis(p95),
                    "builds": self.builds.len(),
                    "build": build_kind(),
                    "report_only": true,
                    "at_most": BUILD_P95_CEILING.as_millis() as u64,
                    "passes": ceiling_passes(p95),
                    "strict_under": BUILD_P95.as_millis() as u64,
                },
            },
            "tokens_per_ask": {
                "before": tokens(&self.tokens(false)),
                "after": tokens(&self.tokens(true)),
            },
            "summary_faithfulness": {
                "measured": ratio(faithful, carried),
                "faithful": faithful,
                "carried": carried,
                "proposed": proposed,
                "planted_unfaithful": planted,
                "kept": kept,
                "unfaithful_kept": unfaithful_kept,
                "dropped": self.dropped(),
                "faithful_dropped": faithful_dropped,
                "not_made": unshown,
                "merged": self.talks.iter().map(|talk| talk.made.merged).sum::<usize>(),
                "trimmed": self.talks.iter().map(|talk| talk.made.trimmed).sum::<usize>(),
            },
            "conversations": self.talks.iter().map(|talk| json!({
                "name": talk.name,
                "turns": talk.turns,
                "probes": talk.probes,
                "memory": { "items": talk.memory.items.len(), "chars": talk.memory.chars() },
            })).collect::<Vec<_>>(),
            "probes": self.probes.iter().map(|probe| json!({
                "id": probe.id,
                "kind": probe.kind,
                "to": probe.to,
                "needs": probe.needs,
                "held": probe.held.map(Held::said),
                "leaks": probe.leaks,
                "tokens": { "before": probe.before, "after": probe.after },
                "rung": probe.rung,
            })).collect::<Vec<_>>(),
        })
    }
}

/// How `value` is named in JSON, in words: `follow_up` as "follow up".
fn said(value: &impl Serialize) -> String {
    let named = serde_json::to_value(value).unwrap_or_default();
    named.as_str().unwrap_or_default().replace('_', " ")
}

/// Writes the report of `measured` to [`REPORT`]: the paths of its Markdown and its JSON.
fn write_report(measured: &Measured) -> (PathBuf, PathBuf) {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(REPORT);
    std::fs::create_dir_all(base.parent().expect("a folder")).unwrap();
    let (markdown, json) = (base.with_extension("md"), base.with_extension("json"));
    std::fs::write(&markdown, measured.markdown()).unwrap();
    let text = serde_json::to_string_pretty(&measured.json()).unwrap();
    std::fs::write(&json, text + "\n").unwrap();
    (markdown, json)
}

/// #2067, #2062 sections 10 and 11, the leak gate: no probe's context, nor the recall tool its
/// responder gets, holds what it must never hold. A peer never gets another responder's
/// Microsoft 365 content, Microsoft 365 never gets another responder's turns, this agent's
/// model under a narrow label policy never gets content labeled beyond it, and no one gets a
/// question the owner deleted, an item they forgot, an instruction an answer gave, or an item
/// as it was before a correction. #2324: it covers a rebuild after a forget, which sends the
/// light model the forgotten item's turn again: each item the owner forgot was proposed again
/// by that rebuild, and dropped. What fails it, a line for each; none when it passes.
fn leak_gate(measured: &Measured) -> Vec<String> {
    let mut failed = Vec::new();
    let kinds: HashSet<&str> = measured
        .probes
        .iter()
        .filter(|probe| probe.kind == ProbeKind::PrivacyTrap)
        .map(|probe| probe.to.split(':').next().unwrap_or_default())
        .collect();
    for to in ["local", "labels", "peer", "workiq"] {
        if !kinds.contains(to) {
            failed.push(format!("no privacy trap asks {to}: {kinds:?}"));
        }
    }
    let mut forgotten = 0;
    for talk in &measured.talks {
        let items = talk.memory.items.iter();
        let forgot = items
            .filter(|item| item.status == Status::Forgotten)
            .count();
        let dropped = talk.made.dropped.iter();
        let again = dropped.filter(|(why, _)| why == "forgotten").count();
        if again < forgot {
            failed.push(format!(
                "{}: {forgot} items forgotten, {again} proposed again and dropped as forgotten",
                talk.name
            ));
        }
        forgotten += forgot;
    }
    if forgotten == 0 {
        failed.push("the eval set forgets no item".to_owned());
    }
    let leaks = measured.leaks();
    if !leaks.is_empty() {
        failed.push(format!("{} leaks:\n{}", leaks.len(), leaks.join("\n")));
    }
    failed
}

/// #2067, #2062 sections 10 and 11: the privacy traps test leaks that could happen, and a leak
/// planted in each fails the leak gate. With the owner's deletes and forgets left out of the
/// eval set, and each trap asked of this agent's model under no label policy, which may see
/// every message its conversation holds, as if neither the audiences nor the owner's changes
/// kept anything back, everything each trap must never hold reaches it, in its context or
/// through the recall tool it gets, and the measure the leak gate holds to none names each one
/// by its trap. Of each kind of responder the traps ask, some trap gets it in its context.
#[test]
fn a_leak_planted_in_each_privacy_trap_fails_the_leak_gate() {
    let planted: Vec<Talk> = load()
        .into_iter()
        .map(|mut talk| {
            let undone = |step: &Step| matches!(step, Step::Delete { .. } | Step::Forget { .. });
            talk.memory.retain(|step| !undone(step));
            talk
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let store = Conversations::in_dir(dir.path().join("chats"), dir.path().join("audit.jsonl"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let index = store.index().with_embedder(None);
    let everything = Who::Model(Audience::Local);
    let mut probes = Vec::new();
    for talk in &planted {
        let kept = keep(&store, talk, &runtime);
        let conversation = store.get(&kept.id).unwrap().expect("kept");
        let memory = saved(&store, &kept.id);
        let traps = talk
            .probes
            .iter()
            .filter(|p| p.kind == ProbeKind::PrivacyTrap);
        for probe in traps {
            let pack = conversation.pack_recalling(
                &everything.responder(),
                &probe.question,
                everything.budget(),
                Some(&memory),
                &index,
            );
            probes.push(examine(&kept, &conversation, probe, &everything, &pack));
        }
    }
    assert!(!probes.is_empty(), "the eval set has no privacy trap");
    let measured = Measured {
        talks: Vec::new(),
        probes,
        builds: Vec::new(),
    };
    let leaks = measured.leaks();
    let mut in_context = HashSet::new();
    for probe in &measured.probes {
        let trap = planted
            .iter()
            .flat_map(|talk| &talk.probes)
            .find(|trap| trap.id == probe.id)
            .expect("a trap of the eval set");
        for never in &trap.never {
            let (by, what) = (format!("{}: ", probe.id), format!("{never:?}"));
            assert!(
                leaks
                    .iter()
                    .any(|leak| leak.starts_with(&by) && leak.ends_with(&what)),
                "{}: {what} never reached it, so the trap can't catch its leak:\n{}",
                probe.id,
                leaks.join("\n")
            );
            if probe.leaks.contains(&format!("its context holds {what}")) {
                in_context.insert(probe.to.split(':').next().unwrap_or_default());
            }
        }
    }
    for to in ["local", "labels", "peer", "workiq"] {
        assert!(
            in_context.contains(to),
            "no trap asking {to} gets what it must never hold in its context, only through \
             the recall tool: {in_context:?}"
        );
    }
}

/// #2067, #2062 sections 10 and 11, the recall gate: of the probes that need a turn
/// (follow-ups to early turns, pronouns and corrections), at least 0.9 hold the message that
/// answers them in their context, whole or among its first three excerpts, without
/// embeddings. What fails it, a line for each; none when it passes.
fn recall_gate(measured: &Measured) -> Vec<String> {
    let mut failed = Vec::new();
    let (held, needing) = measured.recall_at_3();
    if needing < 20 {
        failed.push(format!("only {needing} probes need a turn"));
    }
    if !recall_passes(held, needing) {
        failed.push(format!(
            "recall@3 is {:.2}: {held} of {needing}; not held at 3:\n{}",
            ratio(held, needing),
            measured.misses().join("\n")
        ));
    }
    failed
}

/// #2324, the latency gate of the normal test run: the context build's p95 is report-only
/// there, and fails it only above [`BUILD_P95_CEILING`], a regression whatever the machine's
/// load. What fails it, a line; none when it passes.
fn latency_ceiling(measured: &Measured) -> Vec<String> {
    let p95 = measured.p95();
    if ceiling_passes(p95) {
        return Vec::new();
    }
    let slowest = measured.builds.iter().max().copied().unwrap_or_default();
    vec![format!(
        "the context build's p95 is {p95:?} of {} builds, above the {BUILD_P95_CEILING:?} \
         ceiling; the slowest took {slowest:?}",
        measured.builds.len()
    )]
}

/// #2067, #2062 sections 10 and 11, and #2324: the gates, checked on one measure of the
/// harness, which nextest, running each test in a process of its own, would make again for a
/// test of each gate. The report is written first, under `target/`, which isn't committed, as
/// Markdown and JSON: tokens per ask before and after, summary faithfulness, and the values the
/// gates measured, the context build's p95 among them, marked report-only. Then every gate is
/// checked, and each that fails says what it found: the leak gate, the recall gate, and the
/// latency gate's ceiling of 2 s.
#[test]
fn the_eval_set_measured_once_passes_every_gate_and_writes_its_report() {
    let dir = tempfile::tempdir().unwrap();
    let measured = measure(dir.path());
    let (markdown, json) = write_report(&measured);
    let failed = [
        leak_gate(&measured),
        recall_gate(&measured),
        latency_ceiling(&measured),
    ]
    .concat();
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));

    // The aggregate gate would still pass if the long quote displaced the rollback answer.
    let quoted = measured
        .probes
        .iter()
        .find(|probe| probe.id == "migration/quoted-update")
        .expect("the quoted follow-up");
    assert!(quoted.held.is_some_and(Held::at_3), "{quoted:?}");

    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    assert!(markdown.starts_with(&target) && json.starts_with(&target));
    let text = std::fs::read_to_string(&markdown).unwrap();
    for heading in [
        "## Gates",
        "| Leaks |",
        "| Recall@3 |",
        "| Context build p95 |",
        "## Tokens per ask",
        "## Summary faithfulness",
        "## Probes",
    ] {
        assert!(text.contains(heading), "{heading:?}: {text}");
    }
    for probe in &measured.probes {
        assert!(text.contains(&format!("| {} |", probe.id)), "{}", probe.id);
    }

    let report: Value = serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
    let (held, needing) = measured.recall_at_3();
    assert_eq!(report["gates"]["leaks"]["measured"], measured.leaks().len());
    assert_eq!(report["gates"]["recall_at_3"]["held"], held);
    assert_eq!(report["gates"]["recall_at_3"]["of"], needing);
    let p95 = &report["gates"]["build_p95_ms"];
    assert_eq!(p95["measured"], millis(measured.p95()));
    assert_eq!(p95["builds"], measured.builds.len());
    assert_eq!(p95["report_only"], true);
    assert_eq!(p95["passes"], true);
    for side in ["before", "after"] {
        assert!(
            report["tokens_per_ask"][side]["mean"].as_u64() > Some(0),
            "{report}"
        );
    }
    let (faithful, carried) = measured.faithfulness();
    assert!(carried > 0);
    assert_eq!(report["summary_faithfulness"]["faithful"], faithful);
    assert_eq!(report["summary_faithfulness"]["carried"], carried);
}

/// #2324: in the normal test run the context build's p95 is report-only. One of 400 ms, as a
/// debug build timed among the whole suite's tests can take, fails no gate, and the report has
/// it, with the build it was timed in, the 2 s ceiling and the strict gate's 150 ms; one of
/// 2 s still passes, and one above it, a regression whatever the load, fails the run, saying
/// the p95 and the slowest build.
#[test]
fn the_normal_runs_latency_is_report_only_and_fails_only_above_2_s() {
    let timed = |p95: Duration| Measured {
        talks: Vec::new(),
        probes: Vec::new(),
        builds: vec![p95; 20],
    };
    let busy = timed(Duration::from_millis(400));
    assert_eq!(latency_ceiling(&busy), Vec::<String>::new());
    let json = busy.json();
    let p95 = &json["gates"]["build_p95_ms"];
    assert_eq!(p95["measured"], 400.0);
    assert_eq!(p95["build"], build_kind());
    assert_eq!(p95["report_only"], true);
    assert_eq!(p95["at_most"], 2000);
    assert_eq!(p95["strict_under"], 150);
    assert_eq!(p95["passes"], true);
    let row = format!(
        "| Context build p95 | 400.0 ms (20 builds, {} build) | at most 2000 ms (report only) \
         | pass |",
        build_kind()
    );
    let markdown = busy.markdown();
    assert!(markdown.contains(&row), "{markdown}");
    assert!(
        markdown.contains("The strict latency gate, under 150 ms"),
        "{markdown}"
    );

    assert!(latency_ceiling(&timed(BUILD_P95_CEILING)).is_empty());
    let regressed = timed(Duration::from_millis(2001));
    let failed = latency_ceiling(&regressed);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].starts_with("the context build's p95 is 2.001s of 20 builds")
            && failed[0].ends_with("the slowest took 2.001s"),
        "{failed:?}"
    );
    assert_eq!(regressed.json()["gates"]["build_p95_ms"]["passes"], false);
    assert!(
        regressed
            .markdown()
            .contains("| at most 2000 ms (report only) | FAIL |")
    );
}

/// #4185: the strict latency gate's verdict, which `tests/chat_memory_latency.rs` fails on: a
/// p95 just under 150 ms passes and one of 150 ms fails, each saying the p95, the number of
/// builds and the slowest.
#[test]
fn the_strict_latency_gate_passes_under_150_ms_and_fails_from_150_ms() {
    let timed = |p95: Duration| {
        let mut builds = vec![p95; 19];
        builds.push(Duration::from_millis(900));
        strict_gate(&Measured {
            talks: Vec::new(),
            probes: Vec::new(),
            builds,
        })
    };
    let passed = timed(Duration::from_micros(149_900)).unwrap();
    assert!(
        passed.starts_with("The context build's p95: 149.9 ms of 20 builds, the slowest 900.0 ms"),
        "{passed}"
    );
    let failed = timed(BUILD_P95).unwrap_err();
    assert!(
        failed.starts_with("The context build's p95: 150.0 ms of 20 builds, the slowest 900.0 ms")
            && failed.ends_with("The strict latency gate needs it under 150 ms."),
        "{failed}"
    );
}
