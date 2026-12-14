//! From an idea (#1047): a guided flow from the owner's idea to a spec and a prototype, an
//! architecture and design, and readiness with the implementation plan. Each stage runs
//! playbooks as plans ([`STAGES`]), lands its work through a pull request step when the
//! folder takes them, and waits for the owner's approval before the next one starts: an
//! approval goes on, asking for changes does the stage again at once with the owner's note,
//! and a rejection stops it until the owner redoes it with a note.
//!
//! A flow is a file in the profile's `ideas` folder, written at each change, so it carries
//! on after a restart: a stage's plan resumes with the other plan runs (its run is the
//! same), and an open approval is asked again with the same id. [`drive`] moves one flow
//! along through a [`Host`]: the web UI's runs its plans and asks its owner.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::{ApprovalAsk, CHANGES_ASKED, Delivered};
use crate::attachments::AttachedText;
use crate::images::NewImage;

pub mod preview;

/// A stage of the flow: the playbooks it runs as plans, one after the other.
pub struct StageDef {
    pub key: &'static str,
    pub title: &'static str,
    /// What its work is, in a few words.
    pub about: &'static str,
    pub playbooks: &'static [&'static str],
}

/// The stages, in order.
pub const STAGES: [StageDef; 3] = [
    StageDef {
        key: "spec",
        title: "Spec and prototype",
        about: "user stories, acceptance criteria, the API and a runnable prototype",
        playbooks: &["spec"],
    },
    StageDef {
        key: "design",
        title: "Architecture and design",
        about: "the design package and its diagrams, and the review pack",
        playbooks: &["design"],
    },
    StageDef {
        key: "ready",
        title: "Readiness and the implementation plan",
        about: "the readiness package, then the implementation once readiness is accepted",
        playbooks: &[crate::ready::PLAYBOOK, "implement-spec"],
    },
];

/// The longest problem, users or constraints, in characters.
pub const MAX_FIELD: usize = 4000;
/// The longest note, in characters.
pub const MAX_NOTE: usize = 2000;
/// How long a stage that couldn't start waits before it tries again.
const RETRY: Duration = Duration::from_secs(60);
/// How many looks in a row find a running stage's plan neither running nor saved before
/// the stage counts as stopped.
const GONE_LOOKS: u32 = 3;

/// What the owner wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Idea {
    /// The problem it solves.
    pub problem: String,
    /// Who uses it.
    #[serde(default)]
    pub users: String,
    /// What it must respect: platforms, deadlines, policies.
    #[serde(default)]
    pub constraints: String,
}

/// A new flow: the idea, and where and by whom its work is done.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewFlow {
    pub idea: Idea,
    /// The peer whose folder holds the work, or `#squad`: its members that share the folder
    /// do it.
    pub peer: String,
    pub folder: String,
    /// The squad that reviews the implementation (default `qa`).
    pub reviewers: Option<String>,
    /// The folder's checks the implementation runs (default `test` and `lint`).
    pub test: Option<String>,
    pub lint: Option<String>,
    /// The knowledge topics the stages that write and build put in their prompts
    /// (`context=`, see [`KNOWLEDGE_STEPS`]): none unless the owner picks them.
    pub knowledge: Vec<String>,
    /// The first stage's plan as the owner edited it in the preview (see [`preview`]): its
    /// first attempt runs it in place of the playbook's.
    pub first_plan: Option<String>,
}

/// The steps of the flow's playbooks that get the owner's knowledge topics, by playbook:
/// those that write the spec, the design and the implementation.
pub const KNOWLEDGE_STEPS: [(&str, &str); 3] = [
    ("spec", "spec"),
    ("design", "arch"),
    ("implement-spec", "impl"),
];

/// Where a stage is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Its next plan starts (unless the flow is paused).
    Waiting,
    /// Its plan runs.
    Running,
    /// Its plans passed: it waits for the owner's approval.
    Approving,
    Approved,
    /// The owner rejected it: it waits until they redo it.
    Rejected,
    /// Its plan failed or stopped: it waits until the owner redoes it.
    Failed,
}

/// One of a stage's plan runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRun {
    /// The stage's attempt it belongs to (from 1).
    pub attempt: u32,
    pub playbook: String,
    /// The plan's number, as its card shows it.
    pub plan: u64,
    /// The evidence run.
    pub run: String,
    /// It ends with a pull request step that lands its work in the folder.
    #[serde(default)]
    pub lands: bool,
    /// Its verdict, once it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(default)]
    pub passed: bool,
}

/// A stage of a flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    pub key: String,
    pub title: String,
    pub status: Status,
    /// Attempts started (a redo starts another).
    #[serde(default)]
    pub attempt: u32,
    /// Which of its playbooks runs (or runs next).
    #[serde(default)]
    pub part: usize,
    #[serde(default)]
    pub runs: Vec<StageRun>,
    /// The approval request's id while the owner is asked (asked again with it after a
    /// restart).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<u64>,
    /// The owner's note for the next attempt: what to change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The owner's last answer, as signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Why it failed, or why its plan couldn't start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Who paused a flow, and since when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paused {
    pub by: String,
    pub since_unix: u64,
}

/// A flow from an idea, as kept in its file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flow {
    /// `idea-N`.
    pub id: String,
    pub title: String,
    pub created_unix: u64,
    pub idea: Idea,
    pub peer: String,
    pub folder: String,
    pub reviewers: String,
    #[serde(default = "default_test")]
    pub test: String,
    #[serde(default = "default_lint")]
    pub lint: String,
    /// The knowledge topics the owner picked (see [`NewFlow::knowledge`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub knowledge: Vec<String>,
    /// The first stage's plan as the owner edited it before Start: the stage's first attempt
    /// runs it; doing the stage again plans it from the playbook, with the owner's note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<Paused>,
    pub stages: Vec<Stage>,
}

fn default_test() -> String {
    "test".to_owned()
}

fn default_lint() -> String {
    "lint".to_owned()
}

/// `text` on one line: its words, one space apart.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` on one line as one sentence: ending in one period unless it ends with another mark.
fn sentence(text: &str) -> String {
    let line = one_line(text);
    let line = line.trim_end_matches('.').trim_end();
    if line.ends_with(['?', '!']) {
        line.to_owned()
    } else {
        format!("{line}.")
    }
}

/// The first sentence of `text` (at most 80 characters), for a title.
fn title_of(text: &str) -> String {
    let line = one_line(text);
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let end = chars
        .iter()
        .enumerate()
        .find(|(i, (_, c))| {
            matches!(c, '.' | '?' | '!') && chars.get(i + 1).is_none_or(|(_, next)| *next == ' ')
        })
        .map_or(line.len(), |(_, (at, _))| *at);
    let sentence = line[..end].trim();
    if sentence.chars().count() <= 80 {
        return sentence.to_owned();
    }
    let cut: String = sentence.chars().take(79).collect();
    format!("{}…", cut.trim_end())
}

/// Checks a name a plan uses as a single word (a peer, folder, squad or check).
fn check_word(what: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.contains(char::is_whitespace) {
        bail!("{what} must be a single word");
    }
    crate::profile::validate_name(value)
        .map_err(|_| anyhow!("{what} may only use letters, digits, '-', '_' and '.' (at most 64)"))
}

/// `text`, a plan of `playbook`, with `topics` in the `context=` of its steps that write and
/// build (see [`KNOWLEDGE_STEPS`]), right after each one's peer or squad.
fn with_knowledge(text: &str, playbook: &str, topics: &[String]) -> String {
    let steps: Vec<&str> = KNOWLEDGE_STEPS
        .iter()
        .filter(|(p, _)| *p == playbook)
        .map(|(_, step)| *step)
        .collect();
    let option = format!("context={}", topics.join(","));
    let mut out = String::with_capacity(text.len() + option.len() + 1);
    for line in text.split_inclusive('\n') {
        let (body, end) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        let mut words: Vec<&str> = body.split(' ').collect();
        let target = words.iter().position(|w| w.starts_with(['@', '#']));
        match target {
            Some(at) if steps.contains(&words[0]) => {
                words.insert(at + 1, &option);
                out.push_str(&words.join(" "));
                out.push_str(end);
            }
            _ => out.push_str(line),
        }
    }
    out
}

impl Flow {
    /// A new flow `id` from `new`, its stages waiting, checked.
    pub fn new(id: String, new: NewFlow) -> Result<Self> {
        let idea = Idea {
            problem: new.idea.problem.trim().to_owned(),
            users: new.idea.users.trim().to_owned(),
            constraints: new.idea.constraints.trim().to_owned(),
        };
        if idea.problem.is_empty() {
            bail!("say what problem the idea solves");
        }
        for (what, text) in [
            ("the problem", &idea.problem),
            ("the users", &idea.users),
            ("the constraints", &idea.constraints),
        ] {
            if text.chars().count() > MAX_FIELD {
                bail!("{what} may be at most {MAX_FIELD} characters");
            }
        }
        let peer = new.peer.trim().to_owned();
        let folder = new.folder.trim().to_owned();
        match peer.strip_prefix('#') {
            Some(squad) => check_word("the squad", squad)?,
            None => check_word("the peer", &peer)?,
        }
        check_word("the folder", &folder)?;
        let word = |value: Option<String>, default: &str| {
            value
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };
        let reviewers = word(new.reviewers, "qa");
        let test = word(new.test, "test");
        let lint = word(new.lint, "lint");
        check_word("the reviewers' squad", &reviewers)?;
        check_word("the test check", &test)?;
        check_word("the lint check", &lint)?;
        let mut knowledge: Vec<String> = Vec::new();
        for topic in new.knowledge.iter().map(|t| t.trim()) {
            if topic == "all" {
                bail!("pick the knowledge topics the flow needs, not all of them");
            }
            check_word("a knowledge topic", topic)?;
            if !knowledge.iter().any(|t| t == topic) {
                knowledge.push(topic.to_owned());
            }
        }
        let first_plan = match new.first_plan {
            Some(text) if text.trim().is_empty() => {
                bail!(
                    "the first stage's plan is empty: write its steps, or build the preview again"
                )
            }
            Some(text) => {
                crate::plan::Plan::parse(&text)
                    .map_err(|e| anyhow!("the first stage's plan: {e:#}"))?;
                Some(text)
            }
            None => None,
        };
        let stages = STAGES
            .iter()
            .map(|def| Stage {
                key: def.key.to_owned(),
                title: def.title.to_owned(),
                status: Status::Waiting,
                attempt: 0,
                part: 0,
                runs: Vec::new(),
                approval: None,
                note: None,
                answer: None,
                error: None,
            })
            .collect();
        Ok(Self {
            title: title_of(&idea.problem),
            id,
            created_unix: crate::runs::unix_now(),
            idea,
            peer,
            folder,
            reviewers,
            test,
            lint,
            knowledge,
            first_plan,
            paused: None,
            stages,
        })
    }

    /// The stage the flow is at: the first not approved, none once it is done.
    pub fn current(&self) -> Option<usize> {
        self.stages
            .iter()
            .position(|s| s.status != Status::Approved)
    }

    pub fn done(&self) -> bool {
        self.current().is_none()
    }

    /// What the flow's plans are asked to build for stage `at`: the idea on one line, and
    /// the owner's note on the last attempt. Each part is a sentence; the last one's period is
    /// left to the playbook, which follows it with its own.
    pub fn change(&self, at: usize) -> String {
        let mut change = sentence(&self.idea.problem);
        if !self.idea.users.is_empty() {
            change.push_str(&format!(" Its users: {}", sentence(&self.idea.users)));
        }
        if !self.idea.constraints.is_empty() {
            change.push_str(&format!(
                " Its constraints: {}",
                sentence(&self.idea.constraints)
            ));
        }
        if let Some(note) = self.stages.get(at).and_then(|s| s.note.as_deref()) {
            change.push_str(&format!(
                " The owner's note on the last attempt: {}",
                sentence(note)
            ));
        }
        let change = change.trim_end_matches('.').trim_end();
        // Not a placeholder of the playbook.
        change.replace("{{", "{ {").replace("}}", "} }")
    }

    /// Who does the flow's work in a plan: `@peer`, or `#squad`.
    pub fn target(&self) -> String {
        if self.peer.starts_with('#') {
            self.peer.clone()
        } else {
            format!("@{}", self.peer)
        }
    }

    /// The plan stage `at` runs next (its current part): the owner's edit of the first
    /// stage's plan on its first attempt, else its playbook's (see [`Flow::playbook_plan`]).
    pub fn plan_text(&self, at: usize, lands: bool) -> Result<String> {
        let stage = self.stages.get(at).context("no such stage")?;
        if let (0, 0, 0, Some(text)) = (at, stage.part, stage.attempt, &self.first_plan) {
            return Ok(text.clone());
        }
        self.playbook_plan(at, stage.part, lands)
    }

    /// Part `part` of stage `at`'s plans: its playbook filled in with the flow's idea, peer
    /// (or squad) and folder, ending, if `lands`, with a pull request step that lands the
    /// work in the folder.
    pub fn playbook_plan(&self, at: usize, part: usize, lands: bool) -> Result<String> {
        let def = STAGES.get(at).context("no such stage")?;
        let playbook = def
            .playbooks
            .get(part)
            .context("the stage has no more plans")?;
        let squad = self.peer.strip_prefix('#');
        let vars: BTreeMap<String, String> = [
            ("peer", squad.unwrap_or(&self.peer).to_owned()),
            ("folder", self.folder.clone()),
            ("change", self.change(at)),
            ("change_id", self.id.clone()),
            ("reviewers", self.reviewers.clone()),
            ("test", self.test.clone()),
            ("lint", self.lint.clone()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        let mut text = if squad.is_some() {
            // The steps the playbook gives its peer go to the squad's members.
            let (_, _, template) = crate::playbooks::templates()
                .into_iter()
                .find(|(name, ..)| name == playbook)
                .with_context(|| format!("there is no playbook '{playbook}'"))?;
            let template = template.replace("@{{peer}}", "#{{peer}}");
            crate::playbooks::render_text(playbook, &template, &vars)?
        } else {
            crate::playbooks::render(playbook, &vars)?
        };
        if !self.knowledge.is_empty() {
            text = with_knowledge(&text, playbook, &self.knowledge);
            crate::plan::Plan::parse(&text)?;
        }
        if lands {
            let plan = crate::plan::Plan::parse(&text)?;
            let leaves: Vec<&str> = plan
                .steps
                .iter()
                .filter(|s| !plan.steps.iter().any(|o| o.after.contains(&s.id)))
                .map(|s| s.id.as_str())
                .collect();
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!(
                "land after {} pr {}:{} {}: {}\n",
                leaves.join(","),
                self.target(),
                self.folder,
                def.title,
                self.title
            ));
            crate::plan::Plan::parse(&text)?;
        }
        Ok(text)
    }

    /// The title of stage `at`'s approval request, which the page finds it by.
    pub fn approval_title(&self, at: usize) -> String {
        format!("{} of {}: {}", STAGES[at].title, self.id, self.title)
    }

    /// What the owner is asked when stage `at` is done.
    pub fn approval_ask(&self, at: usize) -> ApprovalAsk {
        let stage = &self.stages[at];
        let mut text = format!(
            "From an idea: {}\nStage {} of {}, {} ({}), attempt {}, is done:",
            one_line(&self.idea.problem),
            at + 1,
            STAGES.len(),
            STAGES[at].title,
            STAGES[at].about,
            stage.attempt
        );
        for run in stage.runs.iter().filter(|r| r.attempt == stage.attempt) {
            text.push_str(&format!(
                "\n- plan {} ({}): {}",
                run.plan,
                run.playbook,
                run.verdict.as_deref().unwrap_or("ended")
            ));
            if !run.lands {
                text.push_str(&format!(
                    " Its work stays on the plan's branches: folder {} on {} doesn't take \
                     pull request steps.",
                    self.folder, self.peer
                ));
            }
        }
        let next = match STAGES.get(at + 1) {
            Some(next) => format!("Approve to start {}.", next.title),
            None => "Approve to finish the flow.".to_owned(),
        };
        text.push_str(&format!(
            "\n{next} Ask for changes to do this stage again with your note; reject to stop \
             here until you redo it."
        ));
        ApprovalAsk {
            title: self.approval_title(at),
            text,
            preview: BTreeMap::new(),
            changes: true,
        }
    }

    /// Where the flow is, in words.
    pub fn status_text(&self) -> String {
        let Some(at) = self.current() else {
            return "done: every stage is approved".to_owned();
        };
        let stage = &self.stages[at];
        let what = match stage.status {
            Status::Waiting => match &stage.error {
                Some(error) => format!("waiting to start ({error})"),
                None => "starting".to_owned(),
            },
            Status::Running => match stage.runs.last() {
                Some(run) => format!("running plan {} ({})", run.plan, run.playbook),
                None => "running".to_owned(),
            },
            Status::Approving => "waiting for your approval".to_owned(),
            Status::Approved => "approved".to_owned(),
            Status::Rejected => format!(
                "rejected{}: redo it with a note",
                stage
                    .note
                    .as_deref()
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default()
            ),
            Status::Failed => format!(
                "failed{}: redo it",
                stage
                    .error
                    .as_deref()
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default()
            ),
        };
        let paused = if self.paused.is_some() {
            " (paused)"
        } else {
            ""
        };
        format!("{}: {what}{paused}", stage.title)
    }

    /// The flow as the page shows it: as kept, with each stage's playbooks, what it does,
    /// and while the owner is asked, its approval request's title and id (`open` finds an
    /// open request by its title).
    pub fn view(&self, open: impl Fn(&str) -> Option<u64>) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or_default();
        let status = match self.current() {
            None => "done",
            Some(_) if self.paused.is_some() => "paused",
            Some(at) => match self.stages[at].status {
                Status::Waiting | Status::Running => "running",
                Status::Approving => "approving",
                Status::Approved => "done",
                Status::Rejected => "rejected",
                Status::Failed => "failed",
            },
        };
        value["status"] = json!(status);
        value["summary"] = json!(self.status_text());
        value["current"] = json!(self.current());
        if let Some(stages) = value["stages"].as_array_mut() {
            for (at, stage) in stages.iter_mut().enumerate() {
                let def = &STAGES[at];
                stage["about"] = json!(def.about);
                stage["playbooks"] = json!(def.playbooks);
                if self.stages[at].status == Status::Approving {
                    let title = self.approval_title(at);
                    stage["approval_request"] = json!(open(&title));
                    stage["approval_title"] = json!(title);
                }
            }
        }
        value
    }
}

/// The owner's note in a signed approval answer (`Rejected by NAME: note`).
fn note_of(answer: &str) -> Option<String> {
    answer
        .split_once(": ")
        .map(|(_, note)| note.trim().to_owned())
        .filter(|note| !note.is_empty())
}

/// The profile's flows, each in its file, changed under one lock.
pub struct Ideas {
    dir: PathBuf,
    lock: Mutex<()>,
    /// The flows a [`drive`] moves along here.
    driving: Mutex<HashSet<String>>,
}

impl Ideas {
    /// The flows kept in `dir` (a profile's `ideas` folder).
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            lock: Mutex::new(()),
            driving: Mutex::new(HashSet::new()),
        }
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        let n = id
            .strip_prefix("idea-")
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .with_context(|| format!("there is no idea {id}"))?;
        Ok(self.dir.join(format!("idea-{n}.json")))
    }

    fn read(path: &Path) -> Result<Flow> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    fn write(&self, flow: &Flow) -> Result<()> {
        let path = self.path(&flow.id)?;
        crate::store::write_atomic(&path, &serde_json::to_vec_pretty(flow)?)
    }

    /// Flow `id`, if there is one.
    pub fn get(&self, id: &str) -> Result<Option<Flow>> {
        let path = self.path(id)?;
        if !path.is_file() {
            return Ok(None);
        }
        Self::read(&path).map(Some)
    }

    /// Every flow, newest first (a file that can't be read is left out).
    pub fn list(&self) -> Vec<Flow> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut flows: Vec<Flow> = entries
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("idea-") && n.ends_with(".json"))
            })
            .filter_map(|e| Self::read(&e.path()).ok())
            .collect();
        flows.sort_by_key(|f| {
            std::cmp::Reverse(
                f.id.trim_start_matches("idea-")
                    .parse::<u64>()
                    .unwrap_or_default(),
            )
        });
        flows
    }

    /// Saves a new flow from `new`, under the next free id.
    pub fn create(&self, new: NewFlow) -> Result<Flow> {
        let _held = self.lock.lock().unwrap();
        let next = self
            .list()
            .iter()
            .filter_map(|f| f.id.trim_start_matches("idea-").parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let flow = Flow::new(format!("idea-{next}"), new)?;
        self.write(&flow)?;
        Ok(flow)
    }

    /// Deletes flow `id` (one whose first plan couldn't start), with the images and attachments
    /// sent with its problem.
    pub fn remove(&self, id: &str) -> Result<()> {
        let _held = self.lock.lock().unwrap();
        let path = self.path(id)?;
        // Its images first: should that fail, the flow is still there to delete.
        self.images().remove(id)?;
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))
    }

    /// The images sent with the flows' problems, beside them, by flow id, and the text of the
    /// documents, topics and links attached to them (#1840): they go when their flow does (see
    /// [`crate::images`]).
    pub fn images(&self) -> crate::images::ImageStore {
        crate::images::ImageStore::new(self.dir.join("images"))
    }

    /// The images the steps of `flow`'s stage plan `text` carry (#1401), by step id: its
    /// problem's, for the steps that start the plan from the idea (its first steps a model
    /// runs); none for the others, and none at all when it has none. Never in the plan's
    /// text, so never posted to the tracker.
    pub fn stage_images(&self, flow: &Flow, text: &str) -> Result<BTreeMap<String, Vec<NewImage>>> {
        let store = self.images();
        let told = store.list(&flow.id)?;
        if told.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut images = Vec::with_capacity(told.len());
        for at in 0..told.len() {
            let (image, data) = store
                .read(&flow.id, at)?
                .with_context(|| format!("an image of {} is gone", flow.id))?;
            images.push(NewImage::new(image.name, data));
        }
        let plan = crate::plan::Plan::parse(text)?;
        Ok(plan
            .steps
            .iter()
            .filter(|step| step.after.is_empty() && step.runs_model())
            .map(|step| (step.id.clone(), images.clone()))
            .collect())
    }

    /// The documents, topics and links the steps of `flow`'s stage plan `text` carry (#1840),
    /// by step id, as its images go (see [`Ideas::stage_images`]): those attached to its
    /// problem, for the steps that start the plan from the idea; none for the others, and none
    /// at all when it has none. Never in the plan's text, so never posted to the tracker.
    pub fn stage_attachments(
        &self,
        flow: &Flow,
        text: &str,
    ) -> Result<BTreeMap<String, Vec<AttachedText>>> {
        let attached = self.images().attached(&flow.id)?;
        if attached.is_empty() {
            return Ok(BTreeMap::new());
        }
        let plan = crate::plan::Plan::parse(text)?;
        Ok(plan
            .steps
            .iter()
            .filter(|step| step.after.is_empty() && step.runs_model())
            .map(|step| (step.id.clone(), attached.clone()))
            .collect())
    }

    /// Changes flow `id` with `change` under the lock, and saves it if `change` succeeds.
    pub fn update<T>(&self, id: &str, change: impl FnOnce(&mut Flow) -> Result<T>) -> Result<T> {
        let _held = self.lock.lock().unwrap();
        let path = self.path(id)?;
        if !path.is_file() {
            bail!("there is no idea {id}");
        }
        let mut flow = Self::read(&path)?;
        let out = change(&mut flow)?;
        self.write(&flow)?;
        Ok(out)
    }

    /// Pauses flow `id` for `by`: no stage or plan of it starts until it is resumed. The
    /// plan running, if one is, to pause too.
    pub fn pause(&self, id: &str, by: &str) -> Result<Option<u64>> {
        self.update(id, |flow| {
            if flow.done() {
                bail!("{id} is done");
            }
            if flow.paused.is_some() {
                bail!("{id} is already paused");
            }
            flow.paused = Some(Paused {
                by: by.to_owned(),
                since_unix: crate::runs::unix_now(),
            });
            Ok(running_plan(flow))
        })
    }

    /// Resumes flow `id` where it left off. The plan running, if one is, to resume too.
    pub fn resume(&self, id: &str) -> Result<Option<u64>> {
        self.update(id, |flow| {
            if flow.paused.take().is_none() {
                bail!("{id} isn't paused");
            }
            Ok(running_plan(flow))
        })
    }

    /// Does the current stage of flow `id`, rejected or failed, again: with `note`, what to
    /// change (else the note of its rejection).
    pub fn redo(&self, id: &str, note: &str) -> Result<()> {
        let note = note.trim();
        if note.chars().count() > MAX_NOTE {
            bail!("a note may be at most {MAX_NOTE} characters");
        }
        self.update(id, |flow| {
            let at = flow.current().with_context(|| format!("{id} is done"))?;
            let stage = &mut flow.stages[at];
            if !matches!(stage.status, Status::Rejected | Status::Failed) {
                bail!(
                    "{} isn't rejected or failed: only those are redone",
                    stage.title
                );
            }
            if !note.is_empty() {
                stage.note = Some(note.to_owned());
            }
            stage.status = Status::Waiting;
            stage.part = 0;
            stage.error = None;
            stage.approval = None;
            Ok(())
        })
    }

    /// Marks flow `id` as moved along by a [`drive`] here: false if one already does.
    pub fn begin_driving(&self, id: &str) -> bool {
        self.driving.lock().unwrap().insert(id.to_owned())
    }

    pub fn end_driving(&self, id: &str) {
        self.driving.lock().unwrap().remove(id);
    }
}

/// The plan the flow's current stage runs, if it runs one.
fn running_plan(flow: &Flow) -> Option<u64> {
    let stage = &flow.stages[flow.current()?];
    (stage.status == Status::Running)
        .then(|| stage.runs.last().map(|r| r.plan))
        .flatten()
}

/// How a plan run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    pub passed: bool,
    pub cancelled: bool,
    pub verdict: String,
}

/// What a flow needs of the agent: to run plans, to learn how they ended and to ask the
/// owner (the web UI's agent; a fake one in tests).
#[async_trait::async_trait]
pub trait Host: Send + Sync {
    /// Whether `peer`'s folder `folder` takes pull request steps from this agent.
    fn takes_pull_requests(&self, peer: &str, folder: &str) -> bool;
    /// Starts plan `text`, whose steps carry `images` and `attached` (the text of documents,
    /// topics and links), by step id (see [`Ideas::stage_images`] and
    /// [`Ideas::stage_attachments`]): its number and its run's id.
    async fn start(
        &self,
        text: String,
        images: BTreeMap<String, Vec<NewImage>>,
        attached: BTreeMap<String, Vec<AttachedText>>,
    ) -> std::result::Result<(u64, String), String>;
    /// How run `run` ended, once it is saved.
    fn ended(&self, run: &str) -> Option<RunEnd>;
    /// How long run `run` took, in seconds, once it is saved: what a flow's preview says a
    /// stage takes (see [`preview`]).
    fn took(&self, _run: &str) -> Option<u64> {
        None
    }
    /// Whether plan `plan` runs here.
    fn running(&self, plan: u64) -> bool;
    /// A new id for an approval request.
    fn new_id(&self) -> u64;
    /// Asks the owner `ask` as request `id`; `again`: asked before (before a restart).
    async fn ask(&self, id: u64, ask: ApprovalAsk, again: bool) -> Result<Delivered>;
    /// Waits a little, or until something changed.
    async fn wait(&self);
    /// Flow `id` changed: pages show it again.
    fn changed(&self, id: &str);
}

/// Starts the current stage's next plan of flow `id`: what is wrong if it can't (kept on the
/// stage).
pub async fn start_stage(ideas: &Ideas, id: &str, host: &dyn Host) -> Result<(), String> {
    let flow = ideas
        .get(id)
        .map_err(|e| format!("{e:#}"))?
        .ok_or_else(|| format!("there is no idea {id}"))?;
    let at = flow.current().ok_or_else(|| format!("{id} is done"))?;
    let lands = host.takes_pull_requests(&flow.peer, &flow.folder);
    let stage = &flow.stages[at];
    let playbook = STAGES[at].playbooks[stage.part].to_owned();
    let started = match flow.plan_text(at, lands) {
        Ok(text) => match (
            ideas.stage_images(&flow, &text),
            ideas.stage_attachments(&flow, &text),
        ) {
            (Ok(images), Ok(attached)) => host.start(text, images, attached).await,
            (Err(e), _) => Err(format!("its images: {e:#}")),
            (_, Err(e)) => Err(format!("its attachments: {e:#}")),
        },
        Err(e) => Err(format!("{e:#}")),
    };
    let result = match started {
        Ok((plan, run)) => ideas.update(id, |flow| {
            let stage = &mut flow.stages[at];
            if stage.part == 0 {
                stage.attempt += 1;
            }
            stage.status = Status::Running;
            stage.error = None;
            stage.runs.push(StageRun {
                attempt: stage.attempt,
                playbook,
                plan,
                run,
                lands,
                verdict: None,
                passed: false,
            });
            Ok(Ok(()))
        }),
        Err(error) => ideas.update(id, |flow| {
            flow.stages[at].error = Some(format!("its plan couldn't start: {error}"));
            Ok(Err(error))
        }),
    };
    host.changed(id);
    result.map_err(|e| format!("{e:#}"))?
}

/// Moves flow `id` along until it is done or gone: starts its stages' plans, follows them
/// to their end, and asks the owner to approve each stage. Run it once per flow (see
/// [`Ideas::begin_driving`]); after a restart it carries on from the flow's file.
pub async fn drive(ideas: &Ideas, id: &str, host: &dyn Host) {
    let mut retry_at: Option<Instant> = None;
    let mut gone = 0;
    loop {
        let flow = match ideas.get(id) {
            Ok(Some(flow)) => flow,
            Ok(None) => return,
            Err(e) => {
                eprintln!("{id}: {e:#}");
                return;
            }
        };
        let Some(at) = flow.current() else { return };
        let stage = &flow.stages[at];
        match stage.status {
            Status::Waiting => {
                if flow.paused.is_some() || retry_at.is_some_and(|t| Instant::now() < t) {
                    host.wait().await;
                } else if start_stage(ideas, id, host).await.is_ok() {
                    retry_at = None;
                } else {
                    retry_at = Some(Instant::now() + RETRY);
                }
            }
            Status::Running => {
                let Some(run) = stage.runs.last() else {
                    let _ = ideas.update(id, |flow| {
                        flow.stages[at].status = Status::Waiting;
                        Ok(())
                    });
                    continue;
                };
                if let Some(end) = host.ended(&run.run) {
                    gone = 0;
                    let saved = ideas.update(id, |flow| {
                        finish_run(flow, at, &end);
                        Ok(())
                    });
                    if saved.is_err() {
                        return;
                    }
                    host.changed(id);
                } else if host.running(run.plan) {
                    gone = 0;
                    host.wait().await;
                } else {
                    gone += 1;
                    if gone >= GONE_LOOKS {
                        gone = 0;
                        let plan = run.plan;
                        let _ = ideas.update(id, |flow| {
                            let stage = &mut flow.stages[at];
                            stage.status = Status::Failed;
                            stage.error = Some(format!(
                                "plan {plan} stopped without saving its run: redo the stage"
                            ));
                            Ok(())
                        });
                        host.changed(id);
                    } else {
                        host.wait().await;
                    }
                }
            }
            Status::Approving => {
                if flow.paused.is_some() || retry_at.is_some_and(|t| Instant::now() < t) {
                    host.wait().await;
                    continue;
                }
                let again = stage.approval.is_some();
                let request = match stage.approval {
                    Some(request) => request,
                    None => {
                        let request = host.new_id();
                        let kept = ideas.update(id, |flow| {
                            flow.stages[at].approval = Some(request);
                            Ok(())
                        });
                        if kept.is_err() {
                            return;
                        }
                        request
                    }
                };
                host.changed(id);
                match host.ask(request, flow.approval_ask(at), again).await {
                    Ok(answer) => {
                        retry_at = None;
                        let _ = ideas.update(id, |flow| {
                            answered(flow, at, request, &answer);
                            Ok(())
                        });
                        host.changed(id);
                    }
                    Err(e) => {
                        let _ = ideas.update(id, |flow| {
                            flow.stages[at].error =
                                Some(format!("the owner couldn't be asked: {e:#}"));
                            Ok(())
                        });
                        retry_at = Some(Instant::now() + RETRY);
                        host.changed(id);
                    }
                }
            }
            Status::Approved | Status::Rejected | Status::Failed => host.wait().await,
        }
    }
}

/// Stage `at`'s plan ended as `end`: the stage's next plan, its approval, or its failure.
fn finish_run(flow: &mut Flow, at: usize, end: &RunEnd) {
    let stage = &mut flow.stages[at];
    if stage.status != Status::Running {
        return;
    }
    if let Some(run) = stage.runs.last_mut() {
        run.verdict = Some(end.verdict.clone());
        run.passed = end.passed;
    }
    if end.passed {
        if stage.part + 1 < STAGES[at].playbooks.len() {
            stage.part += 1;
            stage.status = Status::Waiting;
        } else {
            stage.status = Status::Approving;
            stage.approval = None;
        }
        stage.error = None;
    } else {
        stage.status = Status::Failed;
        stage.error = Some(if end.cancelled {
            format!("its plan was cancelled: {}", end.verdict)
        } else {
            format!("its plan didn't pass: {}", end.verdict)
        });
    }
}

/// The owner answered request `request` of stage `at` with `answer`.
fn answered(flow: &mut Flow, at: usize, request: u64, answer: &Delivered) {
    let stage = &mut flow.stages[at];
    if stage.status != Status::Approving || stage.approval != Some(request) {
        return;
    }
    stage.approval = None;
    stage.error = None;
    stage.answer = Some(answer.output.clone());
    if answer.ok {
        stage.status = Status::Approved;
        stage.note = None;
    } else if answer.output.starts_with(CHANGES_ASKED) {
        // Done again at once, with what to change.
        stage.note = note_of(&answer.output);
        stage.status = Status::Waiting;
        stage.part = 0;
    } else {
        stage.note = note_of(&answer.output);
        stage.status = Status::Rejected;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::sync::oneshot;

    /// The agent as a flow sees it, with a fake model: its plans run until the test ends
    /// them, and the owner answers what the test says.
    #[derive(Default)]
    struct FakeHost {
        next: AtomicU64,
        started: Mutex<Vec<(u64, String, String)>>,
        /// The images each plan started with, by step.
        images: Mutex<Vec<BTreeMap<String, Vec<NewImage>>>>,
        /// The attachments each plan started with, by step.
        attached: Mutex<Vec<BTreeMap<String, Vec<AttachedText>>>>,
        ended: Mutex<HashMap<String, RunEnd>>,
        running: Mutex<HashSet<u64>>,
        asked: Mutex<Vec<(u64, ApprovalAsk, bool)>>,
        answers: Mutex<HashMap<u64, oneshot::Sender<Delivered>>>,
    }

    impl FakeHost {
        fn starting_at(first: u64) -> Self {
            let host = Self::default();
            host.next.store(first, Ordering::Relaxed);
            host
        }

        fn starts(&self) -> Vec<(u64, String, String)> {
            self.started.lock().unwrap().clone()
        }

        /// The model's work on plan `plan` is done: its run is saved as passed (or not).
        fn end(&self, run: &str, plan: u64, passed: bool) {
            self.ended.lock().unwrap().insert(
                run.to_owned(),
                RunEnd {
                    passed,
                    cancelled: false,
                    verdict: if passed {
                        "PASSED: every claim proven".to_owned()
                    } else {
                        "FAILED: SPEC-1 unverified".to_owned()
                    },
                },
            );
            self.running.lock().unwrap().remove(&plan);
        }

        fn asks(&self) -> Vec<(u64, ApprovalAsk, bool)> {
            self.asked.lock().unwrap().clone()
        }

        fn open(&self) -> Vec<u64> {
            self.answers.lock().unwrap().keys().copied().collect()
        }

        /// The owner answers request `id` with `output`.
        fn answer(&self, id: u64, ok: bool, output: &str) {
            let reply = self.answers.lock().unwrap().remove(&id).expect("asked");
            let _ = reply.send(Delivered {
                ok,
                output: output.to_owned(),
                ..Delivered::default()
            });
        }
    }

    #[async_trait::async_trait]
    impl Host for FakeHost {
        fn takes_pull_requests(&self, _peer: &str, folder: &str) -> bool {
            folder == "app"
        }

        async fn start(
            &self,
            text: String,
            images: BTreeMap<String, Vec<NewImage>>,
            attached: BTreeMap<String, Vec<AttachedText>>,
        ) -> std::result::Result<(u64, String), String> {
            crate::plan::Plan::parse(&text).map_err(|e| format!("{e:#}"))?;
            let plan = self.next.fetch_add(1, Ordering::Relaxed);
            let run = format!("run-{plan}");
            self.running.lock().unwrap().insert(plan);
            self.started.lock().unwrap().push((plan, run.clone(), text));
            self.images.lock().unwrap().push(images);
            self.attached.lock().unwrap().push(attached);
            Ok((plan, run))
        }

        fn ended(&self, run: &str) -> Option<RunEnd> {
            self.ended.lock().unwrap().get(run).cloned()
        }

        fn running(&self, plan: u64) -> bool {
            self.running.lock().unwrap().contains(&plan)
        }

        fn new_id(&self) -> u64 {
            self.next.fetch_add(1, Ordering::Relaxed)
        }

        async fn ask(&self, id: u64, ask: ApprovalAsk, again: bool) -> Result<Delivered> {
            let (reply, answer) = oneshot::channel();
            self.answers.lock().unwrap().insert(id, reply);
            self.asked.lock().unwrap().push((id, ask, again));
            answer.await.map_err(|_| anyhow!("the agent stopped"))
        }

        async fn wait(&self) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        fn changed(&self, _id: &str) {}
    }

    fn idea() -> NewFlow {
        NewFlow {
            idea: Idea {
                problem: "Shoppers can't find their past orders. They call support instead."
                    .to_owned(),
                users: "Shoppers on the web store".to_owned(),
                constraints: "No new database".to_owned(),
            },
            peer: "alice".to_owned(),
            folder: "app".to_owned(),
            reviewers: None,
            test: None,
            lint: None,
            knowledge: Vec::new(),
            first_plan: None,
        }
    }

    /// Waits until `done` holds, or fails the test after 10 seconds.
    async fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn flow(ideas: &Ideas, id: &str) -> Flow {
        ideas.get(id).unwrap().unwrap()
    }

    /// Waits until stage `stage` of flow `id` runs its `n`th plan, as its file says: that
    /// plan's number, run and text.
    async fn running(
        ideas: &Ideas,
        host: &FakeHost,
        id: &str,
        stage: usize,
        n: usize,
    ) -> (u64, String, String) {
        until("the stage's plan", || {
            let flow = flow(ideas, id);
            flow.stages[stage].status == Status::Running && flow.stages[stage].runs.len() == n
        })
        .await;
        let run = flow(ideas, id).stages[stage].runs[n - 1].clone();
        let text = host
            .starts()
            .into_iter()
            .find(|(plan, ..)| *plan == run.plan)
            .map(|(.., text)| text)
            .unwrap_or_default();
        (run.plan, run.run, text)
    }

    fn spawn_driver(
        ideas: &Arc<Ideas>,
        id: &str,
        host: &Arc<FakeHost>,
    ) -> tokio::task::JoinHandle<()> {
        let (ideas, id, host) = (ideas.clone(), id.to_owned(), host.clone());
        tokio::spawn(async move { drive(&ideas, &id, host.as_ref()).await })
    }

    #[tokio::test]
    async fn an_idea_goes_through_the_stages_in_order_waiting_for_each_approval() {
        let dir = tempfile::tempdir().unwrap();
        let ideas = Arc::new(Ideas::new(dir.path().join("ideas")));
        let host = Arc::new(FakeHost::starting_at(100));
        let created = ideas.create(idea()).unwrap();
        assert_eq!(created.id, "idea-1");
        assert_eq!(created.title, "Shoppers can't find their past orders");
        let driver = spawn_driver(&ideas, &created.id, &host);

        // Stage 1: the spec playbook with the idea, landed by a pull request step.
        let (plan, run, text) = running(&ideas, &host, "idea-1", 0, 1).await;
        assert!(text.contains("spec @alice:app"), "{text}");
        assert!(
            text.contains(
                "Shoppers can't find their past orders. They call support instead. Its users: \
                 Shoppers on the web store. Its constraints: No new database."
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "land after product-ok,tech-ok pr @alice:app Spec and prototype: Shoppers can't \
                 find their past orders"
            ),
            "{text}"
        );
        let at = flow(&ideas, "idea-1");
        assert!(at.stages[0].runs[0].lands);
        assert_eq!(at.stages[0].attempt, 1);
        assert_eq!(at.stages[1].status, Status::Waiting);
        host.end(&run, plan, true);

        // It waits for the owner: nothing of the design starts before the approval.
        until("the spec's approval", || host.asks().len() == 1).await;
        let (request, ask, again) = host.asks()[0].clone();
        assert!(!again);
        assert!(ask.changes);
        assert_eq!(
            ask.title,
            "Spec and prototype of idea-1: Shoppers can't find their past orders"
        );
        assert!(
            ask.text
                .contains("Approve to start Architecture and design."),
            "{}",
            ask.text
        );
        assert!(
            ask.text.contains("PASSED: every claim proven"),
            "{}",
            ask.text
        );
        let at = flow(&ideas, "idea-1");
        assert_eq!(at.stages[0].status, Status::Approving);
        assert_eq!(at.stages[0].approval, Some(request));
        let view = at.view(|title| (title == ask.title).then_some(7));
        assert_eq!(view["status"], "approving");
        assert_eq!(view["stages"][0]["approval_request"], 7);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(host.starts().len(), 1, "the design waits for the approval");
        host.answer(request, true, "Approved by boss");

        // Stage 2: the design playbook.
        let (plan, run, text) = running(&ideas, &host, "idea-1", 1, 1).await;
        assert!(text.contains("arch @alice:app"), "{text}");
        assert!(
            text.contains("land after lt-review pr @alice:app Architecture and design:"),
            "{text}"
        );
        let at = flow(&ideas, "idea-1");
        assert_eq!(at.stages[0].status, Status::Approved);
        assert_eq!(at.stages[0].answer.as_deref(), Some("Approved by boss"));
        host.end(&run, plan, true);
        until("the design's approval", || host.asks().len() == 2).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(host.starts().len(), 2, "readiness waits for the approval");
        host.answer(host.asks()[1].0, true, "Approved by boss");

        // Stage 3: readiness, then the implementation once readiness passed, then the
        // owner's approval of both.
        let (plan, run, text) = running(&ideas, &host, "idea-1", 2, 1).await;
        assert!(
            text.contains("fill @alice:app skill=production-readiness"),
            "{text}"
        );
        host.end(&run, plan, true);
        let (plan, run, text) = running(&ideas, &host, "idea-1", 2, 2).await;
        assert!(text.contains("impl @alice:app"), "{text}");
        assert!(text.contains("verify after impl #qa:app"), "{text}");
        assert!(
            text.contains("verify=test,lint,spec:api,spec:trace"),
            "{text}"
        );
        assert_eq!(host.asks().len(), 2, "readiness alone isn't the stage");
        host.end(&run, plan, true);
        until("the last approval", || host.asks().len() == 3).await;
        let (request, ask, _) = host.asks()[2].clone();
        assert!(
            ask.text.contains("Approve to finish the flow."),
            "{}",
            ask.text
        );
        assert!(ask.text.contains("(readiness)") && ask.text.contains("(implement-spec)"));
        host.answer(request, true, "Approved by boss");
        tokio::time::timeout(Duration::from_secs(10), driver)
            .await
            .expect("the flow ends once done")
            .unwrap();
        let done = flow(&ideas, "idea-1");
        assert!(done.done());
        assert!(
            done.stages
                .iter()
                .all(|s| s.status == Status::Approved && s.attempt == 1)
        );
        assert_eq!(done.view(|_| None)["status"], "done");
        assert_eq!(host.starts().len(), 4);
    }

    #[tokio::test]
    async fn a_rejected_stage_is_redone_with_the_owners_note() {
        let dir = tempfile::tempdir().unwrap();
        let ideas = Arc::new(Ideas::new(dir.path().join("ideas")));
        let host = Arc::new(FakeHost::starting_at(1));
        let id = ideas.create(idea()).unwrap().id;
        let driver = spawn_driver(&ideas, &id, &host);
        let (plan, run, _) = running(&ideas, &host, &id, 0, 1).await;
        host.end(&run, plan, true);
        until("the approval", || host.asks().len() == 1).await;

        // Rejected: the stage stops there, and nothing starts until the owner redoes it.
        host.answer(
            host.asks()[0].0,
            false,
            "Rejected by boss: the prototype has no order search",
        );
        until("the rejection", || {
            flow(&ideas, &id).stages[0].status == Status::Rejected
        })
        .await;
        let rejected = flow(&ideas, &id);
        assert_eq!(
            rejected.stages[0].note.as_deref(),
            Some("the prototype has no order search")
        );
        assert_eq!(rejected.view(|_| None)["status"], "rejected");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(host.starts().len(), 1);
        assert!(ideas.redo("idea-9", "").is_err());

        // Redone with the owner's note: the spec plan again, asked to change what they said.
        ideas
            .redo(&id, "Add a search by order number to the prototype")
            .unwrap();
        let (plan, run, text) = running(&ideas, &host, &id, 0, 2).await;
        assert!(text.contains("spec @alice:app"), "{text}");
        assert!(
            text.contains(
                "The owner's note on the last attempt: Add a search by order number to the \
                 prototype"
            ),
            "{text}"
        );
        let again = flow(&ideas, &id);
        assert_eq!(again.stages[0].attempt, 2);
        assert_eq!(again.stages[0].runs[1].attempt, 2);
        assert!(
            ideas.redo(&id, "again").is_err(),
            "a running stage isn't redone"
        );

        // Asking for changes does it again at once, with that note.
        host.end(&run, plan, true);
        until("the second approval", || host.asks().len() == 2).await;
        host.answer(
            host.asks()[1].0,
            false,
            "Changes asked for by boss: show the order's status too",
        );
        let (plan, run, text) = running(&ideas, &host, &id, 0, 3).await;
        assert!(
            text.contains("The owner's note on the last attempt: show the order's status too"),
            "{text}"
        );
        assert_eq!(flow(&ideas, &id).stages[0].attempt, 3);

        // A plan that fails stops the stage too, until it is redone.
        host.end(&run, plan, false);
        until("the failure", || {
            flow(&ideas, &id).stages[0].status == Status::Failed
        })
        .await;
        let failed = flow(&ideas, &id);
        let error = failed.stages[0].error.as_deref().unwrap();
        assert!(error.contains("FAILED: SPEC-1 unverified"), "{error}");
        ideas.redo(&id, "").unwrap();
        let (.., text) = running(&ideas, &host, &id, 0, 4).await;
        assert!(
            text.contains("show the order's status too"),
            "an empty note keeps the last one: {text}"
        );
        driver.abort();
    }

    #[tokio::test]
    async fn the_flow_carries_on_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let ideas = Arc::new(Ideas::new(dir.path().join("ideas")));
        let host = Arc::new(FakeHost::starting_at(1));
        let id = ideas.create(idea()).unwrap().id;
        let driver = spawn_driver(&ideas, &id, &host);
        let (plan, run, _) = running(&ideas, &host, &id, 0, 1).await;

        // The agent stops while the plan runs; the plan ends after it restarts (plans
        // resume with the same run).
        driver.abort();
        let _ = driver.await;
        let ideas = Arc::new(Ideas::new(dir.path().join("ideas")));
        let after = Arc::new(FakeHost::starting_at(50));
        after.running.lock().unwrap().insert(plan);
        let driver = spawn_driver(&ideas, &id, &after);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(after.starts().is_empty(), "its plan isn't started again");
        assert!(after.asks().is_empty());
        assert_eq!(flow(&ideas, &id).stages[0].status, Status::Running);
        after.end(&run, plan, true);
        until("the approval", || after.asks().len() == 1).await;
        let (request, ask, again) = after.asks()[0].clone();
        assert!(!again);

        // It stops again with the owner asked; after the restart it asks again with the
        // same request, and goes on once they answer.
        driver.abort();
        let _ = driver.await;
        let ideas = Arc::new(Ideas::new(dir.path().join("ideas")));
        let restarted = Arc::new(FakeHost::starting_at(80));
        let driver = spawn_driver(&ideas, &id, &restarted);
        until("the approval asked again", || {
            restarted.open() == vec![request]
        })
        .await;
        let (asked, ask_again, rejoined) = restarted.asks()[0].clone();
        assert_eq!(asked, request);
        assert!(rejoined, "asked again with the same request");
        assert_eq!(ask_again, ask);
        restarted.answer(request, true, "Approved by boss");
        let (plan, run, text) = running(&ideas, &restarted, &id, 1, 1).await;
        assert!(text.contains("arch @alice:app"), "{text}");
        assert_eq!(restarted.starts().len(), 1);

        // Paused, it starts and asks nothing more; resumed, it goes on.
        assert_eq!(ideas.pause(&id, "you").unwrap(), Some(plan));
        assert!(ideas.pause(&id, "you").is_err());
        restarted.end(&run, plan, true);
        until("the design passed", || {
            flow(&ideas, &id).stages[1].status == Status::Approving
        })
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(restarted.asks().len(), 1, "a paused flow asks nothing");
        assert_eq!(flow(&ideas, &id).view(|_| None)["status"], "paused");
        assert_eq!(ideas.resume(&id).unwrap(), None);
        assert!(ideas.resume(&id).is_err());
        until("the design's approval", || restarted.asks().len() == 2).await;
        driver.abort();
    }

    #[test]
    fn a_stage_whose_plan_was_cancelled_fails_until_it_is_redone() {
        let mut flow = Flow::new("idea-1".to_owned(), idea()).unwrap();
        flow.stages[0].status = Status::Running;
        flow.stages[0].attempt = 1;
        flow.stages[0].runs.push(StageRun {
            attempt: 1,
            playbook: "spec".to_owned(),
            plan: 4,
            run: "r".to_owned(),
            lands: false,
            verdict: None,
            passed: false,
        });
        let end = RunEnd {
            passed: false,
            cancelled: true,
            verdict: "CANCELLED".to_owned(),
        };
        finish_run(&mut flow, 0, &end);
        assert_eq!(flow.stages[0].status, Status::Failed);
        let error = flow.stages[0].error.as_deref().unwrap();
        assert!(error.starts_with("its plan was cancelled"), "{error}");
        assert!(flow.status_text().starts_with("Spec and prototype: failed"));
        assert!(
            flow.approval_ask(0)
                .text
                .contains("doesn't take pull request steps")
        );
    }

    #[test]
    fn a_new_flow_needs_a_problem_and_single_word_names() {
        let mut new = idea();
        new.idea.problem = "  ".to_owned();
        assert!(Flow::new("idea-1".to_owned(), new).is_err());
        let mut new = idea();
        new.folder = "my app".to_owned();
        assert!(Flow::new("idea-1".to_owned(), new).is_err());
        let mut new = idea();
        new.reviewers = Some("qa team".to_owned());
        assert!(Flow::new("idea-1".to_owned(), new).is_err());
        let flow = Flow::new("idea-1".to_owned(), idea()).unwrap();
        let text = flow.plan_text(0, false).unwrap();
        assert!(!text.contains("land after"), "{text}");
        assert!(flow.approval_ask(0).text.contains("Stage 1 of 3"));
        assert_eq!(
            title_of("Make v1.2 faster. Today it is slow"),
            "Make v1.2 faster"
        );
    }

    /// A flow for a squad (`#devboxes`) sends each step its playbooks give the peer to the
    /// squad's members, in the folder, and lands each stage's work with a pull request step of
    /// the squad's; a squad's name is a single word too.
    #[test]
    fn a_flow_for_a_squad_sends_its_steps_to_the_squads_members() {
        let mut new = idea();
        new.peer = "#devboxes".to_owned();
        new.reviewers = Some("review".to_owned());
        let mut flow = Flow::new("idea-1".to_owned(), new).unwrap();
        assert_eq!(flow.peer, "#devboxes");
        assert_eq!(flow.target(), "#devboxes");
        for (at, part) in [(0, 0), (1, 0), (2, 0), (2, 1)] {
            flow.stages[at].part = part;
            let text = flow.plan_text(at, true).unwrap();
            assert!(!text.contains("@devboxes"), "{text}");
            assert!(text.contains(" #devboxes:app "), "{text}");
            let plan = crate::plan::Plan::parse(&text).unwrap();
            let land = plan.steps.iter().find(|s| s.id == "land").unwrap();
            assert!(land.pr, "{text}");
            assert_eq!(land.target, crate::plan::Target::Squad("devboxes".into()));
        }
        assert!(
            flow.plan_text(2, false)
                .unwrap()
                .contains("verify after impl #review:app")
        );
        assert_eq!(
            Flow::new("idea-1".to_owned(), idea()).unwrap().target(),
            "@alice"
        );
        let mut new = idea();
        new.peer = "#dev boxes".to_owned();
        assert!(Flow::new("idea-1".to_owned(), new).is_err());
    }

    /// A flow's plans take no knowledge unless the owner picks it (#2562): no step of any
    /// stage has `context=`, so Microsoft 365 topics in the knowledge base don't stop a
    /// personal repository's flow. The topics the owner picks go to the steps that write the
    /// spec, the design and the implementation, right after their peer or squad; `all` is
    /// refused.
    #[test]
    fn a_flows_plans_take_only_the_knowledge_the_owner_picks() {
        let parts = [(0, 0), (1, 0), (2, 0), (2, 1)];
        let mut flow = Flow::new("idea-1".to_owned(), idea()).unwrap();
        for (at, part) in parts {
            flow.stages[at].part = part;
            let text = flow.plan_text(at, true).unwrap();
            assert!(!text.contains("context="), "{text}");
        }

        for peer in ["alice", "#devboxes"] {
            let mut new = idea();
            new.peer = peer.to_owned();
            new.knowledge = vec![
                " notes".to_owned(),
                "glossary".to_owned(),
                "notes".to_owned(),
            ];
            let mut flow = Flow::new("idea-1".to_owned(), new).unwrap();
            assert_eq!(flow.knowledge, ["notes", "glossary"]);
            let target = flow.target();
            let mut taking = Vec::new();
            for (at, part) in parts {
                flow.stages[at].part = part;
                let text = flow.plan_text(at, true).unwrap();
                let plan = crate::plan::Plan::parse(&text).unwrap();
                for step in &plan.steps {
                    if !step.context.is_empty() {
                        assert_eq!(step.context, ["notes", "glossary"], "{text}");
                        taking.push(step.id.clone());
                    }
                }
                for (_, id) in KNOWLEDGE_STEPS
                    .iter()
                    .filter(|(p, _)| STAGES[at].playbooks[part] == *p)
                {
                    let line = format!("{id} {target}:app context=notes,glossary ");
                    assert!(text.contains(&line), "{line}: {text}");
                }
            }
            assert_eq!(taking, ["spec", "arch", "impl"]);
        }

        let mut new = idea();
        new.knowledge = vec!["all".to_owned()];
        assert!(Flow::new("idea-1".to_owned(), new).is_err());
        let mut new = idea();
        new.knowledge = vec!["two words".to_owned()];
        assert!(Flow::new("idea-1".to_owned(), new).is_err());
    }

    /// The idea's parts end in one period each in the plans, however the owner ended them
    /// (#2562): the playbook's own period follows the last one, never a second.
    #[test]
    fn a_flows_plans_have_no_doubled_periods() {
        let mut new = idea();
        new.idea.problem = "Shoppers can't find their past orders.".to_owned();
        new.idea.users = "Shoppers on the web store.".to_owned();
        new.idea.constraints = "No new database..".to_owned();
        let mut flow = Flow::new("idea-1".to_owned(), new).unwrap();
        flow.stages[0].note = Some("Keep it short.".to_owned());
        let text = flow.playbook_plan(0, 0, false).unwrap();
        assert!(!text.contains(".."), "{text}");
        assert!(
            text.contains(
                "spec/SPEC.md: Shoppers can't find their past orders. Its users: Shoppers on the \
                 web store. Its constraints: No new database. The owner's note on the last \
                 attempt: Keep it short. List the user stories"
            ),
            "{text}"
        );
        let mut new = idea();
        new.idea.problem = "Why can't shoppers find their orders?".to_owned();
        new.idea.users = String::new();
        new.idea.constraints = String::new();
        let flow = Flow::new("idea-1".to_owned(), new).unwrap();
        assert_eq!(flow.change(0), "Why can't shoppers find their orders?");
    }

    /// The images sent with an idea's problem are kept beside its flow, and go when it is
    /// deleted; another flow's stay.
    #[test]
    fn deleting_a_flow_removes_its_problems_images() {
        use crate::images::{NewImage, tests::png};
        let dir = tempfile::tempdir().unwrap();
        let ideas = Ideas::new(dir.path().join("ideas"));
        let gone = ideas.create(idea()).unwrap().id;
        let kept = ideas.create(idea()).unwrap().id;
        for id in [&gone, &kept] {
            ideas
                .images()
                .save(id, &[NewImage::new("sketch.png", png(64))])
                .unwrap();
        }
        assert_eq!(ideas.list().len(), 2, "its images are no flow");
        ideas.remove(&gone).unwrap();
        assert!(ideas.get(&gone).unwrap().is_none());
        assert_eq!(ideas.images().messages().unwrap(), [kept]);
    }

    /// #1401: each stage's plan starts with the idea's images on the steps that start it from
    /// the idea, its first steps a model runs (the spec's `spec`, the design's `arch`), and on
    /// no other step; never in the plan's text, which its run's issues are made from. A flow
    /// without images starts its plans without any.
    #[tokio::test]
    async fn an_ideas_images_go_with_the_turns_that_plan_from_it_only() {
        use crate::images::tests::png;
        let dir = tempfile::tempdir().unwrap();
        let ideas = Ideas::new(dir.path().join("ideas"));
        let host = FakeHost::starting_at(10);
        let plain = ideas.create(idea()).unwrap();
        start_stage(&ideas, &plain.id, &host).await.unwrap();
        assert_eq!(host.images.lock().unwrap()[0], BTreeMap::new());

        let flow = ideas.create(idea()).unwrap();
        let sketch = NewImage::new("sketch.png", png(64));
        ideas
            .images()
            .save(&flow.id, std::slice::from_ref(&sketch))
            .unwrap();
        start_stage(&ideas, &flow.id, &host).await.unwrap();
        let given = host.images.lock().unwrap()[1].clone();
        assert_eq!(
            given,
            BTreeMap::from([("spec".to_owned(), vec![sketch.clone()])])
        );
        let (_, _, text) = &host.starts()[1];
        let encoded = data_encoding::BASE64.encode(&sketch.data);
        assert!(!text.contains(&encoded) && !text.contains("sketch.png"));

        let design = flow.plan_text(1, true).unwrap();
        let given = ideas.stage_images(&flow, &design).unwrap();
        assert_eq!(given.keys().collect::<Vec<_>>(), ["arch"]);
    }

    /// #1840: the documents, topics and links attached to an idea's problem are kept beside its
    /// flow and go as its images do: with the steps that start each stage's plan from the idea
    /// only, never in the plan's text, which its run's issues are made from. They go when the
    /// flow is deleted.
    #[tokio::test]
    async fn an_ideas_attachments_go_with_the_turns_that_plan_from_it_only() {
        use crate::attachments::Source;
        let dir = tempfile::tempdir().unwrap();
        let ideas = Ideas::new(dir.path().join("ideas"));
        let host = FakeHost::starting_at(10);
        let flow = ideas.create(idea()).unwrap();
        let spec = AttachedText::new(Source::Document, "albums.md", "Albums hold 500 photos.");
        ideas
            .images()
            .save_with(&flow.id, &[], std::slice::from_ref(&spec))
            .unwrap();
        start_stage(&ideas, &flow.id, &host).await.unwrap();
        assert_eq!(
            host.attached.lock().unwrap()[0],
            BTreeMap::from([("spec".to_owned(), vec![spec.clone()])])
        );
        assert_eq!(host.images.lock().unwrap()[0], BTreeMap::new());
        let (_, _, text) = &host.starts()[0];
        assert!(!text.contains("500 photos") && !text.contains("albums.md"));
        let design = flow.plan_text(1, true).unwrap();
        let given = ideas.stage_attachments(&flow, &design).unwrap();
        assert_eq!(given.keys().collect::<Vec<_>>(), ["arch"]);

        ideas.remove(&flow.id).unwrap();
        assert_eq!(ideas.images().attached(&flow.id).unwrap(), []);
    }
}
