//! A repository's plan conventions: how plans for its folders are written, kept with its
//! code in [`FILE`] (beside its skills, `.proofkin/skills/`) and versioned with it. They are
//! Markdown with front matter, as skills are:
//!
//! ```text
//! ---
//! squad: devboxes
//! checks: ci
//! verify: fmt, clippy
//! force: fmt
//! wait: overlapping
//! shared: README.md, docs/**
//! steps: 3-5
//! pr_labels: windows
//! flaky: agents::a_peer_reconnects, ui::docs_links
//! models: docs claude-sonnet-5.5 high, design max
//! code_timeout: 90m
//! docs_timeout: 30m
//! review_timeout: 75m
//! fan_in_timeout: 45m
//! ship_timeout: 3h
//! ---
//! - Each step runs only the tests it adds or changes.
//! - A change gets steps that each change one area, then an independent review, then its
//!   pull request.
//! ```
//!
//! `squad:` is the squad the folder's steps run on, `checks:` where checks run (as a plan's
//! `checks:` line), `verify:` the checks each model step there runs (`verify=`): the folder's
//! own or built-in ones, such as `hooks`, which runs the repository's own git hooks; `force:`
//! the checks that run even on a change that touches none of the files they check, which a
//! worker otherwise signs as not affected without running them, and that each model step runs
//! too, as `verify:` does (#2884, see [`crate::check_scope`]); `wait:
//! overlapping` makes a plan wait for the plans running here that have started and the open
//! pull requests that change the same files (`wait:` lines), `shared:` the shared docs, as
//! CODEOWNERS patterns (README.md and CHANGELOG.md without it), `steps:` how many steps a
//! change gets (`N`: at most N, `M-N`: M to N), `pr_labels:` the labels each pull request
//! step there adds to the pull request it opens, with its own (`labels=`), so that a workflow
//! that runs on a label runs before the merge, `flaky:` extra known flaky test ids for pull
//! request CI, and `models:` the model and reasoning effort
//! the owner gives kinds of work there (#2269, see [`crate::models::policy::Work`]), which
//! hold over the model policy's picks: a plan's `model:` and `effort:`, and a step's own
//! `model=` and `effort=`, hold over them in turn. The `*_timeout:` lines give the shortest
//! timeout for each step role (#4402). `fan_in_timeout:` is the join's minimum for up to
//! three branches; each one past three adds 5 minutes (#3827, see
//! [`Conventions::fan_in_minimum`]). The text after the front matter is the rest, in the
//! repository's words.
//!
//! An overlap only in shared docs holds no plan: every plan's docs change README.md, and
//! updating a pull request's branch resolves conflicts there. Nor does a plan that hasn't
//! started hold another (#1593): whichever of two overlapping plans starts first goes first,
//! as the same check ([`Linked::overlap_waits`]) gives a plan that reaches its start a wait
//! for each overlapping plan that started before it.
//!
//! The plan drafter ([`crate::plan_draft`]) reads them as each linked repository's branch has
//! them, at its commit on `origin/<branch>` once the clones were fetched (see
//! [`crate::github::clones`]), not from a working copy that may be behind
//! ([`Linked::load_fetched`], #2277), tells the model them, names that commit in the draft's
//! first lines, and applies them to every
//! plan it drafts ([`Linked::apply`]): steps in a folder of a repository with conventions
//! get its squad (unless the owner's words name the peer or squad they are on), its
//! `verify=` checks, and the plan its `checks:` and `wait:` lines. Where they leave the whole
//! suite to the pull request's CI (`checks: ci`, and a `verify:` without `test` or `claims`,
//! [`Conventions::leaves_suite_to_ci`], #2835), drafts give their model steps neither `test`
//! nor `claims`, unless a `// decision:` line says why, and the plan check warns of a step
//! that runs them ([`Linked::suite_runs`]). It also warns of a step whose timeout is under
//! its role's minimum ([`Linked::check`]). The model writes each
//! step's `model=` and `effort=` from its `models:`, as it is told them. The plan check warns
//! where a plan written by hand departs from them ([`Linked::departures`],
//! [`Linked::overlap_problems`]), or has a step change a shared doc its repository's branch
//! doesn't have, unless the step, or one it runs after, is told to create it
//! ([`Linked::missing_doc_notes`], #2487), and runs it anyway. Their `pr_labels:` hold for
//! every plan: the boss gives them to each pull request step of the repository's folders as
//! it sends it, after the step's own labels ([`Linked::pr_labels`]). So does `force:`: the
//! boss forces those of a step's checks as it sends it, with the step's own `force=`
//! ([`Linked::forced`]).
//!
//! A plan in a project (`project:`, see [`crate::project`]) follows the conventions of that
//! project's repositories only, and none when they have none (#4421): its draft, its check and
//! its run read no other linked repository's ([`Linked::of_plan`]). A repository of it that
//! isn't linked to the profile, as only peers hold it, is read from the copy Connect a
//! repository reads ([`crate::repo_connect`]), and a draft says which of them weren't read
//! ([`Linked::unread`]). A plan in no project follows those of every linked repository its
//! folders are in.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use super::fan_in::{default_timeout, joins};
use super::parsing::{
    MAX_TIMEOUT, check_labels, continuation_after, parse_timeout, timeout_text, with_agent,
};
use super::role_times::{History, Role, role, round_up_secs};
use super::waits::{self, OpenPull, Overlap, Running, Wait, WaitOn};
use super::{Edit, Fix, Plan, Problem, SquadStore, Step, Target, ancestors};
use crate::agent::PeerInfo;
use crate::github::RepoStore;
use crate::models::policy::Work;
use crate::profile::{PlanChecks, Profile, validate_name};
use crate::project::{Project, StepRepo};
use crate::pulls::approvals::path_matches;
use crate::skills::Skills;

/// Where a repository keeps its plan conventions, from its top.
pub const FILE: &str = ".proofkin/plan-conventions.md";
/// The first release that reads each front matter key.
pub const KEY_SINCE: &[(&str, &str)] = &[
    ("squad", "0.56.1"),
    ("checks", "0.56.1"),
    ("verify", "0.56.1"),
    ("force", "0.56.29"),
    ("wait", "0.56.1"),
    ("shared", "0.56.5"),
    ("steps", "0.56.1"),
    ("code_timeout", "0.56.43"),
    ("docs_timeout", "0.56.43"),
    ("review_timeout", "0.56.43"),
    ("fan_in_timeout", "0.56.39"),
    ("ship_timeout", "0.56.43"),
    ("pr_labels", "0.56.6"),
    ("flaky", "0.56.38"),
    ("models", "0.56.16"),
];
/// Don't apply a partial policy on which checks must run (including label-triggered CI),
/// where they run, or which overlaps must hold a plan.
const REQUIRED_IF_PRESENT: &[&str] = &["checks", "verify", "force", "pr_labels", "wait", "shared"];
/// The shared docs of conventions without a `shared:` line.
const SHARED_DOCS: &[&str] = &["README.md", "CHANGELOG.md"];
/// The longest conventions file: they go into the drafting prompt.
const MAX_BYTES: u64 = 16 * 1024;
/// How long the drafter waits for a repository's open pull requests.
const PULLS_WAIT: Duration = Duration::from_secs(20);
/// The plan check's code for its warnings about plan conventions.
const CODE: &str = "plan_conventions";
/// How many branches a fan-in joins within `fan_in_timeout:` itself, and the seconds each one
/// past them adds ([`Conventions::fan_in_minimum`]).
const FAN_IN_BRANCHES: usize = 3;
const FAN_IN_BRANCH_SECS: u64 = 5 * 60;

struct TimeoutFloor {
    key: &'static str,
    kind: &'static str,
    base: u64,
    minimum: u64,
}

/// How many steps a change gets (`steps:`): `N` for at most N, `M-N` for M to N.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepsPerChange {
    pub min: usize,
    pub max: usize,
}

impl StepsPerChange {
    /// Reads `N` or `M-N` (each at least 1, M no more than N); none for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let count = |t: &str| t.trim().parse::<usize>().ok().filter(|n| *n > 0);
        let (min, max) = match text.split_once('-') {
            Some((min, max)) => (count(min)?, count(max)?),
            None => (1, count(text)?),
        };
        (min <= max).then_some(Self { min, max })
    }

    /// Whether a change of `n` steps keeps to it.
    pub fn allows(self, n: usize) -> bool {
        (self.min..=self.max).contains(&n)
    }

    /// In words: "3 to 5 steps", "at most 4 steps", "2 steps".
    fn words(self) -> String {
        if self.min == self.max {
            steps(self.max)
        } else if self.min == 1 {
            format!("at most {}", steps(self.max))
        } else {
            format!("{} to {}", self.min, steps(self.max))
        }
    }
}

impl std::fmt::Display for StepsPerChange {
    /// As the conventions write it: `N` or `M-N`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.min == 1 {
            write!(f, "{}", self.max)
        } else {
            write!(f, "{}-{}", self.min, self.max)
        }
    }
}

/// "1 step", "3 steps".
fn steps(n: usize) -> String {
    if n == 1 {
        "1 step".to_owned()
    } else {
        format!("{n} steps")
    }
}

/// The model and reasoning effort plan conventions give a kind of work (`models:`), one or
/// both: what it leaves out, the model policy picks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkModel {
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl WorkModel {
    /// The options a step's line takes for it: `model=claude-sonnet-5.5 effort=high`.
    pub fn options(&self) -> String {
        let model = self.model.iter().map(|m| format!("model={m}"));
        let effort = self.effort.iter().map(|e| format!("effort={e}"));
        model.chain(effort).collect::<Vec<_>>().join(" ")
    }
}

/// Reads `models:`, each item a kind of work (with a colon after it or not), then its model,
/// its reasoning effort or both, in either order: `docs claude-sonnet-5.5 high`, `design max`.
fn parse_models(values: &[String]) -> Result<BTreeMap<Work, WorkModel>> {
    let mut models = BTreeMap::new();
    for item in values {
        let mut words = item.split_whitespace();
        let Some(first) = words.next() else { continue };
        let name = first.strip_suffix(':').unwrap_or(first);
        let Some(work) = Work::parse(name) else {
            bail!(
                "models: {name:?} isn't a kind of work ({})",
                Work::ALL.map(Work::name).join(", ")
            );
        };
        let mut given = WorkModel::default();
        for word in words {
            let twice = if crate::models::check_effort(word).is_ok() {
                given.effort.replace(word.to_ascii_lowercase()).is_some()
            } else {
                crate::models::check_name(word).map_err(|_| {
                    anyhow!("models: {word:?} isn't a model's name or a reasoning effort")
                })?;
                given.model.replace(word.to_owned()).is_some()
            };
            if twice {
                bail!("models: {name} takes one model and one reasoning effort");
            }
        }
        if given == WorkModel::default() {
            bail!(
                "models: {name} needs a model, a reasoning effort or both after it, e.g. \
                 `models: {name} claude-sonnet-5.5 high`"
            );
        }
        if models.insert(work, given).is_some() {
            bail!("models: {name} is given twice");
        }
    }
    Ok(models)
}

/// One repository's plan conventions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conventions {
    /// The squad its folders' steps run on (`squad:`).
    pub squad: Option<String>,
    /// Where checks run (`checks:`).
    pub checks: Option<PlanChecks>,
    /// The checks each model step runs (`verify:`), with those `force:` names.
    pub verify: Vec<String>,
    /// The checks that run on every change of a step that runs them, even one that touches
    /// none of the files they check (`force:`, #2884, see [`Linked::forced`]): each is in
    /// [`Conventions::verify`] too.
    pub force: Vec<String>,
    /// Plans wait for overlapping work (`wait: overlapping`).
    pub wait_on_overlap: bool,
    /// The shared docs (`shared:`), as CODEOWNERS patterns; none for README.md and
    /// CHANGELOG.md (see [`Self::shares`]).
    pub shared: Option<Vec<String>>,
    /// How many steps a change gets (`steps:`).
    pub steps: Option<StepsPerChange>,
    /// The labels each pull request step of its folders adds to the pull request it opens
    /// (`pr_labels:`), after the step's own (see [`Linked::pr_labels`]).
    pub pr_labels: Vec<String>,
    /// Tests known to be flaky in addition to those in Fix main first's open issues.
    pub flaky: Vec<String>,
    /// The model and reasoning effort it gives kinds of work (`models:`), over the model
    /// policy's picks (see [`crate::models::policy`]).
    pub models: BTreeMap<Work, WorkModel>,
    /// Minimum timeouts in seconds for the folder's step roles, even without measurements.
    pub code_timeout: Option<u64>,
    pub docs_timeout: Option<u64>,
    pub review_timeout: Option<u64>,
    pub ship_timeout: Option<u64>,
    /// The shortest timeout of a fan-in of up to three branches, in seconds
    /// (`fan_in_timeout:`, #3827): see [`Self::fan_in_minimum`].
    pub fan_in_timeout: Option<u64>,
    /// The rest, after the front matter.
    pub text: String,
    /// One warning per front matter key left out, for the plan check and the drafter.
    pub skipped: BTreeMap<String, String>,
}

/// Pull request labels in order, each once, case aside as GitHub tells them apart.
pub(crate) fn distinct_labels<'a>(given: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for label in given {
        if !labels.iter().any(|have| have.eq_ignore_ascii_case(label)) {
            labels.push(label.clone());
        }
    }
    labels
}

impl Conventions {
    /// Reads conventions text, keeping the usable keys unless a check or overlap rule is invalid.
    pub fn parse(text: &str) -> Result<Self> {
        let (fields, body) = crate::skills::front_matter(text);
        let mut conventions = Self {
            text: body.trim().to_owned(),
            ..Self::default()
        };
        for (key, values) in fields {
            if let Err(error) = conventions.read_key(&key, values) {
                if REQUIRED_IF_PRESENT.contains(&key.as_str()) {
                    return Err(error);
                }
                conventions
                    .skipped
                    .insert(key, format!("plan conventions: {error:#}: it is left out"));
            }
        }
        // A forced check is one each model step runs too, as a step's `force=` adds to its
        // `verify=` (#2884).
        for check in &conventions.force {
            if !conventions.verify.contains(check) {
                conventions.verify.push(check.clone());
            }
        }
        Ok(conventions)
    }

    /// Validate the entire value before setting the field.
    fn read_key(&mut self, key: &str, values: Vec<String>) -> Result<()> {
        match key {
            "squad" => {
                let name = one(key, &values)?.trim_start_matches('#');
                validate_name(name)
                    .with_context(|| format!("squad: {name:?} isn't a squad's name"))?;
                self.squad = Some(name.to_owned());
            }
            "checks" => {
                let mode = one(key, &values)?.to_ascii_lowercase();
                let Some(checks) = PlanChecks::parse(&mode) else {
                    bail!("checks: takes local, ci or auto, got {mode:?}");
                };
                self.checks = Some(checks);
            }
            "verify" | "force" => {
                let bad = |check: &&String| {
                    check.is_empty() || check.contains(|c: char| c.is_whitespace() || c == '=')
                };
                if let Some(check) = values.iter().find(bad) {
                    bail!("{key}: {check:?} isn't a check's name");
                }
                if key == "force" {
                    self.force = values;
                } else {
                    self.verify = values;
                }
            }
            "wait" => {
                let value = one(key, &values)?.to_ascii_lowercase();
                self.wait_on_overlap = match value.as_str() {
                    "overlapping" => true,
                    "off" => false,
                    other => bail!("wait: takes overlapping or off, got {other:?}"),
                };
            }
            "shared" => {
                let bad = |pattern: &&String| pattern.contains(char::is_whitespace);
                if let Some(pattern) = values.iter().find(bad) {
                    bail!("shared: {pattern:?} isn't a path pattern");
                }
                self.shared = Some(values);
            }
            "steps" => {
                let value = one(key, &values)?;
                let Some(steps) = StepsPerChange::parse(value) else {
                    bail!("steps: takes N or M-N steps a change gets, got {value:?}");
                };
                self.steps = Some(steps);
            }
            "pr_labels" => {
                check_labels("pr_labels:", &values)?;
                self.pr_labels = values;
            }
            "flaky" => {
                if let Some(id) = values.iter().find(|id| !crate::fix_main::test_id(id)) {
                    bail!("flaky: {id:?} isn't a test id");
                }
                self.flaky = values;
            }
            "models" => self.models = parse_models(&values)?,
            "code_timeout" => self.code_timeout = Some(read_timeout(key, &values)?),
            "docs_timeout" => self.docs_timeout = Some(read_timeout(key, &values)?),
            "review_timeout" => self.review_timeout = Some(read_timeout(key, &values)?),
            "fan_in_timeout" => self.fan_in_timeout = Some(read_timeout(key, &values)?),
            "ship_timeout" => self.ship_timeout = Some(read_timeout(key, &values)?),
            _ => bail!(
                "`{key}:` isn't known to this agent (v{})",
                env!("CARGO_PKG_VERSION")
            ),
        }
        Ok(())
    }

    /// Its `models:` line, as conventions write it: `docs claude-sonnet-5.5 high, design max`.
    pub fn models_line(&self) -> String {
        let each: Vec<String> = self
            .models
            .iter()
            .map(|(work, given)| {
                let named = given.model.iter().chain(&given.effort);
                std::iter::once(work.name())
                    .chain(named.map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        each.join(", ")
    }

    /// The shortest timeout, in seconds, they give a fan-in that applies the work of `branches`
    /// steps (#3827): their `fan_in_timeout:`, and 5 minutes for each branch past three. It can be
    /// longer than any `timeout=` a step may have ([`MAX_TIMEOUT`]). None where they have no
    /// `fan_in_timeout:`.
    pub fn fan_in_minimum(&self, branches: usize) -> Option<u64> {
        let past = branches.saturating_sub(FAN_IN_BRANCHES) as u64;
        self.fan_in_timeout
            .map(|base| base.saturating_add(past.saturating_mul(FAN_IN_BRANCH_SECS)))
    }

    /// The same setting for the drafter, the edits to its draft and the plan check.
    fn timeout_floor(&self, role: Role, branches: usize) -> Option<TimeoutFloor> {
        let (key, kind, base) = match role {
            Role::Code => ("code_timeout", "code", self.code_timeout?),
            Role::Docs => ("docs_timeout", "docs", self.docs_timeout?),
            Role::Review => ("review_timeout", "review", self.review_timeout?),
            Role::Join => ("fan_in_timeout", "fan-in", self.fan_in_timeout?),
            Role::Ship => ("ship_timeout", "pull request", self.ship_timeout?),
        };
        let minimum = if role == Role::Join {
            self.fan_in_minimum(branches)?
        } else {
            base
        };
        Some(TimeoutFloor {
            key,
            kind,
            base,
            minimum,
        })
    }

    /// Whether they leave the whole test suite to the pull request's CI (#2835): checks run
    /// there (`checks: ci`), and their `verify:` names no check that runs the whole suite
    /// ([`runs_whole_suite`]). Their model steps then run only their own checks, with `changed`
    /// for the tests a step adds or changes, never `test` or `claims`.
    pub fn leaves_suite_to_ci(&self) -> bool {
        self.checks == Some(PlanChecks::Ci) && !self.verify.iter().any(|c| runs_whole_suite(c))
    }

    /// Whether their folders' work ships through pull requests (#2890): their checks run in the
    /// pull request's CI (`checks: ci`), or they label its pull requests (`pr_labels:`). A plan
    /// there without a pull request step leaves its work on the workers' branches. Its
    /// convention, as they write it, comes with it.
    pub fn ships_through_pulls(&self) -> Option<String> {
        if self.checks == Some(PlanChecks::Ci) {
            Some("checks: ci".to_owned())
        } else if !self.pr_labels.is_empty() {
            Some(format!("pr_labels: {}", self.pr_labels.join(", ")))
        } else {
            None
        }
    }

    /// The patterns of the shared docs: those `shared:` names, else README.md and
    /// CHANGELOG.md.
    pub fn shared_docs(&self) -> Vec<&str> {
        match &self.shared {
            Some(named) => named.iter().map(String::as_str).collect(),
            None => SHARED_DOCS.to_vec(),
        }
    }

    /// Whether `file` is one of the shared docs, which a pattern matches as CODEOWNERS
    /// does. An overlap only in them holds no plan: every plan's docs change README.md, and
    /// updating a pull request's branch resolves conflicts there (#1593).
    pub fn shares(&self, file: &str) -> bool {
        self.shared_docs()
            .iter()
            .any(|pattern| path_matches(pattern, file))
    }

    /// The conventions of the repository checked out at `root`, if it has them. Links
    /// aren't followed (one could point anywhere on this machine).
    pub fn read(root: &Path) -> Result<Option<Self>> {
        let folder = match std::fs::symlink_metadata(root.join(".proofkin")) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("reading .proofkin"),
        };
        if !folder.is_dir() {
            bail!(".proofkin isn't a folder (links aren't followed)");
        }
        let path = root.join(FILE);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("reading it"),
        };
        if !meta.is_file() {
            bail!("it isn't a file (links aren't followed)");
        }
        if meta.len() > MAX_BYTES {
            bail!("it is over 16 KB; conventions go into prompts, keep them short");
        }
        let text = std::fs::read_to_string(&path).context("reading it")?;
        Self::parse(text.trim_start_matches('\u{feff}')).map(Some)
    }

    /// The conventions at `commit` of the repository cloned at `root`, if it has them there
    /// (#2277): as [`Self::read`] reads a working copy, links aren't followed.
    pub async fn read_at(root: &Path, commit: &str) -> Result<Option<Self>> {
        // `<mode> <type> <object> <size>\t<path>`, or nothing where the commit has no such path.
        let entry = |listed: String| -> Option<(String, String, String, String)> {
            let (about, _) = listed.trim_end().split_once('\t')?;
            let mut about = about.split_whitespace().map(str::to_owned);
            Some((about.next()?, about.next()?, about.next()?, about.next()?))
        };
        let folder = git(root, &["ls-tree", "-l", commit, "--", ".proofkin"]).await?;
        match entry(folder) {
            None => return Ok(None),
            Some((_, kind, _, _)) if kind == "tree" => {}
            Some(_) => bail!(".proofkin isn't a folder (links aren't followed)"),
        }
        let Some((mode, kind, object, size)) =
            entry(git(root, &["ls-tree", "-l", commit, "--", FILE]).await?)
        else {
            return Ok(None);
        };
        if kind != "blob" || mode == "120000" {
            bail!("it isn't a file (links aren't followed)");
        }
        if size.parse::<u64>().is_ok_and(|size| size > MAX_BYTES) {
            bail!("it is over 16 KB; conventions go into prompts, keep them short");
        }
        let text = git(root, &["cat-file", "blob", &object])
            .await
            .context("reading it")?;
        Self::parse(text.trim_start_matches('\u{feff}')).map(Some)
    }
}

/// `git -C dir <args>` (local operations only: no credentials, no prompts); its output.
pub(crate) async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Even a partial clone must answer from local objects or not at all.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for var in crate::profile::INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    let out = cmd.output().await.context("running git")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The branch of `repo` whose conventions the drafter reads (#2277), or whose template a pull
/// request starts with (#4643), and its commit: the repository's branch as the clone last
/// fetched it (`origin/<branch>`), else the clone's own branch; none when its clone has neither,
/// or isn't a repository of its own (git would find one its folder is in).
pub(crate) async fn branch_head(repo: &crate::github::Repo) -> Option<(String, String)> {
    if !repo.path.join(".git").exists() {
        return None;
    }
    for (name, reference) in [
        (
            format!("origin/{}", repo.branch),
            format!("refs/remotes/origin/{}", repo.branch),
        ),
        (repo.branch.clone(), format!("refs/heads/{}", repo.branch)),
    ] {
        let commit = format!("{reference}^{{commit}}");
        if let Ok(full) = git(&repo.path, &["rev-parse", "--verify", "--quiet", &commit]).await {
            return Some((name, full.trim().to_owned()));
        }
    }
    None
}

fn read_timeout(key: &str, values: &[String]) -> Result<u64> {
    let value = one(key, values)?;
    parse_timeout(value).map_err(|_| {
        anyhow!("{key}: takes a time of at most 7 days, e.g. 45m or 1h, got {value:?}")
    })
}

/// The one value of front matter key `key`.
fn one<'a>(key: &str, values: &'a [String]) -> Result<&'a str> {
    match values {
        [value] => Ok(value.as_str()),
        _ => bail!("{key}: takes one value"),
    }
}

/// Whether check `name` runs the folder's whole test suite: its `test` check, or the claims
/// gate's, which runs every test to match the claims.
fn runs_whole_suite(name: &str) -> bool {
    crate::run_bottlenecks::WHOLE_SUITE.contains(&name)
}

/// What a `// decision:` line of plan `text` says of running the whole suite on a worker
/// (#2835): the first that names a check that runs it in a `verify=`, or names the suite on
/// the worker or locally, in a clause that doesn't say not to (`never`, `don't`, `avoid`…).
/// One that leaves the suite to CI ("the suite runs in CI") is no such reason either way.
fn suite_decision(text: &str) -> Option<&str> {
    const NEGATIONS: [&str; 15] = [
        "never",
        "not",
        "no",
        "nor",
        "don't",
        "dont",
        "avoid",
        "without",
        "cannot",
        "can't",
        "shouldn't",
        "mustn't",
        "won't",
        "doesn't",
        "isn't",
    ];
    let names_suite = |said: &str| {
        let lower = said.to_lowercase().replace('’', "'");
        if ["in ci", "ci runs", "to ci", "to the ci", "by ci"]
            .iter()
            .any(|ci| lower.contains(ci))
        {
            return false;
        }
        let on_worker = lower.contains("worker") || lower.contains("local");
        lower.split(|c: char| ".;:!?".contains(c)).any(|clause| {
            let words: Vec<&str> = clause
                .split(|c: char| c.is_whitespace() || "`\"()".contains(c))
                .map(|word| word.trim_matches(|c: char| "',".contains(c)))
                .filter(|word| !word.is_empty())
                .collect();
            let in_verify = |word: &&str| {
                word.strip_prefix("verify=")
                    .is_some_and(|checks| checks.split(',').any(runs_whole_suite))
            };
            let suite = words.iter().position(in_verify).or_else(|| {
                on_worker
                    .then(|| words.iter().position(|word| word.starts_with("suite")))
                    .flatten()
            });
            suite.is_some_and(|at| !words[..at].iter().any(|word| NEGATIONS.contains(word)))
        })
    };
    text.lines()
        .filter_map(|line| line.trim().strip_prefix(crate::plan_draft::DECISION_PREFIX))
        .map(str::trim)
        .find(|said| !said.is_empty() && names_suite(said))
}

/// A linked repository's conventions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoConventions {
    /// The folder linked to it (its name as peers share it).
    pub folder: String,
    /// `owner/repo`.
    pub repo: String,
    pub host: String,
    pub conventions: Conventions,
    /// The shared docs that name a file or folder (no wildcard) and that no file on the
    /// repository's branch matches, such as a CHANGELOG.md the default list names in a
    /// repository that keeps none (#2487): drafts give no step them to change or create. None
    /// where the conventions weren't read at a commit of its branch
    /// ([`Linked::load_fetched`]).
    pub missing_docs: Vec<String>,
}

impl RepoConventions {
    /// Whether it is repository `slug` on `host` (none: not known, so on any).
    fn is(&self, host: Option<&str>, slug: &str) -> bool {
        self.repo.eq_ignore_ascii_case(slug)
            && host.is_none_or(|host| crate::project::same_host(&self.host, host))
    }

    /// Whether `other` is of the same repository, as another folder can be.
    fn same_repo(&self, other: &Self) -> bool {
        self.is(Some(&other.host), &other.repo)
    }
}

/// The shared docs of `conventions` that name a file or folder (no wildcard) and that none of
/// `files`, those on the repository's branch, matches.
fn missing_docs(conventions: &Conventions, files: &[&str]) -> Vec<String> {
    conventions
        .shared_docs()
        .into_iter()
        .filter(|pattern| !pattern.contains(['*', '?', '[']) && !pattern.ends_with('/'))
        .filter(|pattern| !files.iter().any(|file| path_matches(pattern, file)))
        .map(str::to_owned)
        .collect()
}

/// One listing for both the drafter's map and its check for missing shared docs. If it
/// fails, omit the map and don't assume any doc is missing.
async fn tracked_at(repo: &crate::github::Repo, commit: &str) -> Option<String> {
    let args = ["ls-tree", "-r", "-z", "--name-only", commit];
    match git(&repo.path, &args).await {
        Ok(listed) => Some(listed),
        Err(e) => {
            eprintln!(
                "could not list the files of {} at {commit}: {e:#}",
                repo.slug
            );
            None
        }
    }
}

/// As for step conventions, prefer the repository the peer reports to the folder name.
fn shared_for_steps(repo: &crate::github::Repo, peers: &[PeerInfo]) -> bool {
    peers
        .iter()
        .flat_map(|p| &p.shares)
        .any(|share| match share.repo_parts() {
            Some((host, slug)) => {
                host.eq_ignore_ascii_case(&repo.host) && slug.eq_ignore_ascii_case(&repo.slug)
            }
            None => share.repo.is_none() && share.name == repo.name,
        })
}

/// Whether `sentence`, which says a step changes `file`, tells it to create the file (#2487):
/// the change word nearest before the file is "create" (`Create CHANGELOG.md`, `create a
/// CHANGELOG.md and add …`), or "add" or "start" right before it, but for an article or "new"
/// (`Add CHANGELOG.md`, `Start a new CHANGELOG.md`), not `Add an entry to CHANGELOG.md`.
fn creates(sentence: &str, file: &str) -> bool {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    let Some(at) = words
        .iter()
        .position(|word| waits::files_named(word).contains(file))
    else {
        return false;
    };
    let mut right_before = true;
    for word in words[..at].iter().rev() {
        let word = word
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase();
        match word.as_str() {
            "create" | "creates" | "creating" => return true,
            "add" | "adds" | "adding" | "start" | "starts" | "starting" => return right_before,
            "a" | "an" | "the" | "new" => {}
            _ if waits::CHANGE_WORDS.contains(&word.as_str()) => return false,
            _ => right_before = false,
        }
    }
    false
}

/// Where the drafter read a linked repository's plan conventions (#2277): at a commit of the
/// repository's branch, which a draft's first lines name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadAt {
    pub host: String,
    /// `owner/repo`.
    pub repo: String,
    /// The branch read: `origin/main` as the clone last fetched it, or the clone's own `main`
    /// when it has no `origin/main`.
    pub branch: String,
    /// Its commit, abbreviated.
    pub commit: String,
}

/// A repository of the project a draft is for whose plan conventions weren't read (#4421): not
/// one that was read and has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// None when its project names none.
    pub host: Option<String>,
    /// `owner/repo`.
    pub repo: String,
    /// Why, for a draft's first lines, which peers may get: with no path or error of this
    /// machine, which [`Linked::left_out`] has.
    pub why: String,
}

impl Unread {
    /// The end of what a draft's first lines and the plan check say of it, after "without the
    /// plan conventions of".
    pub(crate) fn text(&self) -> String {
        format!("{}, which weren't read: {}", self.repo, self.why)
    }
}

/// Plan conventions that couldn't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    /// The repository they are of; none when a list of repositories can't be read.
    pub repo: Option<StepRepo>,
    /// Why, naming the repository or the list.
    pub why: String,
}

/// The plan conventions of a profile's linked repositories, and what drafting needs to
/// apply their waits: the plans running here, those of them that haven't started, and the
/// open pull requests of the repositories whose plans wait on overlapping work.
#[derive(Debug, Clone, Default)]
pub struct Linked {
    pub repos: Vec<RepoConventions>,
    /// The conventions files that couldn't be used, with why.
    pub left_out: Vec<LeftOut>,
    /// Where each of [`Self::repos`] was read, when it was read at a commit of its
    /// repository's branch ([`Self::load_fetched`]) rather than from its clone's working copy.
    pub read_at: Vec<ReadAt>,
    /// The repositories whose conventions weren't read. A draft in a project and the check of
    /// its plan name them ([`Self::in_project`]).
    pub unread: Vec<Unread>,
    /// Whether these are of a project's repositories only.
    pub(crate) in_project: bool,
    /// The repositories a draft looked for conventions in, those that have none too; none
    /// where that wasn't kept.
    pub(crate) looked_in: Option<Vec<crate::github::Repo>>,
    /// Tracked paths for step folders, once per repository (lowercase host/slug). The
    /// drafter's prompt bounds them.
    pub(crate) file_maps: BTreeMap<String, crate::plan_draft::FileMap>,
    pub running: Vec<Running>,
    /// The plans of [`Self::running`] that haven't started: their waits hold them, and they
    /// haven't passed the check at their start ([`Self::overlap_waits`]). They hold no other
    /// plan. One that passes it counts as started from then on, before its first step does.
    pub unstarted: BTreeSet<u64>,
    /// Open pull requests by repository (`owner/repo`, in lower case).
    pub pulls: BTreeMap<String, Vec<OpenPull>>,
}

/// What [`Linked::apply`] made of a plan: its text, and what it couldn't apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub notes: Vec<String>,
}

/// What a step's line gets: who runs it, the checks it adds, and those it drops, and other
/// options it adds (`agent=name@version`, see [`with_option`]).
#[derive(Debug, Default)]
struct StepEdit {
    target: Option<String>,
    verify: Vec<String>,
    /// Its checks that run the whole suite, which its conventions leave to CI (#2835).
    drop: Vec<String>,
    /// Whether `drop` goes from its `force=` options too.
    drop_forced: bool,
    /// Whether its `attempts=` goes: a step without checks can't have one.
    drop_attempts: bool,
    replace_timeout: Option<u64>,
    options: Vec<String>,
}

impl StepEdit {
    /// Gives `step` at least `minimum` seconds. One with no `timeout=` gets one only where its
    /// default is shorter: where it has no limit, any `timeout=` would shorten it.
    fn minimum_timeout(&mut self, step: &Step, minimum: u64) {
        let secs = minimum.min(MAX_TIMEOUT);
        match step.timeout {
            None if default_timeout(step).is_some_and(|default| default < secs) => {
                self.options.push(format!("timeout={}", timeout_text(secs)));
            }
            Some(has) if has < secs => self.replace_timeout = Some(secs),
            _ => {}
        }
    }
}

/// Apply the same measurements the drafter saw, even in a folder with no conventions.
/// Do this after the convention edits so neither minimum can lower the other.
pub(crate) fn with_measured_timeouts(text: String, history: &History) -> String {
    if history.is_empty() {
        return text;
    }
    let Ok(plan) = Plan::parse(&text) else {
        return text;
    };
    let mut edits = BTreeMap::new();
    for step in &plan.steps {
        if let Some(folder) = step.share.as_deref()
            && let Some(role) = role(step)
            && let Some(times) = history.get(folder).and_then(|roles| roles.get(&role))
        {
            let mut edit = StepEdit::default();
            edit.minimum_timeout(step, round_up_secs(times.p90_ms));
            if edit.replace_timeout.is_some() || !edit.options.is_empty() {
                edits.insert(&step.id, edit);
            }
        }
    }
    if edits.is_empty() {
        return text;
    }
    let lines: Vec<_> = text.lines().collect();
    let mut out: Vec<_> = lines.iter().map(|line| line.to_string()).collect();
    for (at, id) in step_lines(&lines) {
        if let Some(edit) = edits.get(&id) {
            out[at] = edit_line(lines[at], edit);
        }
    }
    out.join("\n")
}

/// A repository whose conventions ship through pull requests, where a plan opens none
/// ([`Linked::missing_pulls`]).
struct MissingPull<'a> {
    repo: &'a RepoConventions,
    /// The plan's folder of the repository.
    folder: String,
    /// The convention that ships through pull requests, as they write it (`checks: ci`).
    convention: String,
    /// Who opens it (`#devs:app`).
    target: String,
    /// The lines of the pull request steps that would open it, in order: none where no such
    /// step parses.
    lines: Vec<String>,
}

/// The plan check's fix that applies the conventions ([`Linked::check`]).
pub const APPLY_ALL: &str = "Apply the conventions";

impl Linked {
    /// The conventions of `profile`'s linked repositories (see [`Self::load`]): with a
    /// `project`, of its repositories only (see [`Self::repos_of`]), else of all of them. When
    /// the list of them can't be read, none, with why. [`Self::unread`] names each repository
    /// whose conventions weren't read.
    pub fn of(profile: &Profile, project: Option<&Project>) -> Self {
        let (store, left) = Self::repos_of(profile, project);
        let mut linked = Self::load(&store);
        linked.left_out.extend(left.left_out);
        linked.unread.extend(left.unread);
        linked.in_project = project.is_some();
        linked
    }

    /// As [`Self::of`], for a draft: read as [`Self::load_for_draft`] does. [`Self::unread`]
    /// names each repository, of the `project` if there is one, whose conventions weren't read.
    pub(crate) async fn for_draft(
        profile: &Profile,
        project: Option<&Project>,
        peers: &[PeerInfo],
    ) -> Self {
        let (store, left) = Self::repos_of(profile, project);
        let mut linked = Self::load_for_draft(&store, peers).await;
        linked.left_out.extend(left.left_out);
        linked.unread.extend(left.unread);
        linked.in_project = project.is_some();
        linked.looked_in = Some(store.repos);
        linked
    }

    /// The conventions `plan` follows: [`Self::of`] the project it names, or of every linked
    /// repository when it names none. A project `profile` doesn't have gives none.
    pub fn of_plan(profile: &Profile, plan: &Plan) -> Self {
        Self::of(profile, crate::project::named_by(profile, plan).as_ref())
    }

    /// The repositories whose conventions `profile` reads: all it links, or with a `project`
    /// that project's only (#4421), each from its linked clone, else from the copy Connect a
    /// repository reads when only peers hold it. A work repository's copy is read only on a
    /// managed machine, as Connect reads it (#2311). With them, conventions of none that say
    /// which can't be read ([`Self::unread`], of a project's only), and why
    /// ([`Self::left_out`]).
    pub(crate) fn repos_of(profile: &Profile, project: Option<&Project>) -> (RepoStore, Self) {
        let mut left = Self::default();
        let listed = RepoStore::load(&profile.repos_path());
        let broken = listed.is_err();
        let mut store = listed.unwrap_or_else(|e| {
            left.left_out.push(LeftOut {
                repo: None,
                why: format!("the linked repositories: {e:#}"),
            });
            RepoStore::default()
        });
        let Some(project) = project else {
            return (store, left);
        };
        store.repos.retain(|r| project.links(&r.host, &r.slug));
        let missing = project.unlinked(&store.repos);
        if missing.is_empty() {
            return (store, left);
        }
        let copies = crate::repo_connect::reading_copies(profile)
            .and_then(|path| RepoStore::load(&path))
            .map_err(|e| {
                left.left_out.push(LeftOut {
                    repo: None,
                    why: format!("Connect a repository's copies: {e:#}"),
                });
            });
        for named in missing {
            let copy = copies.as_ref().map(|copies| {
                copies
                    .repos
                    .iter()
                    .find(|r| named.is(Some(&r.host), &r.slug) && r.path.is_dir())
            });
            let why = match copy {
                _ if broken => "the list of linked repositories can't be read",
                Err(()) => "the list of Connect a repository's copies can't be read",
                Ok(None) => {
                    "no clone of it is linked here, and Connect a repository has no copy of it"
                }
                Ok(Some(copy)) => {
                    let repo = crate::repo_account::RepoRef {
                        host: copy.host.clone(),
                        slug: copy.slug.clone(),
                    };
                    match crate::work_guard::check_clone(profile, &repo, false) {
                        Ok(()) => {
                            store.repos.push(copy.clone());
                            continue;
                        }
                        Err(e) => {
                            left.left_out.push(LeftOut {
                                repo: Some(StepRepo {
                                    host: Some(copy.host.clone()),
                                    slug: copy.slug.clone(),
                                }),
                                why: format!("{e:#}"),
                            });
                            "Connect a repository's copy of it can't be read on this machine"
                        }
                    }
                }
            };
            left.unread.push(Unread {
                host: named.host,
                repo: named.slug,
                why: why.to_owned(),
            });
        }
        (store, left)
    }

    /// These, of `project`'s repositories only, for a plan the model put in it. Those of its
    /// repositories the draft didn't look in, as it was asked for in no project or another, are
    /// [`Self::unread`] too. [`Self::left_out`] keeps why a list of repositories couldn't be
    /// read, as it may have had some of them.
    pub(crate) fn within(&self, project: &Project) -> Self {
        let mut within = self.clone();
        within.in_project = true;
        within.repos.retain(|r| project.links(&r.host, &r.repo));
        within.read_at.retain(|r| project.links(&r.host, &r.repo));
        within.unread.retain(|r| {
            let repo = StepRepo {
                host: r.host.clone(),
                slug: r.repo.clone(),
            };
            project.rank(&repo).is_some()
        });
        within.left_out.retain(|left| {
            let repo = left.repo.as_ref();
            repo.is_none_or(|repo| project.rank(repo).is_some())
        });
        let missing = self.looked_in.as_ref().map(|repos| project.unlinked(repos));
        for named in missing.unwrap_or_default() {
            let said = |r: &Unread| named.is(r.host.as_deref(), &r.repo);
            if !within.unread.iter().any(said) {
                within.unread.push(Unread {
                    host: named.host,
                    repo: named.slug,
                    why: "the draft wasn't asked for in its project".to_owned(),
                });
            }
        }
        within
    }

    /// The conventions of the repositories linked in `store`, read from their clones.
    pub fn load(store: &RepoStore) -> Self {
        let mut linked = Self::default();
        for repo in &store.repos {
            match Conventions::read(&repo.path) {
                Ok(Some(conventions)) => linked.repos.push(RepoConventions {
                    folder: repo.name.clone(),
                    repo: repo.slug.clone(),
                    host: repo.host.clone(),
                    conventions,
                    missing_docs: Vec::new(),
                }),
                Ok(None) => linked.note_gone(repo),
                Err(e) => linked.note_unusable(repo, &e),
            }
        }
        linked
    }

    /// Counts `repo`, where no conventions were found, as [`Self::unread`] when its clone is
    /// gone: else it has none.
    fn note_gone(&mut self, repo: &crate::github::Repo) {
        if !repo.path.is_dir() {
            self.unread.push(Unread {
                host: Some(repo.host.clone()),
                repo: repo.slug.clone(),
                why: "its linked clone is gone".to_owned(),
            });
        }
    }

    /// Counts `repo`, whose conventions can't be used because of `error`, as [`Self::unread`],
    /// with why in full in [`Self::left_out`].
    fn note_unusable(&mut self, repo: &crate::github::Repo, error: &anyhow::Error) {
        self.unread.push(Unread {
            host: Some(repo.host.clone()),
            repo: repo.slug.clone(),
            why: format!("its {FILE} can't be used"),
        });
        self.left_out.push(LeftOut {
            repo: Some(StepRepo {
                host: Some(repo.host.clone()),
                slug: repo.slug.clone(),
            }),
            why: format!("{} ({}): {FILE}: {error:#}", repo.name, repo.slug),
        });
    }

    /// The conventions of the repositories linked in `store`, as each repository's branch has
    /// them (#2277): at its commit on `origin/<branch>` as the clone last fetched it (see
    /// [`crate::github::clones::Clones::update_all`]), not from the clone's working copy, which
    /// may be behind it, have local changes or another branch checked out. A clone without
    /// `origin/<branch>` is read at its own branch, and one with neither, or a folder that isn't
    /// a repository of its own, as its working copy is. [`Self::read_at`] says the commit each
    /// was read at, and [`RepoConventions::missing_docs`] the shared docs that commit doesn't
    /// have (#2487).
    pub async fn load_fetched(store: &RepoStore) -> Self {
        Self::load_for_draft(store, &[]).await
    }

    /// Like [`Self::load_fetched`], also mapping the repositories of folders `peers` share,
    /// even those without usable conventions. [`Self::unread`] names those whose clone is gone
    /// or whose conventions can't be used.
    pub(crate) async fn load_for_draft(store: &RepoStore, peers: &[PeerInfo]) -> Self {
        let mut linked = Self::default();
        for repo in &store.repos {
            let at = branch_head(repo).await;
            let read = match &at {
                Some((_, commit)) => Conventions::read_at(&repo.path, commit).await,
                None => Conventions::read(&repo.path),
            };
            let mut missing = Vec::new();
            if let Some((_, commit)) = &at {
                let key = format!("{}/{}", repo.host, repo.slug).to_ascii_lowercase();
                let map = !linked.file_maps.contains_key(&key) && shared_for_steps(repo, peers);
                if (map || matches!(read, Ok(Some(_))))
                    && let Some(listed) = tracked_at(repo, commit).await
                {
                    if let Ok(Some(conventions)) = &read {
                        let files: Vec<_> = listed.split_terminator('\0').collect();
                        missing = missing_docs(conventions, &files);
                    }
                    if map {
                        linked
                            .file_maps
                            .insert(key, crate::plan_draft::FileMap::new(repo, commit, listed));
                    }
                }
            }
            match read {
                Ok(Some(conventions)) => {
                    if let Some((branch, commit)) = at {
                        linked.read_at.push(ReadAt {
                            host: repo.host.clone(),
                            repo: repo.slug.clone(),
                            branch,
                            commit: commit.chars().take(7).collect(),
                        });
                    }
                    linked.repos.push(RepoConventions {
                        folder: repo.name.clone(),
                        repo: repo.slug.clone(),
                        host: repo.host.clone(),
                        conventions,
                        missing_docs: missing,
                    });
                }
                Ok(None) => linked.note_gone(repo),
                Err(e) => linked.note_unusable(repo, &e),
            }
        }
        linked
    }

    /// Reads [`RepoConventions::missing_docs`] for [`Self::repos`] where [`Self::load`] left
    /// them unread (#2487): the shared docs of each that its repository's branch, linked in
    /// `store`, doesn't have, at its commit as [`Self::load_fetched`] reads it. A repository
    /// whose clone has no such branch keeps none.
    pub async fn read_missing_docs(&mut self, store: &RepoStore) {
        for linked in &mut self.repos {
            let Some(repo) = store.repos.iter().find(|r| {
                r.name == linked.folder && r.host == linked.host && r.slug == linked.repo
            }) else {
                continue;
            };
            if let Some((_, commit)) = branch_head(repo).await {
                linked.missing_docs = tracked_at(repo, &commit)
                    .await
                    .map(|listed| {
                        let files: Vec<_> = listed.split_terminator('\0').collect();
                        missing_docs(&linked.conventions, &files)
                    })
                    .unwrap_or_default();
            }
        }
    }

    /// Reads the open pull requests of the repositories whose plans wait on overlapping
    /// work, where `profile` is signed in to their host; none where GitHub can't be asked.
    pub async fn read_pulls(&mut self, profile: &Profile) {
        let Ok(creds) = profile.github() else {
            return;
        };
        let api = crate::tracker::GhApi::new(creds.clone());
        for repo in &self.repos {
            if !repo.conventions.wait_on_overlap || !creds.host.eq_ignore_ascii_case(&repo.host) {
                continue;
            }
            let pulls = tokio::time::timeout(PULLS_WAIT, waits::open_pulls(&api, &repo.repo))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            self.pulls.insert(repo.repo.to_ascii_lowercase(), pulls);
        }
    }

    /// The conventions `step` follows: those of the repository its folder is linked to, as
    /// its peers share it, else of the linked repository of its folder's name.
    fn of_step(
        &self,
        step: &Step,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Option<&RepoConventions> {
        let folder = step.share.as_deref()?;
        if step.is_workiq() {
            return None;
        }
        match crate::project::step_repo(step, peers, squads) {
            Some(repo) => self
                .repos
                .iter()
                .find(|r| r.is(repo.host.as_deref(), &repo.slug)),
            None => self.repos.iter().find(|r| r.folder == folder),
        }
    }

    /// The squad the plan conventions of `step`'s folder run its steps on (`squad:`), when the
    /// profile has it (or it is `#any`).
    pub fn squad_of(&self, step: &Step, peers: &[PeerInfo], squads: &SquadStore) -> Option<&str> {
        let squad = self
            .of_step(step, peers, squads)?
            .conventions
            .squad
            .as_deref()?;
        (squads.get(squad).is_some() || squads.is_any(squad)).then_some(squad)
    }

    /// The model and effort the plan conventions of `step`'s folder give code work (`models:
    /// code ...`), if they do.
    pub(super) fn code_model(
        &self,
        step: &Step,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Option<&WorkModel> {
        let conventions = &self.of_step(step, peers, squads)?.conventions;
        conventions.models.get(&Work::Code)
    }

    /// The labels pull request step `step` adds to the pull request it opens: its own
    /// (`labels=`), then those the plan conventions of its folder's repository give its pull
    /// requests (`pr_labels:`), each once, case aside, as GitHub tells labels apart. The
    /// repository is the one its folder is linked to, as `peers` share it, else the linked
    /// repository of its folder's name. A step that isn't a pull request step adds none.
    pub fn pr_labels(&self, step: &Step, peers: &[PeerInfo], squads: &SquadStore) -> Vec<String> {
        if !step.pr {
            return Vec::new();
        }
        let given = self
            .of_step(step, peers, squads)
            .map(|repo| &repo.conventions.pr_labels);
        distinct_labels(step.labels.iter().chain(given.into_iter().flatten()))
    }

    /// The checks of `step` that run whatever it changes: its own (`force=`), then those the
    /// plan conventions of its folder's repository force (`force:`, #2884), each once, of those
    /// it runs. The repository is found as for [`Linked::pr_labels`].
    pub fn forced(&self, step: &Step, peers: &[PeerInfo], squads: &SquadStore) -> Vec<String> {
        let given = self
            .of_step(step, peers, squads)
            .map(|repo| &repo.conventions.force);
        let mut forced: Vec<String> = Vec::new();
        for check in step.force.iter().chain(given.into_iter().flatten()) {
            if step.checks.contains(check) && !forced.contains(check) {
                forced.push(check.clone());
            }
        }
        forced
    }

    /// The drafting errors of `plan` for its steps that change a shared doc their folder's
    /// repository doesn't have ([`RepoConventions::missing_docs`], #2487): "CHANGELOG.md isn't
    /// in acme/app: this step would create it". Such a step would create the file in every pull
    /// request, or conflict there. `owner_words` may ask for the file by its name: then it
    /// counts as asked for, and isn't one.
    pub fn missing_docs(
        &self,
        plan: &Plan,
        owner_words: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Vec<Problem> {
        let asked = owner_words.to_lowercase();
        let mut problems = Vec::new();
        for step in &plan.steps {
            let Some(repo) = self.of_step(step, peers, squads) else {
                continue;
            };
            for file in waits::files_changed(&step.prompt) {
                let Some(doc) = repo
                    .missing_docs
                    .iter()
                    .find(|doc| path_matches(doc, &file))
                else {
                    continue;
                };
                let name = file.rsplit('/').next().unwrap_or(&file).to_lowercase();
                if asked.contains(&name) {
                    continue;
                }
                problems.push(Problem {
                    step: Some(step.id.clone()),
                    claim: None,
                    code: Some(CODE),
                    error: true,
                    info: false,
                    message: format!(
                        "{file} isn't in {}: this step would create it. The plan conventions of \
                         {} name {doc} as shared docs, but the repository keeps no such file: \
                         change only the shared docs it has, and leave {file} out",
                        repo.repo, repo.folder
                    ),
                    fixes: Vec::new(),
                    details: Vec::new(),
                });
            }
        }
        problems
    }

    /// The plan check's warnings (it runs anyway) for steps of `plan` that change a shared doc
    /// their folder's repository doesn't have ([`RepoConventions::missing_docs`], read by
    /// [`Self::read_missing_docs`], #2487): such a step would create it. Not for a step told to
    /// create it ([`creates`]), nor for one that runs after a step told to.
    pub fn missing_doc_notes(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Vec<Problem> {
        // Each step's changes to a missing doc: the file, the doc, its repository, and
        // whether the step is told to create it.
        let mut changes = Vec::new();
        for step in &plan.steps {
            let Some(repo) = self.of_step(step, peers, squads) else {
                continue;
            };
            for (file, sentence) in waits::changes_named(&step.prompt) {
                if let Some(doc) = repo.missing_docs.iter().find(|d| path_matches(d, &file)) {
                    let told = creates(&sentence, &file);
                    changes.push((step, repo, file, doc, told));
                }
            }
        }
        let created = |id: &str, repo: &RepoConventions, doc: &str| {
            changes
                .iter()
                .any(|(s, r, _, d, told)| *told && s.id == id && r.same_repo(repo) && *d == doc)
        };
        let mut notes = Vec::new();
        for (step, repo, file, doc, told) in &changes {
            if *told
                || ancestors(plan, &step.id)
                    .iter()
                    .any(|before| created(before, repo, doc))
            {
                continue;
            }
            notes.push(Problem {
                step: Some(step.id.clone()),
                claim: None,
                code: Some(CODE),
                error: false,
                info: false,
                message: format!(
                    "changes {file}, which {}'s branch doesn't have: this step would create \
                     it. The plan conventions of {} name {doc} as shared docs; tell the step \
                     to create it if the change needs it, else leave it out",
                    repo.repo, repo.folder
                ),
                fixes: Vec::new(),
                details: Vec::new(),
            });
        }
        notes
    }

    /// The plan check's warnings for a plan in a project (#4421): one for each of its
    /// repositories whose conventions weren't read, as a draft's first lines name it, then why
    /// in full where [`Self::left_out`] says. None for a plan in no project.
    pub fn unread_notes(&self) -> Vec<Problem> {
        if !self.in_project {
            return Vec::new();
        }
        let unread = self
            .unread
            .iter()
            .map(|unread| format!("Checked without the plan conventions of {}", unread.text()));
        let left_out = self.left_out.iter();
        unread
            .chain(left_out.map(|left| format!("Plan conventions left out: {}", left.why)))
            .map(|message| Problem {
                step: None,
                claim: None,
                code: Some(CODE),
                error: false,
                info: false,
                message,
                fixes: Vec::new(),
                details: Vec::new(),
            })
            .collect()
    }

    /// What the drafting model is told of them; empty when no linked repository has any.
    pub fn prompt_text(&self, squads: &SquadStore) -> String {
        if self.repos.is_empty() && self.left_out.is_empty() {
            return String::new();
        }
        let mut text = format!(
            "These repositories keep plan conventions ({FILE}), versioned with their code. \
             They hold for every step in a folder linked to the repository, whatever the goal \
             says. Proofkin applies their squad, `checks:`, `verify=` and `wait:` to the plan \
             you write, and gives its pull request steps their `pr_labels:`; follow the rest \
             of what they say.\n"
        );
        for repo in &self.repos {
            let c = &repo.conventions;
            let folder = &repo.folder;
            text += &format!("\n### Folder {folder} ({})\n\n", repo.repo);
            if let Some(squad) = &c.squad {
                let known = if squads.get(squad).is_some() || squads.is_any(squad) {
                    ""
                } else {
                    " (not one of this profile's squads, so the steps stay where you put them)"
                };
                text += &format!(
                    "- Its steps run on `#{squad}:{folder}`{known}, unless the owner names the \
                     peer or squad a step runs on.\n"
                );
            }
            if let Some(checks) = c.checks {
                text += &format!("- `checks: {}`\n", checks.as_str());
            }
            if !c.verify.is_empty() {
                text += &format!("- Each model step has `verify={}`.\n", c.verify.join(","));
            }
            if !c.force.is_empty() {
                text += &format!(
                    "- `{}` run on every change of a step that verifies them, even one that \
                     touches none of their files; Proofkin forces them, so steps don't need \
                     `force=`.\n",
                    c.force.join("`, `")
                );
            }
            if c.leaves_suite_to_ci() {
                let own = if c.verify.is_empty() {
                    String::new()
                } else {
                    format!(" (`verify={}`)", c.verify.join(","))
                };
                text += &format!(
                    "- The pull request's CI runs the whole suite (`checks: ci`): a model step \
                     runs only the checks these conventions name{own}, with `changed` for the \
                     tests it adds or changes where they allow it, and never {}, which run the \
                     whole suite; Proofkin takes them out. Only one of the owner's decisions \
                     (a `// decision:` line) that says why keeps them.\n",
                    crate::run_bottlenecks::WHOLE_SUITE
                        .map(|name| format!("`{name}`"))
                        .join(" or ")
                );
            }
            if c.wait_on_overlap {
                let shared = c.shared_docs();
                text += "- The plan waits (`wait:`) for the plans running here that have started \
                         and the open pull requests that change the same files";
                if !shared.is_empty() {
                    text += &format!(
                        ", but not for overlaps only in shared docs (`shared: {}`)",
                        shared.join(", ")
                    );
                }
                text += ".\n";
            }
            if !repo.missing_docs.is_empty() {
                let missing = &repo.missing_docs;
                let it = if missing.len() == 1 { "it" } else { "them" };
                let had: Vec<&str> = c
                    .shared_docs()
                    .into_iter()
                    .filter(|doc| !missing.iter().any(|m| m == doc))
                    .collect();
                text += &format!(
                    "- Its branch has no {}, though its shared docs (`shared: {}`) name {it}: no \
                     step changes, creates or adds entries to {it} unless the owner asks for \
                     {it}.",
                    waits::listed(missing),
                    c.shared_docs().join(", ")
                );
                if !had.is_empty() {
                    text += &format!(
                        " Docs steps change only the shared docs it has: {}.",
                        had.join(", ")
                    );
                }
                text += "\n";
            }
            if let Some(steps) = c.steps {
                text += &format!("- A change gets {} (`steps: {steps}`).\n", steps.words());
            }
            if !c.pr_labels.is_empty() {
                text += &format!(
                    "- Its pull request steps add the label{} `{}` to the pull requests they \
                     open, with their own `labels=` (`pr_labels: {}`).\n",
                    if c.pr_labels.len() == 1 { "" } else { "s" },
                    c.pr_labels.join("`, `"),
                    c.pr_labels.join(", ")
                );
            }
            if !c.models.is_empty() {
                let each: Vec<String> = c
                    .models
                    .iter()
                    .map(|(work, given)| format!("{}: `{}`", work.name(), given.options()))
                    .collect();
                text += &format!(
                    "- Its model steps take these options for their kind of work over their \
                     target's picks in the Models section, keeping the picks' other options: {} \
                     (`models: {}`). Where a step's target doesn't offer one of them, it takes \
                     the target's pick. A model or effort the owner names holds over them: in \
                     the goal, or as a plan's `model:` and `effort:` lines or a step's own \
                     `model=` and `effort=` in a plan to change.\n",
                    each.join("; "),
                    c.models_line()
                );
            }
            for role in Role::ALL {
                let Some(floor) = c.timeout_floor(role, 0) else {
                    continue;
                };
                let least = timeout_text(floor.base);
                if role == Role::Join {
                    text += &format!(
                        "- A fan-in step (`apply=a,b`) gets at least `timeout={least}`, plus 5 \
                         minutes for each branch past three it joins (`fan_in_timeout: {least}`).\n"
                    );
                } else {
                    text += &format!(
                        "- A {} step gets at least `timeout={least}` (`{}: {least}`).\n",
                        floor.kind, floor.key
                    );
                }
            }
            if !c.text.is_empty() {
                text += &format!("\n{}\n", crate::redact::redact(&c.text).0);
            }
        }
        for left in &self.left_out {
            text += &format!("\nLeft out: {}\n", left.why);
        }
        text
    }

    /// Plan `text` with the conventions of its steps' folders applied: a step there that
    /// isn't a sign-off, a team or `@workiq` step and has neither a fallback nor `pin=strict`
    /// runs on the conventions' squad, unless `owner_words` name the peer or squad it is on;
    /// its steps get at least their role's minimum timeout, if set; its model steps get the
    /// conventions' `verify=` checks, and lose those that run the whole
    /// suite where the conventions leave it to CI ([`Conventions::leaves_suite_to_ci`], #2835),
    /// unless a `// decision:` line says why the plan needs them; the plan gets their `checks:`
    /// line if it has none and they agree on one, and the `wait:` lines of their `wait:
    /// overlapping` ([`Self::overlap_waits`]). `tracker` is the plans' tracker repository,
    /// which a plan can wait for a pull request of. A plan that doesn't parse is left as it is.
    pub fn apply(
        &self,
        text: &str,
        owner_words: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
        tracker: Option<&str>,
    ) -> Applied {
        let mut applied = Applied {
            text: text.to_owned(),
            notes: Vec::new(),
        };
        if self.repos.is_empty() {
            return applied;
        }
        let Ok(plan) = Plan::parse(text) else {
            return applied;
        };
        let mut edits: BTreeMap<&str, StepEdit> = BTreeMap::new();
        let mut used: Vec<&RepoConventions> = Vec::new();
        let mut changed_by: BTreeSet<&str> = BTreeSet::new();
        for step in &plan.steps {
            let Some(repo) = self.of_step(step, peers, squads) else {
                continue;
            };
            if !used.iter().any(|r| r.same_repo(repo)) {
                used.push(repo);
            }
            let c = &repo.conventions;
            let mut edit = StepEdit::default();
            if let Some(squad) = &c.squad
                && !step.approve
                && step.team.is_none()
                && step.availability.is_none()
                && step.fallback.is_none()
                && !step.pin.strict
                && step.target != Target::Squad(squad.clone())
                && !names(owner_words, &step.target)
            {
                if squads.get(squad).is_some() || squads.is_any(squad) {
                    let folder = step.share.as_deref().unwrap_or_default();
                    edit.target = Some(format!("#{squad}:{folder}"));
                } else {
                    let note = format!(
                        "The plan conventions of {} ({}) name squad #{squad}, which this \
                         profile doesn't have: the steps there stay where they are",
                        repo.folder, repo.repo
                    );
                    if !applied.notes.contains(&note) {
                        applied.notes.push(note);
                    }
                }
            }
            if step.runs_model() {
                edit.verify = c
                    .verify
                    .iter()
                    .filter(|check| !step.checks.contains(check))
                    .cloned()
                    .collect();
                // Where the conventions leave the whole suite to CI, the checks that run it go,
                // unless the owner decided why the plan needs them (#2835), or the step would be
                // left with no checks at all, which its attempts or claims may need.
                if c.leaves_suite_to_ci() && suite_decision(text).is_none() {
                    let drop: Vec<String> = step
                        .checks
                        .iter()
                        .filter(|check| runs_whole_suite(check))
                        .cloned()
                        .collect();
                    let kept = step.checks.len() - drop.len() + edit.verify.len();
                    if kept > 0 {
                        edit.drop = drop;
                    }
                }
            }
            if let Some(floor) = role(step).and_then(|r| c.timeout_floor(r, step.apply.len())) {
                edit.minimum_timeout(step, floor.minimum);
            }
            if edit.target.is_some()
                || !edit.verify.is_empty()
                || !edit.drop.is_empty()
                || edit.replace_timeout.is_some()
                || !edit.options.is_empty()
            {
                changed_by.insert(&repo.repo);
                edits.insert(&step.id, edit);
            }
        }
        applied
            .notes
            .extend(self.skipped_notes(&plan, peers, squads));
        let mut headers = Vec::new();
        let modes: BTreeSet<&str> = used
            .iter()
            .filter_map(|r| r.conventions.checks.map(PlanChecks::as_str))
            .collect();
        if plan.checks.is_none()
            && modes.len() == 1
            && let Some(mode) = modes.first()
        {
            headers.push(format!("checks: {mode}"));
            for &repo in used.iter().filter(|r| r.conventions.checks.is_some()) {
                changed_by.insert(&repo.repo);
            }
        }
        for (on, repo) in self.waits_of(&plan, None, &used, tracker) {
            headers.push(format!("wait: {}", on.wait));
            changed_by.insert(&repo.repo);
        }
        if edits.is_empty() && headers.is_empty() {
            return applied;
        }
        let lines: Vec<&str> = text.lines().collect();
        let steps = step_lines(&lines);
        let first = steps.first().map_or(lines.len(), |(at, _)| *at);
        let mut out: Vec<String> = Vec::new();
        for (n, line) in lines.iter().enumerate() {
            if n == first {
                for repo in used.iter().filter(|r| changed_by.contains(r.repo.as_str())) {
                    let comment = format!(
                        "// Plan conventions of {} ({}, {FILE}) applied",
                        repo.folder, repo.repo
                    );
                    if !lines.iter().any(|l| l.trim() == comment) {
                        out.push(comment);
                    }
                }
                out.append(&mut headers);
            }
            let edit = steps
                .iter()
                .find(|(at, _)| *at == n)
                .and_then(|(_, id)| edits.get(id.as_str()));
            out.push(match edit {
                Some(edit) => edit_line(line, edit),
                None => (*line).to_owned(),
            });
        }
        applied.text = out.join("\n");
        applied
    }

    /// Plan `text` with the conventions of its steps' folders applied as [`Self::apply`]
    /// applies them, and, for each folder whose conventions ship through pull requests
    /// ([`Conventions::ships_through_pulls`]) and in which no step opens one, a pull request
    /// step at the end ([`Self::missing_pulls`]), with their `pr_labels:` (#2890). It is the plan
    /// the plan check's **Apply the conventions** gives ([`Self::check`]), and the one Board
    /// items' **Plan it** writes.
    pub fn apply_all(
        &self,
        text: &str,
        owner_words: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
        tracker: Option<&str>,
    ) -> Applied {
        let mut applied = self.apply(text, owner_words, peers, squads, tracker);
        let Ok(plan) = Plan::parse(&applied.text) else {
            return applied;
        };
        let added: Vec<String> = self
            .missing_pulls(&plan, &applied.text, peers, squads)
            .into_iter()
            .flat_map(|missing| missing.lines)
            .collect();
        applied.text = with_steps(&applied.text, &added);
        applied
    }

    /// The pull requests plan `text` (`plan`) doesn't open (#2890): for each repository whose
    /// conventions ship through pull requests ([`Conventions::ships_through_pulls`]) and in
    /// whose folder a model works but no step opens one, the lines of the pull request steps
    /// that would, to go after the plan's last step. Each runs on the conventions' squad (one
    /// the profile has), else on who runs the folder's first model step, with the conventions'
    /// `pr_labels:` and the plan's title, after the plan's last steps
    /// (`ship after a,b pr #devs:app labels=windows Fix the parser`), and no `timeout=`: a pull
    /// request step has no limit, which `ship_timeout:` would only shorten. Where that isn't a
    /// plan that parses, it goes after the folder's last model step only, and without the title
    /// if that's what it takes. Work on separate branches (no `apply=` joins it) is joined first
    /// by a step on the same target with the conventions' `verify=` (`join after a,b #devs:app
    /// apply=a,b verify=fmt Join the work of a and b`) and, where it is longer than the default
    /// one, the timeout they give a fan-in
    /// ([`Conventions::fan_in_minimum`], or the longest a step may have where that is longer,
    /// which [`Self::short_timeouts`] then warns of), and the one pull request goes after the
    /// plan's last steps and that join, so it still waits for their sign-offs. None that parses
    /// and ships all the folder's work: no lines.
    fn missing_pulls(
        &self,
        plan: &Plan,
        text: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Vec<MissingPull<'_>> {
        let last = last_steps(plan);
        let mut taken: Vec<String> = plan.steps.iter().map(|s| s.id.clone()).collect();
        let mut added: Vec<String> = Vec::new();
        let mut found = Vec::new();
        for repo in self.used(plan, peers, squads) {
            let Some(convention) = repo.conventions.ships_through_pulls() else {
                continue;
            };
            let in_repo = |s: &&Step| {
                self.of_step(s, peers, squads)
                    .is_some_and(|r| r.same_repo(repo))
            };
            if plan.steps.iter().filter(in_repo).any(|s| s.pr) {
                continue;
            }
            let work: Vec<&Step> = plan
                .steps
                .iter()
                .filter(in_repo)
                .filter(|s| s.runs_model())
                .collect();
            let Some(first) = work.first() else {
                continue;
            };
            let folder = first.share.as_deref().unwrap_or(&repo.folder);
            let target = match &repo.conventions.squad {
                Some(squad) if squads.get(squad).is_some() || squads.is_any(squad) => {
                    format!("#{squad}:{folder}")
                }
                _ => format!("{}:{folder}", first.target),
            };
            let ends = super::pull_requests::chain_ends(plan, &work);
            let mut options = String::new();
            if !repo.conventions.pr_labels.is_empty() {
                options = format!(" labels={}", repo.conventions.pr_labels.join(","));
            }
            let title = pull_title(plan, first);
            let free = |base: &str, taken: &[String]| {
                (1..)
                    .map(|n| match n {
                        1 => base.to_owned(),
                        n => format!("{base}-{n}"),
                    })
                    .find(|id| !taken.contains(id))
                    .expect("a free name")
            };
            // Work on separate branches is joined first (a fan-in, #2309), so that one pull
            // request ships all of it after the plan's last steps, its sign-offs among them.
            let mut lines = Vec::new();
            let mut gated: Vec<String> = last.iter().map(|&id| id.to_owned()).collect();
            let mut tail: Vec<String> = ends.iter().map(|end| end.id.clone()).collect();
            if ends.len() > 1 {
                let join = free("join", &taken);
                let ids = tail.join(",");
                let mut verify = String::new();
                if !repo.conventions.verify.is_empty() {
                    verify = format!(" verify={}", repo.conventions.verify.join(","));
                }
                let timeout = (repo.conventions.fan_in_minimum(tail.len()))
                    .filter(|&secs| secs > crate::llm::copilot::TASK_TIMEOUT.as_secs())
                    .map(|secs| format!(" timeout={}", timeout_text(secs.min(MAX_TIMEOUT))))
                    .unwrap_or_default();
                lines.push(format!(
                    "{join} after {ids} {target} apply={ids}{verify}{timeout} Join the work of {}",
                    tail.join(" and ")
                ));
                gated.retain(|id| !tail.contains(id));
                gated.push(join.clone());
                taken.push(join.clone());
                tail = vec![join];
            }
            let id = free("ship", &taken);
            let parses = |line: &String| {
                let mut all = added.clone();
                all.extend(lines.iter().cloned());
                all.push(line.clone());
                Plan::parse(&with_steps(text, &all)).is_ok()
            };
            let made = [gated, tail]
                .iter()
                .flat_map(|after| {
                    let head = format!("{id} after {} pr {target}{options}", after.join(","));
                    [format!("{head} {title}"), head]
                })
                .find(parses);
            match made {
                Some(line) => {
                    taken.push(id);
                    lines.push(line);
                    added.extend(lines.iter().cloned());
                }
                // Nothing that ships all the work: no fix, and the warning stays.
                None => lines.clear(),
            }
            found.push(MissingPull {
                repo,
                folder: folder.to_owned(),
                convention,
                target,
                lines,
            });
        }
        found
    }

    /// The plan check's warnings for the pull requests `plan`, as plan `text` writes it,
    /// doesn't open where its folders' conventions ship their work through them
    /// ([`Self::missing_pulls`], #2890): its work would stay on the workers' branches. Each
    /// offers to add the pull request steps that would, where the plan parses with them.
    fn missing_pull_problems(
        &self,
        plan: &Plan,
        text: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Vec<Problem> {
        let Some(end) = plan.steps.last() else {
            return Vec::new();
        };
        self.missing_pulls(plan, text, peers, squads)
            .into_iter()
            .map(|missing| {
                let mut after = end.id.clone();
                let edits: Vec<Edit> = missing
                    .lines
                    .iter()
                    .map(|line| {
                        let edit = Edit::AddLine {
                            after: std::mem::take(&mut after),
                            line: line.clone(),
                        };
                        after = line
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_owned();
                        edit
                    })
                    .collect();
                let fixes = if edits.is_empty() {
                    Vec::new()
                } else {
                    vec![Fix {
                        label: format!("Open a pull request on {}", missing.target),
                        edits,
                    }]
                };
                Problem {
                    step: None,
                    claim: None,
                    code: Some(CODE),
                    error: false,
                    info: false,
                    details: Vec::new(),
                    message: format!(
                        "no step opens a pull request in {}, so the work stays on the workers' \
                         branches, but {} ship it through pull requests ({})",
                        missing.folder,
                        of_all(&[missing.repo]),
                        missing.convention
                    ),
                    fixes,
                }
            })
            .collect()
    }

    /// The plan check's warnings about the plan conventions of plan `text`'s folders (#2890):
    /// where it departs from them ([`Self::departures`]), the pull requests it doesn't open
    /// where they ship through pull requests ([`Self::missing_pull_problems`]), its steps
    /// that run the whole suite they leave to CI ([`Self::suite_runs`]), and its steps whose
    /// timeout is under their role's minimum ([`Self::short_timeouts`]). Each one that applying
    /// the conventions resolves also offers **Apply the conventions**, which replaces the plan
    /// with the one [`Self::apply_all`] makes of it, as drafting does: the squad, `verify=`,
    /// `checks:`, and the pull request steps with their `pr_labels:`. A plan that doesn't parse
    /// gets none: the check says why.
    pub fn check(
        &self,
        text: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
        skills: &Skills,
        checks_in: &dyn Fn(Option<&str>) -> PlanChecks,
        tracker: Option<&str>,
    ) -> Vec<Problem> {
        let Ok(plan) = Plan::parse(text) else {
            return Vec::new();
        };
        let mut found = self.departures_marked(&plan, peers, squads, skills, checks_in);
        for message in self.skipped_notes(&plan, peers, squads) {
            let warning = Problem {
                step: None,
                claim: None,
                code: Some(CODE),
                error: false,
                info: false,
                details: Vec::new(),
                message,
                fixes: Vec::new(),
            };
            found.push((warning, false));
        }
        found.extend(
            self.missing_pull_problems(&plan, text, peers, squads)
                .into_iter()
                .map(|p| {
                    let applies = !p.fixes.is_empty();
                    (p, applies)
                }),
        );
        let decided = suite_decision(text).is_some();
        found.extend(
            self.suite_runs(&plan, text, peers, squads)
                .into_iter()
                .map(|p| {
                    let applies = !decided && !p.fixes.is_empty();
                    (p, applies)
                }),
        );
        found.extend(
            self.short_timeouts(plan.steps.iter(), peers, squads)
                .into_iter()
                .map(|p| (p, false)),
        );
        let applied = self.apply_all(text, "", peers, squads, tracker).text;
        let all = (applied != text && Plan::parse(&applied).is_ok()).then(|| Fix {
            label: APPLY_ALL.into(),
            edits: vec![Edit::SetText {
                from: text.to_owned(),
                text: applied,
            }],
        });
        found
            .into_iter()
            .map(|(mut problem, applies)| {
                if applies && let Some(all) = &all {
                    problem.fixes.push(all.clone());
                }
                problem
            })
            .collect()
    }

    /// The `wait:` lines that the `wait: overlapping` of the conventions of `plan`'s steps'
    /// folders gives it, for the plans running here that have started (not `this`, the plan
    /// itself once it runs here, nor one of [`Self::unstarted`]) and the open pull requests
    /// that change the same files (not those it takes over, `supersedes:`, #2529): for each,
    /// those that settle it waiting least, for a
    /// running plan's open pull requests when the files come only from them, else for the
    /// plan or pull request ([`Overlap::narrowest_waits`]). What it waits for already isn't
    /// waited for again, and an overlap only in the conventions' shared docs
    /// ([`Conventions::shares`]) holds nothing. `tracker` is the plans' tracker repository,
    /// which a plan can wait for a pull request of.
    ///
    /// Drafting adds them ([`Self::apply`]). It is also the check the boss runs for a plan as
    /// it reaches its start (#1593), before its first step is sent, with `this` its number,
    /// whether its waits were just met or it has none: it waits for the overlapping plans that
    /// started before it, so that whichever of two starts first goes first. For the two never
    /// to run at once, these checks run one at a time, and a plan that passes one leaves
    /// [`Self::unstarted`] before the next: checked together, each would see the other as not
    /// started, and both would start.
    pub fn overlap_waits(
        &self,
        plan: &Plan,
        this: Option<u64>,
        peers: &[PeerInfo],
        squads: &SquadStore,
        tracker: Option<&str>,
    ) -> Vec<Wait> {
        self.overlap_waits_naming(plan, this, peers, squads, tracker)
            .into_iter()
            .map(|on| on.wait)
            .collect()
    }

    /// [`Self::overlap_waits`], each with the files that make the plan wait for it (#2034):
    /// those it and what it waits for both change, but the shared docs; for a wait for one of
    /// a running plan's open pull requests, those that pull request changes. Each keeps what
    /// made the guesses that the plan, or the plan it waits for, changes them: the steps whose
    /// text says so, with their sentences (#2346).
    pub fn overlap_waits_naming(
        &self,
        plan: &Plan,
        this: Option<u64>,
        peers: &[PeerInfo],
        squads: &SquadStore,
        tracker: Option<&str>,
    ) -> Vec<WaitOn> {
        let used = self.used(plan, peers, squads);
        self.waits_of(plan, this, &used, tracker)
            .into_iter()
            .map(|(on, _)| on)
            .collect()
    }

    /// [`Self::overlap_waits_naming`], with `used` the conventions of `plan`'s steps' folders,
    /// each wait with the conventions that give it.
    fn waits_of<'a>(
        &self,
        plan: &Plan,
        this: Option<u64>,
        used: &[&'a RepoConventions],
        tracker: Option<&str>,
    ) -> Vec<(WaitOn, &'a RepoConventions)> {
        // `wait: off`: the plan waits for nothing (#2577).
        if plan.wait_off {
            return Vec::new();
        }
        let files = waits::plan_files(plan, &Default::default());
        // Its own pull requests, once it runs, are what it changes.
        let own: BTreeSet<u64> = self
            .running
            .iter()
            .filter(|r| Some(r.plan) == this)
            .flat_map(|r| r.pulls.iter().copied())
            .collect();
        let mut added: Vec<(WaitOn, &RepoConventions)> = Vec::new();
        for &repo in used.iter().filter(|r| r.conventions.wait_on_overlap) {
            let shared = |file: &str| repo.conventions.shares(file);
            let started = |running: &&Running| {
                Some(running.plan) != this
                    && !self.unstarted.contains(&running.plan)
                    && running
                        .repo
                        .as_ref()
                        .is_none_or(|named| named.eq_ignore_ascii_case(&repo.repo))
            };
            let running: Vec<Running> = self.running.iter().filter(started).cloned().collect();
            let pulls: Vec<OpenPull> = self
                .pulls
                .get(&repo.repo.to_ascii_lowercase())
                .into_iter()
                .flatten()
                .filter(|pull| {
                    !own.contains(&pull.number) && !plan.supersedes_pull(&repo.repo, pull.number)
                })
                .cloned()
                .collect();
            let waitable = tracker.is_some_and(|t| t.eq_ignore_ascii_case(&repo.repo));
            let waited: Vec<Wait> = plan
                .waits
                .iter()
                .chain(added.iter().map(|(on, _)| &on.wait))
                .cloned()
                .collect();
            // Without the shared docs, so that they settle no wait either.
            let mine = files.without_files(shared);
            for overlap in waits::overlaps(&mine, &waited, &running, &pulls, waitable) {
                // A file named alone (`guide.md`) may be a shared one in a folder.
                if overlap.files.iter().all(|file| shared(file)) {
                    continue;
                }
                let kept: Vec<&String> = overlap.files.iter().filter(|f| !shared(f)).collect();
                for wait in overlap.narrowest_waits() {
                    if added.iter().any(|(on, _)| on.wait == wait) {
                        continue;
                    }
                    // A wait for one of the plan's pull requests waits for the files it changes.
                    let from = match &wait {
                        Wait::Issue(issue) if overlap.pulls.contains(&issue.number()) => {
                            pulls.iter().find(|p| p.number == issue.number())
                        }
                        _ => None,
                    };
                    let named: Vec<String> = kept
                        .iter()
                        .filter(|file| {
                            from.is_none_or(|p| p.files.iter().any(|t| waits::same_file(file, t)))
                        })
                        .map(|file| (*file).clone())
                        .collect();
                    let on = WaitOn {
                        guesses: overlap.guesses_for(&named),
                        files: named,
                        overlap: Some(true),
                        ..WaitOn::new(wait)
                    };
                    added.push((on, repo));
                }
            }
        }
        added
    }

    /// Whether the conventions of `plan`'s steps' folders make it wait on overlapping work
    /// (`wait: overlapping`): only then has the check at its start anything to look at. A plan
    /// with `wait: off` waits for nothing (#2577).
    pub fn waits_on_overlap(&self, plan: &Plan, peers: &[PeerInfo], squads: &SquadStore) -> bool {
        !plan.wait_off
            && self
                .used(plan, peers, squads)
                .iter()
                .any(|r| r.conventions.wait_on_overlap)
    }

    /// The conventions `plan`'s steps follow, each once, in the order of its steps.
    fn used(&self, plan: &Plan, peers: &[PeerInfo], squads: &SquadStore) -> Vec<&RepoConventions> {
        let mut used: Vec<&RepoConventions> = Vec::new();
        for step in &plan.steps {
            if let Some(repo) = self.of_step(step, peers, squads)
                && !used.iter().any(|r| r.same_repo(repo))
            {
                used.push(repo);
            }
        }
        used
    }

    /// The notes on the keys left out of the conventions `plan`'s steps follow, each distinct
    /// note once, in the order of its steps. Unlike [`Self::used`], this looks at every step's
    /// conventions: two folders linked to one repository can hold different ones.
    fn skipped_notes(&self, plan: &Plan, peers: &[PeerInfo], squads: &SquadStore) -> Vec<String> {
        let mut seen = BTreeSet::new();
        plan.steps
            .iter()
            .filter_map(|step| self.of_step(step, peers, squads))
            .flat_map(|repo| repo.conventions.skipped.values())
            .filter(|note| seen.insert(*note))
            .cloned()
            .collect()
    }

    /// The plan check's warnings (it runs anyway) for model steps of `plan`, as plan `text`
    /// writes it, that run the whole suite (`verify=test`, `verify=claims`) where their
    /// folder's plan conventions leave it to the pull request's CI
    /// ([`Conventions::leaves_suite_to_ci`], #2835), each naming its step, with a fix that
    /// takes those checks out when the step keeps others. A `// decision:` line that says why
    /// the plan runs the suite ([`suite_decision`]) is named in each.
    pub fn suite_runs(
        &self,
        plan: &Plan,
        text: &str,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Vec<Problem> {
        let decided = suite_decision(text);
        let mut found = Vec::new();
        for step in plan.steps.iter().filter(|s| s.runs_model()) {
            let Some(repo) = self.of_step(step, peers, squads) else {
                continue;
            };
            if !repo.conventions.leaves_suite_to_ci() {
                continue;
            }
            let suite: Vec<&str> = step
                .checks
                .iter()
                .map(String::as_str)
                .filter(|check| runs_whole_suite(check))
                .collect();
            if suite.is_empty() {
                continue;
            }
            let option = format!("verify={}", suite.join(","));
            let mut message = format!(
                "step {} runs the whole test suite ({option}), which {} leave to the pull \
                 request's CI",
                step.id,
                of_all(&[repo])
            );
            match decided {
                Some(why) => message += &format!(", though the plan decides why: {why}"),
                None => {
                    message += ": run only their checks, and `changed` for the tests the step \
                                adds or changes"
                }
            }
            message += " (checks: ci)";
            let fixes = if step.checks.len() > suite.len() {
                vec![Fix {
                    label: format!("Remove {option}"),
                    edits: vec![Edit::Remove {
                        step: step.id.clone(),
                        option,
                    }],
                }]
            } else {
                Vec::new()
            };
            found.push(Problem {
                step: Some(step.id.clone()),
                claim: None,
                code: Some(CODE),
                error: false,
                info: false,
                details: Vec::new(),
                message,
                fixes,
            });
        }
        found
    }

    /// Just the warnings for fan-ins that apply several steps' work (#3827).
    pub fn short_fan_ins(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Vec<Problem> {
        self.short_timeouts(plan.steps.iter().filter(|s| joins(s)), peers, squads)
    }

    /// Warn about timeouts below the role's minimum and offer to set it, unless it exceeds
    /// the longest `timeout=`. Without `timeout=`, check the default where there is one.
    fn short_timeouts<'a>(
        &self,
        steps: impl Iterator<Item = &'a Step>,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Vec<Problem> {
        let mut found = Vec::new();
        for step in steps {
            let Some(role) = role(step) else {
                continue;
            };
            let Some(timeout) = step.timeout.or_else(|| default_timeout(step)) else {
                continue;
            };
            let Some(floor) = self
                .of_step(step, peers, squads)
                .and_then(|repo| repo.conventions.timeout_floor(role, step.apply.len()))
            else {
                continue;
            };
            let minimum = floor.minimum;
            if timeout >= minimum {
                continue;
            }
            let has = timeout_text(timeout);
            let has = match step.timeout {
                Some(_) => format!("`timeout={has}`"),
                None => format!("default timeout of {has} (it sets no `timeout=`)"),
            };
            let base = timeout_text(floor.base);
            let mut branches = String::new();
            if role == Role::Join && step.fans_in() {
                branches = format!(" for {} branches", step.apply.len());
            }
            if minimum > floor.base {
                let each = timeout_text(FAN_IN_BRANCH_SECS);
                branches += &format!(", {base} plus {each} for each past three");
            }
            let (over, fixes) = if minimum > MAX_TIMEOUT {
                let most = timeout_text(MAX_TIMEOUT);
                let over = format!(
                    "; `timeout=` takes at most {most}, so join fewer branches or shorten the \
                     conventions' minimum"
                );
                (over, Vec::new())
            } else {
                let option = format!("timeout={}", timeout_text(minimum));
                let fix = Fix {
                    label: format!("Set {option}"),
                    edits: vec![Edit::Add {
                        step: step.id.clone(),
                        option,
                    }],
                };
                (String::new(), vec![fix])
            };
            found.push(Problem {
                step: Some(step.id.clone()),
                claim: None,
                code: Some(CODE),
                error: false,
                info: false,
                details: Vec::new(),
                message: format!(
                    "step {}'s {has} is shorter than the plan conventions' {} minimum of \
                     {}{branches}{over} ({}: {base})",
                    step.id,
                    floor.kind,
                    timeout_text(minimum),
                    floor.key
                ),
                fixes,
            });
        }
        found
    }

    /// Where `plan`, written by hand, departs from the plan conventions of its steps'
    /// folders, as the plan check's warnings (it runs anyway), each ending with the
    /// convention it is about as the conventions write it (`(squad: devs)`): a step there on
    /// another peer or squad than the conventions' squad (one the profile has), unless it is
    /// a sign-off, a team or availability step or falls back to that squad; a model step
    /// without their `verify=` checks; a model step that names no model or effort, as its own
    /// (`model=`, `effort=`), its plan's (`model:`, `effort:`) or the model its agent sets
    /// (`agent=`, one of the agents of `skills`, see [`names_model`]), where they give kinds of
    /// work their own (`models:`), with a fix for each kind; the plan's checks running
    /// elsewhere than their `checks:` says (with no `checks:` line, where `checks_in` says the
    /// profile runs them for each step's folder); and a change (see [`changes`]) of more or fewer steps than
    /// their `steps:`. Their `wait:` is in [`Self::overlap_problems`]. A step off their squad
    /// is offered **Run on #squad:folder**, which moves each such step of the folder there
    /// (one that falls back to another squad stays: it has no such fix), where the plan still
    /// parses with them there.
    pub fn departures(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        skills: &Skills,
        checks_in: &dyn Fn(Option<&str>) -> PlanChecks,
    ) -> Vec<Problem> {
        self.departures_marked(plan, peers, squads, skills, checks_in)
            .into_iter()
            .map(|(problem, _)| problem)
            .collect()
    }

    /// [`Self::departures`], each with whether [`Self::apply`] resolves it.
    fn departures_marked(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        skills: &Skills,
        checks_in: &dyn Fn(Option<&str>) -> PlanChecks,
    ) -> Vec<(Problem, bool)> {
        let warn = |step: Option<&str>, message: String, fixes: Vec<Fix>| Problem {
            step: step.map(str::to_owned),
            claim: None,
            code: Some(CODE),
            error: false,
            info: false,
            details: Vec::new(),
            message,
            fixes,
        };
        let off_squad = |step: &Step, squad: &str| {
            (squads.get(squad).is_some() || squads.is_any(squad))
                && !step.approve
                && step.team.is_none()
                && step.availability.is_none()
                && !step.pin.strict
                && step.target != Target::Squad(squad.to_owned())
                && step.fallback.as_ref().is_none_or(|f| f.squad != squad)
        };
        // Each repository's steps off its conventions' squad that can move there, as
        // [`Self::apply`] moves them.
        let mut moves: BTreeMap<&str, Vec<Edit>> = BTreeMap::new();
        for step in plan.steps.iter().filter(|s| s.fallback.is_none()) {
            if let Some(repo) = self.of_step(step, peers, squads)
                && let Some(squad) = &repo.conventions.squad
                && off_squad(step, squad)
            {
                let folder = step.share.as_deref().unwrap_or_default();
                moves
                    .entry(repo.repo.as_str())
                    .or_default()
                    .push(Edit::SetTarget {
                        step: step.id.clone(),
                        target: format!("#{squad}:{folder}"),
                    });
            }
        }
        // A move the plan wouldn't parse with, such as work on separate branches that a pull
        // request step's peer kept apart, isn't offered.
        moves.retain(|_, edits| {
            let mut moved = plan.clone();
            for edit in edits.iter() {
                if let Edit::SetTarget { step, target } = edit
                    && let Some(step) = moved.steps.iter_mut().find(|s| s.id == *step)
                    && let Some(squad) = target.strip_prefix('#').and_then(|t| t.split(':').next())
                {
                    step.target = Target::Squad(squad.to_owned());
                    step.fallback = None;
                }
            }
            moved.validate().is_ok()
        });
        let mut found = Vec::new();
        for step in &plan.steps {
            let Some(repo) = self.of_step(step, peers, squads) else {
                continue;
            };
            let c = &repo.conventions;
            if let Some(squad) = &c.squad
                && off_squad(step, squad)
            {
                let folder = step.share.as_deref().unwrap_or_default();
                let fixes = match moves.get(repo.repo.as_str()) {
                    Some(edits) if step.fallback.is_none() => vec![Fix {
                        label: format!("Run on #{squad}:{folder}"),
                        edits: edits.clone(),
                    }],
                    _ => Vec::new(),
                };
                let applies = !fixes.is_empty();
                found.push((
                    warn(
                        Some(&step.id),
                        format!(
                            "runs on {}:{folder}, but {} run the folder's steps on \
                             #{squad}:{folder} (squad: {squad})",
                            step.target,
                            of_all(&[repo])
                        ),
                        fixes,
                    ),
                    applies,
                ));
            }
            let missing: Vec<&str> = c
                .verify
                .iter()
                .filter(|check| !step.checks.contains(check))
                .map(String::as_str)
                .collect();
            if step.runs_model() && !missing.is_empty() {
                let option = format!("verify={}", missing.join(","));
                found.push((
                    warn(
                        Some(&step.id),
                        format!(
                            "doesn't run {option}, but {} give each model step verify={} \
                             (verify: {})",
                            of_all(&[repo]),
                            c.verify.join(","),
                            c.verify.join(", ")
                        ),
                        vec![Fix {
                            label: format!("Add {option}"),
                            edits: vec![Edit::Add {
                                step: step.id.clone(),
                                option,
                            }],
                        }],
                    ),
                    true,
                ));
            }
            // A plan's or a step's own model and effort hold over `models:` (#2269), and so does
            // the model its agent sets (#2340), which a fix's `model=` would override.
            if step.runs_model() && !c.models.is_empty() && !names_model(step, plan, skills) {
                let fixes = c
                    .models
                    .iter()
                    .map(|(work, given)| Fix {
                        label: format!("Add {} ({} work)", given.options(), work.name()),
                        edits: given
                            .options()
                            .split(' ')
                            .map(|option| Edit::Add {
                                step: step.id.clone(),
                                option: option.to_owned(),
                            })
                            .collect(),
                    })
                    .collect();
                found.push((
                    warn(
                        Some(&step.id),
                        format!(
                            "names no model= or effort=, nor does the plan (model:, effort:), \
                             but {} give kinds of work their own (models: {})",
                            of_all(&[repo]),
                            c.models_line()
                        ),
                        fixes,
                    ),
                    false,
                ));
            }
        }
        let used = self.used(plan, peers, squads);
        let saying: Vec<&RepoConventions> = used
            .iter()
            .copied()
            .filter(|r| r.conventions.checks.is_some())
            .collect();
        let modes: BTreeSet<&str> = saying
            .iter()
            .filter_map(|r| r.conventions.checks.map(PlanChecks::as_str))
            .collect();
        if modes.len() == 1
            && let Some(mode) = modes.first().copied()
            && let Some(wanted) = PlanChecks::parse(mode)
        {
            let runs = match plan.checks {
                Some(runs) => runs,
                // Each step runs them as the profile says for its folder.
                None => plan
                    .steps
                    .iter()
                    .filter(|step| {
                        self.of_step(step, peers, squads)
                            .is_some_and(|r| r.conventions.checks.is_some())
                    })
                    .map(|step| checks_in(step.share.as_deref()))
                    .find(|&runs| runs != wanted)
                    .unwrap_or(wanted),
            };
            if runs != wanted {
                let now = match plan.checks {
                    Some(_) => format!(
                        "the plan runs checks {} (checks: {})",
                        where_checks(runs),
                        runs.as_str()
                    ),
                    None => format!(
                        "the plan has no checks: line, so checks run as the profile says, {}",
                        where_checks(runs)
                    ),
                };
                // Applying the conventions gives a plan a `checks:` line only where it has none.
                found.push((
                    warn(
                        None,
                        format!(
                            "{now}, but {} run them {} (checks: {mode})",
                            of_all(&saying),
                            where_checks(wanted)
                        ),
                        vec![Fix {
                            label: format!("Set checks: {mode}"),
                            edits: vec![Edit::SetHeader {
                                header: "checks",
                                value: Some(mode.to_owned()),
                            }],
                        }],
                    ),
                    plan.checks.is_none(),
                ));
            }
        }
        for (pr, change) in changes(plan) {
            let follows: Vec<&RepoConventions> = match pr {
                Some(pr) => self.of_step(pr, peers, squads).into_iter().collect(),
                None => used.clone(),
            };
            for repo in follows {
                let Some(wanted) = repo.conventions.steps else {
                    continue;
                };
                if wanted.allows(change.len()) {
                    continue;
                }
                let ids: Vec<&str> = change.iter().map(|s| s.id.as_str()).collect();
                let has = format!("{} ({})", steps(change.len()), ids.join(", "));
                found.push((
                    warn(
                        pr.map(|s| s.id.as_str()),
                        format!(
                            "{} {has}, but {} give a change {} (steps: {wanted})",
                            if pr.is_some() {
                                "its change has"
                            } else {
                                "the plan's change has"
                            },
                            of_all(&[repo]),
                            wanted.words()
                        ),
                        Vec::new(),
                    ),
                    false,
                ));
            }
        }
        found
    }

    /// The plan check's warnings about `overlaps`, the running plans and open pull requests
    /// that change the files `plan` does ([`Overlap::problem`]): each on one short line that
    /// counts the files, which its details list (#2739). Where the conventions of its
    /// steps' folders make a plan wait for them, one it can wait for says so
    /// (`(wait: overlapping)`), listing the files that make it wait first, then the shared docs
    /// it changes besides, apart (#2034), and says plainly that they add the wait when the plan
    /// starts, so that deleting its `wait:` lines doesn't stop it: beside **Run after it**, it
    /// offers **Run without waiting**, which sets `wait: off` (#2577). A plan with `wait: off`
    /// is told it waits for nothing, and **Run after it** replaces that line. One that holds no
    /// plan ([`Self::overlap_waits`]) is a note, without a fix to wait for it: one with a plan
    /// that hasn't started ([`Self::unstarted`]), and the overlaps only in the shared docs of
    /// each of those conventions, which fold into one info note at the end (`(shared: ...)`),
    /// naming each of their plans and shared docs once.
    pub fn overlap_problems(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        overlaps: &[Overlap],
    ) -> Vec<Problem> {
        let waiting: Vec<&RepoConventions> = self
            .used(plan, peers, squads)
            .into_iter()
            .filter(|r| r.conventions.wait_on_overlap)
            .collect();
        let conventions = of_all(&waiting);
        let no_wait = |file: &str| waiting.iter().all(|r| r.conventions.shares(file));
        let mut found = Vec::new();
        let mut only_shared: Vec<&Overlap> = Vec::new();
        for overlap in overlaps {
            let mut problem = overlap.problem();
            if plan.wait_off {
                // `wait: off` is its only `wait:` line, which a wait replaces.
                for fix in &mut problem.fixes {
                    fix.edits.insert(
                        0,
                        Edit::SetHeader {
                            header: "wait",
                            value: None,
                        },
                    );
                }
            }
            if overlap.wait.is_none() || waiting.is_empty() {
                found.push(problem);
                continue;
            }
            let (docs, files): (Vec<String>, Vec<String>) =
                overlap.files.iter().cloned().partition(|f| no_wait(f));
            if files.is_empty() && !docs.is_empty() {
                only_shared.push(overlap);
                continue;
            }
            // A plan's open pull requests are started work.
            let unstarted = overlap
                .plan
                .filter(|n| overlap.pull.is_none() && self.unstarted.contains(n));
            if unstarted.is_some() {
                problem.fixes.clear();
            }
            let why = if plan.wait_off {
                format!(
                    "{conventions} make a plan wait for the running plans and open pull requests \
                     that change the same files (wait: overlapping), but this plan waits for \
                     nothing (wait: off): both run, and their pull requests may conflict"
                )
            } else if let Some(n) = unstarted {
                format!(
                    "plan {n} hasn't started, so it makes no plan wait: whichever of the two \
                     starts first goes first, and the other waits for it when it starts, as \
                     {conventions} say (wait: overlapping)"
                )
            } else {
                problem.fixes.push(run_without_waiting(plan));
                format!(
                    "{conventions} make a plan wait for the running plans and open pull \
                     requests that change the same files (wait: overlapping): they add this \
                     wait when the plan starts, even without a wait: line, so deleting its \
                     wait: lines doesn't stop it. Run without waiting (wait: off) starts it at \
                     once, and their pull requests may conflict"
                )
            };
            problem.message = format!("{}: {why}", overlap.naming(&docs));
            // The files that make it wait first, then the shared docs, apart (#2034, #2739).
            problem.details = files
                .into_iter()
                .chain(
                    docs.iter()
                        .map(|doc| format!("{doc} (shared doc: makes no wait)")),
                )
                .collect();
            found.push(problem);
        }
        found.extend(shared_note(&only_shared, &waiting));
        found
    }

    /// `files`, those `plan` changes, but the shared docs of the conventions of its steps'
    /// folders that make a plan wait on overlapping work, which make no plan wait (#2034).
    pub fn waiting_files(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        files: &waits::PlanFiles,
    ) -> waits::PlanFiles {
        let no_wait = self.makes_no_wait(plan, peers, squads);
        files.without_files(|file| no_wait(file))
    }

    /// `files`, in their order, but the shared docs [`Self::waiting_files`] leaves out: those
    /// a wait names while it waits, whatever gave them (#2034).
    pub fn waiting_named(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
        files: &[String],
    ) -> Vec<String> {
        let no_wait = self.makes_no_wait(plan, peers, squads);
        files.iter().filter(|f| !no_wait(f)).cloned().collect()
    }

    /// Whether a file is a shared doc of each of the conventions of `plan`'s steps' folders
    /// that make a plan wait on overlapping work, so it makes no plan wait; false for every
    /// file without such conventions.
    fn makes_no_wait(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> impl Fn(&str) -> bool + '_ {
        let waiting: Vec<&RepoConventions> = self
            .used(plan, peers, squads)
            .into_iter()
            .filter(|r| r.conventions.wait_on_overlap)
            .collect();
        move |file| !waiting.is_empty() && waiting.iter().all(|r| r.conventions.shares(file))
    }
}

/// **Run without waiting** on a warning about an overlap that makes `plan` wait (#2577): it
/// waits for nothing (`wait: off`), in place of its `wait:` lines.
fn run_without_waiting(plan: &Plan) -> Fix {
    let mut edits: Vec<Edit> = plan
        .waits
        .iter()
        .map(|_| Edit::SetHeader {
            header: "wait",
            value: None,
        })
        .collect();
    edits.push(Edit::AddHeader {
        header: "wait",
        value: "off".to_owned(),
    });
    Fix {
        label: "Run without waiting".to_owned(),
        edits,
    }
}

/// The plan check's one info note for `overlaps`, those only in the shared docs of `waiting`
/// (#2034): "Like plans 1396 and 1406, it changes README.md, which is shared docs and makes no
/// plan wait: ...". None without them.
fn shared_note(overlaps: &[&Overlap], waiting: &[&RepoConventions]) -> Option<Problem> {
    if overlaps.is_empty() {
        return None;
    }
    let mut plans: Vec<String> = Vec::new();
    let mut pulls: Vec<String> = Vec::new();
    let mut docs: Vec<String> = Vec::new();
    for overlap in overlaps {
        let (list, who) = match (overlap.plan, overlap.pull) {
            (Some(n), _) => (&mut plans, n.to_string()),
            (None, Some(n)) => (&mut pulls, format!("#{n}")),
            (None, None) => continue,
        };
        if !list.contains(&who) {
            list.push(who);
        }
        for file in &overlap.files {
            if !docs.contains(file) {
                docs.push(file.clone());
            }
        }
    }
    let named = |list: &[String], one: &str, many: &str| match list {
        [] => None,
        [n] => Some(format!("{one} {n}")),
        _ => Some(format!("{many} {}", waits::listed(list))),
    };
    let like: Vec<String> = [
        named(&plans, "plan", "plans"),
        named(&pulls, "open pull request", "open pull requests"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let are = if docs.len() == 1 {
        "is shared docs and makes"
    } else {
        "are shared docs and make"
    };
    Some(Problem {
        step: None,
        claim: None,
        code: Some("plan_overlap"),
        error: false,
        info: true,
        details: Vec::new(),
        message: format!(
            "Like {}, it changes {}, which {are} no plan wait: updating a pull request's branch \
             resolves conflicts there, as {} say ({})",
            like.join(" and "),
            waits::listed(&docs),
            of_all(waiting),
            shared_lines(waiting)
        ),
        fixes: Vec::new(),
    })
}

/// "the plan conventions of app (acme/app)", for each of `repos`.
fn of_all(repos: &[&RepoConventions]) -> String {
    let named: Vec<String> = repos
        .iter()
        .map(|r| format!("{} ({})", r.folder, r.repo))
        .collect();
    format!("the plan conventions of {}", named.join(" and "))
}

/// "shared: README.md, CHANGELOG.md", the shared docs of each of `repos` (README.md and
/// CHANGELOG.md where they don't say), each once.
fn shared_lines(repos: &[&RepoConventions]) -> String {
    let lines: BTreeSet<String> = repos
        .iter()
        .map(|r| format!("shared: {}", r.conventions.shared_docs().join(", ")))
        .collect();
    lines.into_iter().collect::<Vec<_>>().join("; ")
}

/// Where checks run with `checks:` `mode`, in words.
fn where_checks(mode: PlanChecks) -> &'static str {
    match mode {
        PlanChecks::Local => "on the worker",
        PlanChecks::Ci => "in the pull request's CI",
        PlanChecks::Auto => "wherever they finished faster lately",
    }
}

/// Whether model step `step` of `plan` names its model or reasoning effort: its own (`model=`,
/// `effort=`), its plan's (`model:`, `effort:`) or the model its agent sets (`agent=`, one of
/// the agents of `skills`), as the plan check and the estimate resolve it ([`with_agent`]). An
/// agent that doesn't exist is the plan check's error: then only the step's and its plan's count.
fn names_model(step: &Step, plan: &Plan, skills: &Skills) -> bool {
    step.model.is_some()
        || step.effort.is_some()
        || plan.model.is_some()
        || plan.effort.is_some()
        || with_agent(step, plan, skills).is_ok_and(|agented| agented.model.is_some())
}

/// The changes `plan` makes, each with its steps in plan order: a pull request step with
/// the steps it comes after, directly or through others; a plan without one is one change
/// of all its steps. Availability steps are in none.
fn changes(plan: &Plan) -> Vec<(Option<&Step>, Vec<&Step>)> {
    let counted = |s: &&Step| s.availability.is_none();
    let prs: Vec<&Step> = plan.steps.iter().filter(|s| s.pr).collect();
    if prs.is_empty() {
        return vec![(None, plan.steps.iter().filter(counted).collect())];
    }
    prs.into_iter()
        .map(|pr| {
            let before = super::ancestors(plan, &pr.id);
            let change: Vec<&Step> = plan
                .steps
                .iter()
                .filter(|s| s.id == pr.id || before.contains(&s.id))
                .filter(counted)
                .collect();
            (Some(pr), change)
        })
        .collect()
}

/// Whether the owner's words name `target`: `@peer` or `#squad`, as a whole name.
fn names(words: &str, target: &Target) -> bool {
    let named = match target {
        Target::Peer(name) => format!("@{name}"),
        Target::Squad(name) => format!("#{name}"),
        Target::Workiq => return true,
    };
    words.match_indices(&named).any(|(at, _)| {
        !words[at + named.len()..]
            .starts_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    })
}

/// The step lines of plan text `lines`, by index, with each step's id: the lines that
/// aren't comments, settings (`kind:`, `wait:`...) or the lines indented under a step or
/// `about:`.
fn step_lines(lines: &[&str]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        let at = n;
        n += 1;
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or_default();
        let about = line.starts_with("about:");
        if first.contains(':') && !about {
            continue;
        }
        n = continuation_after(lines, at).1;
        if !about {
            found.push((at, first.to_owned()));
        }
    }
    found
}

/// The plan's last steps, which a pull request step at its end comes after: those no other
/// step comes after, leaving out pull request and availability steps (#2890).
fn last_steps(plan: &Plan) -> Vec<&str> {
    let counted = |s: &&Step| !s.pr && s.availability.is_none();
    plan.steps
        .iter()
        .filter(counted)
        .filter(|s| {
            !plan
                .steps
                .iter()
                .filter(counted)
                .any(|other| other.after.contains(&s.id))
        })
        .map(|s| s.id.as_str())
        .collect()
}

/// The title of a pull request step `plan` lacks: the first line of its description, else
/// its first claim, else what its folder's first model step `first` does, as a task's title
/// ([`crate::llm::title_of`]).
fn pull_title(plan: &Plan, first: &Step) -> String {
    let source = plan
        .about
        .as_deref()
        .and_then(|about| about.lines().find(|l| !l.trim().is_empty()))
        .map(str::to_owned)
        .or_else(|| plan.claims.first().map(|c| c.text.clone()))
        .unwrap_or_else(|| first.own_text().to_owned());
    let title = crate::llm::title_of(&source);
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Plan `text` with step lines `added` after its last step and the lines it continues on,
/// where the plan check's fix puts a line after it (ui/plan-text.js).
fn with_steps(text: &str, added: &[String]) -> String {
    if added.is_empty() {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.lines().collect();
    let at = match step_lines(&lines).last() {
        Some(&(at, _)) => {
            let mut end = continuation_after(&lines, at).1;
            while end > at + 1 && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            end
        }
        None => lines.len(),
    };
    let mut out: Vec<&str> = lines[..at].to_vec();
    out.extend(added.iter().map(String::as_str));
    out.extend(&lines[at..]);
    out.join("\n")
}

/// The byte ranges of `line`'s words.
fn word_spans(line: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                spans.push((s, i));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        spans.push((s, line.len()));
    }
    spans
}

/// Step line `line` with `edit`: who runs it replaced, its added checks as a `verify=`
/// option after who runs it (and its fallback), and its dropped checks taken out of its own
/// `verify=` options.
fn edit_line(line: &str, edit: &StepEdit) -> String {
    let spans = word_spans(line);
    let word = |i: usize| spans.get(i).map(|&(a, b)| &line[a..b]);
    let mut at = 1;
    if word(at) == Some("after") {
        at += 2;
    }
    if matches!(word(at), Some("approve" | "team" | "pr")) {
        at += 1;
    }
    let Some(&(start, end)) = spans.get(at) else {
        return line.to_owned();
    };
    let fallback = word(at + 1) == Some("or") && word(at + 2).is_some_and(|w| w.starts_with('#'));
    let options_at = if fallback { spans[at + 2].1 } else { end };
    let mut out = line[..start].to_owned();
    out += edit.target.as_deref().unwrap_or(&line[start..end]);
    out += &line[end..options_at];
    if !edit.verify.is_empty() {
        out += &format!(" verify={}", edit.verify.join(","));
    }
    for option in &edit.options {
        out += &format!(" {option}");
    }
    out += &edit_options(&line[options_at..], edit);
    out
}

/// Plan `text` with `option` (such as `agent=fin-analyst@1.2.0`) added to step `step`'s line,
/// after who runs it, as the plan check's fixes add one (ui/plan-text.js); its other lines as
/// they are. None: the plan has no such step.
pub(crate) fn with_option(text: &str, step: &str, option: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let (at, _) = step_lines(&lines).into_iter().find(|(_, id)| id == step)?;
    let edit = StepEdit {
        options: vec![option.to_owned()],
        ..StepEdit::default()
    };
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    out[at] = edit_line(lines[at], &edit);
    let mut edited = out.join("\n");
    if text.ends_with('\n') {
        edited.push('\n');
    }
    Some(edited)
}

/// Step line `line` without `check` in its `verify=` and `force=` options, and without one this
/// empties. Where `check` is the step's `only` one, its `attempts=` goes too.
pub(crate) fn without_check(line: &str, check: &str, only: bool) -> String {
    let edit = StepEdit {
        drop: vec![check.to_owned()],
        drop_forced: true,
        drop_attempts: only,
        ..StepEdit::default()
    };
    edit_line(line, &edit)
}

/// Replace an existing timeout and drop checks only in the options before what to do.
fn edit_options(rest: &str, edit: &StepEdit) -> String {
    if edit.drop.is_empty() && edit.replace_timeout.is_none() {
        return rest.to_owned();
    }
    let spans = word_spans(rest);
    let mut out = String::new();
    let mut copied = 0;
    let mut replace_timeout = edit.replace_timeout;
    let mut i = 0;
    while let Some(&(start, end)) = spans.get(i) {
        let word = &rest[start..end];
        if word == "using" {
            i += 2;
            continue;
        }
        if !word.contains('=') {
            break;
        }
        if word.starts_with("timeout=")
            && let Some(secs) = replace_timeout.take()
        {
            out += &rest[copied..start];
            out += &format!("timeout={}", timeout_text(secs));
            copied = end;
        }
        if edit.drop_attempts && word.starts_with("attempts=") {
            out += &rest[copied..start];
            out.truncate(out.trim_end().len());
            copied = end;
        }
        if !edit.drop.is_empty()
            && let Some((key @ ("verify" | "force"), checks)) = word.split_once('=')
            && (key == "verify" || edit.drop_forced)
        {
            let kept: Vec<&str> = checks
                .split(',')
                .map(str::trim)
                .filter(|check| !check.is_empty() && !edit.drop.iter().any(|d| d == check))
                .collect();
            out += &rest[copied..start];
            if kept.is_empty() {
                out.truncate(out.trim_end().len());
            } else {
                out += &format!("{key}={}", kept.join(","));
            }
            copied = end;
        }
        i += 1;
    }
    out += &rest[copied..];
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_docs_give_every_key_the_reader_knows_its_first_release() {
        // Probe the reader's literals as in plan::parsing::parser_words. A bad value
        // still means the key is known, even if it hasn't been added to KEY_SINCE.
        let reader: BTreeSet<_> = regex::Regex::new(r#""([a-z][a-z0-9_-]*)""#)
            .unwrap()
            .captures_iter(include_str!("conventions.rs"))
            .map(|c| c.get(1).unwrap().as_str())
            .filter(|key| {
                !Conventions::default()
                    .read_key(key, Vec::new())
                    .is_err_and(|e| e.to_string().contains("isn't known to this agent"))
            })
            .collect();
        let releases: BTreeMap<_, _> = KEY_SINCE.iter().copied().collect();
        assert_eq!(
            releases.len(),
            KEY_SINCE.len(),
            "duplicate key in KEY_SINCE"
        );
        assert_eq!(reader, releases.keys().copied().collect());

        let mut documented = BTreeMap::new();
        for row in include_str!("../../docs/plan-conventions.md")
            .lines()
            .skip_while(|line| !line.starts_with("| Key | Since |"))
            .skip(2)
            .take_while(|line| line.starts_with('|'))
        {
            // Split at cell boundaries, not the escaped pipes in `checks: local\|ci\|auto`.
            let mut cells = row.split(" | ");
            let example = cells.next().unwrap().strip_prefix("| `").unwrap();
            let key = example.split_once(':').unwrap().0;
            let since = cells.next().unwrap().strip_prefix('v').unwrap();
            assert!(documented.insert(key, since).is_none(), "duplicate {key}");
        }
        assert_eq!(documented, releases);
    }

    #[test]
    fn plan_conventions_read_their_front_matter_and_refuse_what_they_cant_use() {
        let read = Conventions::parse(
            "---\nsquad: '#devboxes'\nchecks: CI\nverify: fmt, clippy\nwait: overlapping\n\
             steps: 2-5\npr_labels: windows, ci: slow\nflaky: agents::one, ui::two\n\
             code_timeout: 90m\ndocs_timeout: 30m\nreview_timeout: 75m\n\
             fan_in_timeout: 45m\nship_timeout: 3h\n---\n\
             - Each step runs only the tests it adds or changes.\n",
        )
        .unwrap();
        assert_eq!(
            read,
            Conventions {
                squad: Some("devboxes".into()),
                checks: Some(PlanChecks::Ci),
                verify: vec!["fmt".into(), "clippy".into()],
                force: Vec::new(),
                wait_on_overlap: true,
                shared: None,
                steps: Some(StepsPerChange { min: 2, max: 5 }),
                pr_labels: vec!["windows".into(), "ci: slow".into()],
                flaky: vec!["agents::one".into(), "ui::two".into()],
                models: BTreeMap::new(),
                code_timeout: Some(90 * 60),
                docs_timeout: Some(30 * 60),
                review_timeout: Some(75 * 60),
                fan_in_timeout: Some(45 * 60),
                ship_timeout: Some(3 * 3600),
                text: "- Each step runs only the tests it adds or changes.".into(),
                skipped: BTreeMap::new(),
            }
        );
        assert_eq!(
            StepsPerChange::parse("4"),
            Some(StepsPerChange { min: 1, max: 4 })
        );
        for text in ["0", "5-2", "many", "2-"] {
            assert_eq!(StepsPerChange::parse(text), None, "{text}");
        }
        for (text, said) in [
            (
                "---\nverify: fmt, a=b\n---\n",
                "verify: \"a=b\" isn't a check's name",
            ),
            ("---\nwait: soon\n---\n", "wait: takes overlapping or off"),
            ("---\npr_labels:\n---\n", "pr_labels: needs label names"),
            (
                "---\npr_labels: a, b, c, d, e, f, g, h, i, j, k\n---\n",
                "pr_labels: names at most 10 labels",
            ),
        ] {
            let error = format!("{:#}", Conventions::parse(text).unwrap_err());
            assert!(error.contains(said), "{error}");
        }
    }

    fn convention_warnings(linked: &Linked, text: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        linked
            .check(
                text,
                &[],
                &SquadStore::default(),
                &Skills::new(dir.path().join("skills")),
                &|_| PlanChecks::Local,
                None,
            )
            .into_iter()
            .filter(|p| p.code == Some(CODE) && !p.error && !p.info)
            .map(|p| p.message)
            .collect()
    }

    #[test]
    fn an_unknown_convention_is_reported_once_and_the_rest_still_apply() {
        let linked = linked_app(
            "---\nsquad: any\nchecks: ci\nverify: fmt\nforce: clippy\nfuture: first\n\
             wait: overlapping\nshared: docs/**\nsteps: 2-5\npr_labels: windows\n\
             flaky: agents::one\nmodels: docs high\nfan_in_timeout: 45m\nfuture: second\n\
             ---\nKeep the tests focused.",
            vec![running_in_app(
                7,
                "Parser",
                "a @w1:app Change src/parser.rs",
            )],
        );
        let c = &linked.repos[0].conventions;
        let note = format!(
            "plan conventions: `future:` isn't known to this agent (v{}): it is left out",
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(c.skipped, BTreeMap::from([("future".into(), note.clone())]));
        assert_eq!(c.shared_docs(), ["docs/**"]);
        assert_eq!(c.steps, Some(StepsPerChange { min: 2, max: 5 }));
        assert_eq!(c.flaky, ["agents::one"]);
        assert_eq!(c.models_line(), "docs high");
        assert_eq!(c.fan_in_timeout, Some(45 * 60));
        assert_eq!(c.text, "Keep the tests focused.");

        let squads = SquadStore::default();
        let text = "fix @w1:app effort=high Change src/parser.rs\nship after fix pr @w1:app";
        let applied = linked.apply(text, "", &[], &squads, None);
        let plan = Plan::parse(&applied.text).unwrap();
        assert_eq!(plan.steps[0].target, Target::Squad("any".into()));
        assert_eq!(plan.steps[0].checks, ["fmt", "clippy"]);
        assert_eq!(linked.forced(&plan.steps[0], &[], &squads), ["clippy"]);
        assert_eq!(plan.checks, Some(PlanChecks::Ci));
        assert_eq!(plan.waits, [Wait::Plan(7)]);
        assert_eq!(linked.pr_labels(&plan.steps[1], &[], &squads), ["windows"]);
        assert_eq!(applied.notes, [note]);
        assert_eq!(convention_warnings(&linked, &applied.text), applied.notes);
        assert!(convention_warnings(&linked, "a @w1:web Do it").is_empty());
    }

    #[test]
    fn an_unusable_convention_value_leaves_out_only_that_key_and_says_why_once() {
        for (field, reason) in [
            ("squad: a b", "squad: \"a b\" isn't a squad's name"),
            ("steps: 5-2", "steps: takes N or M-N"),
            ("flaky: agents::one, `all`", "isn't a test id"),
            ("models: docs high, tests low", "isn't a kind of work"),
            ("code_timeout: 0m", "takes a time of at most 7 days"),
            ("docs_timeout: 1h, 2h", "takes one value"),
            ("review_timeout: 8d", "takes a time of at most 7 days"),
            ("fan_in_timeout: 45", "takes a time of at most 7 days"),
            ("ship_timeout: soon", "takes a time of at most 7 days"),
        ] {
            let linked = app_with(&format!("---\nverify: fmt\n{field}\n---\nKeep this."));
            let mut c = linked.repos[0].conventions.clone();
            let key = field.split_once(':').unwrap().0;
            let note = c.skipped.remove(key).unwrap();
            assert!(note.contains(key) && note.contains(reason), "{note}");
            assert!(note.ends_with("it is left out"), "{note}");
            assert_eq!(
                c,
                Conventions::parse("---\nverify: fmt\n---\nKeep this.").unwrap()
            );
            let text = "a @w1:app verify=fmt Do it\nb after a @w1:app verify=fmt Review it";
            let applied = linked.apply(text, "", &[], &SquadStore::default(), None);
            assert_eq!(applied.notes, [note]);
            assert_eq!(convention_warnings(&linked, text), applied.notes);
        }
    }

    #[test]
    fn plans_using_two_repositories_report_each_distinct_skipped_note_once() {
        let mut linked = app_with("---\nfuture: on\nsteps: few\n---\n");
        linked.repos.push(RepoConventions {
            folder: "web".into(),
            repo: "acme/web".into(),
            host: "github.com".into(),
            conventions: Conventions::parse("---\nfuture: off\nsteps: many\n---\n").unwrap(),
            missing_docs: Vec::new(),
        });
        let text = "a @w1:app Do it\nb @w1:web Do it";
        let notes = linked
            .apply(text, "", &[], &SquadStore::default(), None)
            .notes;
        assert_eq!(notes.len(), 3, "{notes:?}");
        for part in ["`future:`", "\"few\"", "\"many\""] {
            assert_eq!(notes.iter().filter(|n| n.contains(part)).count(), 1);
        }
        assert_eq!(convention_warnings(&linked, text), notes);
    }

    #[test]
    fn two_folders_of_one_repository_report_each_distinct_skipped_note_once() {
        let mut linked = app_with("---\nfuture: on\nsteps: few\n---\n");
        linked.repos.push(RepoConventions {
            folder: "app-next".into(),
            conventions: Conventions::parse("---\nfuture: off\nsteps: many\n---\n").unwrap(),
            ..linked.repos[0].clone()
        });
        let text = "a @w1:app Do it\nb @w1:app-next Do it";
        let notes = linked
            .apply(text, "", &[], &SquadStore::default(), None)
            .notes;
        assert_eq!(notes.len(), 3, "{notes:?}");
        for part in ["`future:`", "\"few\"", "\"many\""] {
            assert_eq!(notes.iter().filter(|n| n.contains(part)).count(), 1);
        }
        assert_eq!(convention_warnings(&linked, text), notes);
    }

    #[test]
    fn invalid_checks_still_leave_out_the_whole_conventions_file_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".proofkin")).unwrap();
        std::fs::write(
            dir.path().join(FILE),
            "---\nsquad: devs\nchecks: sometimes\nverify: fmt\n---\nKeep the tests focused.",
        )
        .unwrap();
        let linked = Linked::load(&RepoStore {
            repos: vec![crate::github::Repo {
                name: "app".into(),
                slug: "acme/app".into(),
                host: "github.com".into(),
                path: dir.path().to_owned(),
                branch: "main".into(),
            }],
        });
        assert!(linked.repos.is_empty());
        assert_eq!(
            linked.left_out,
            [LeftOut {
                repo: Some(StepRepo {
                    host: Some("github.com".into()),
                    slug: "acme/app".into(),
                }),
                why: format!(
                    "app (acme/app): {FILE}: checks: takes local, ci or auto, got \"sometimes\""
                ),
            }]
        );
    }

    /// Issue #2269: `models:` gives kinds of work their own model, reasoning effort or both, in
    /// either order, on one line or as a list, a kind in any case and with a colon after it or
    /// not. It refuses a kind of work it doesn't know, a kind with neither or with two of
    /// either, a word that is neither a model's name nor an effort, and a kind given twice. A
    /// YAML map, whose values front matter leaves out, is refused with the form that works.
    #[test]
    fn models_give_kinds_of_work_their_own_model_and_effort_and_refuse_what_they_cant_use() {
        let read = |text: &str| Conventions::parse(&format!("---\n{text}\n---\n"));
        let models = |text: &str| read(text).unwrap().models;
        let given = |model: Option<&str>, effort: Option<&str>| WorkModel {
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
        };
        assert_eq!(
            models("models: docs claude-sonnet-5.5 high, Design: MAX, mechanical low o9"),
            BTreeMap::from([
                (Work::Mechanical, given(Some("o9"), Some("low"))),
                (Work::Docs, given(Some("claude-sonnet-5.5"), Some("high"))),
                (Work::Design, given(None, Some("max"))),
            ])
        );
        let list = models("models:\n  - code: claude-opus-5.5 xhigh\n  - docs high");
        assert_eq!(
            list,
            BTreeMap::from([
                (Work::Docs, given(None, Some("high"))),
                (Work::Code, given(Some("claude-opus-5.5"), Some("xhigh"))),
            ])
        );
        assert_eq!(
            list[&Work::Code].options(),
            "model=claude-opus-5.5 effort=xhigh"
        );
        let both = read("models: design max, docs claude-sonnet-5.5 high").unwrap();
        assert_eq!(
            both.models_line(),
            "docs claude-sonnet-5.5 high, design max"
        );
        assert_eq!(read("models:").unwrap().models, BTreeMap::new());
        let kinds = "mechanical, docs, code, design";
        for (text, said) in [
            (
                "models: tests o9",
                format!("models: \"tests\" isn't a kind of work ({kinds})"),
            ),
            (
                "models: docs",
                "models: docs needs a model, a reasoning effort or both after it".to_owned(),
            ),
            (
                "models:\n  docs: claude-sonnet-5.5 high",
                "e.g. `models: docs claude-sonnet-5.5 high`".to_owned(),
            ),
            (
                "models: docs high low",
                "models: docs takes one model and one reasoning effort".to_owned(),
            ),
            (
                "models: code o9 claude-opus-5.5",
                "models: code takes one model and one reasoning effort".to_owned(),
            ),
            (
                "models: docs `o9`",
                "models: \"`o9`\" isn't a model's name or a reasoning effort".to_owned(),
            ),
            (
                "models: docs high, docs: max",
                "models: docs is given twice".to_owned(),
            ),
        ] {
            let parsed = read(text).unwrap();
            assert!(parsed.models.is_empty());
            let error = &parsed.skipped["models"];
            assert!(error.contains(&said), "{text}: {error}");
        }
    }

    /// Issue #2269: where folder app's plan conventions give kinds of work their own model and
    /// effort (`models:`), a plan's `model:` or `effort:` and a step's own `model=` or
    /// `effort=` hold over them, so the plan check leaves those steps be, as it does a step
    /// whose agent sets a model (#2340): a fix would override the agent's model. A model step
    /// that names neither, in a plan that names neither, is warned that it doesn't take them,
    /// with a fix for each kind of work, whether it has an agent that sets no model or none;
    /// steps in another folder, and steps no model runs, aren't.
    #[test]
    fn a_plans_or_steps_own_model_or_effort_holds_over_models_and_one_naming_neither_is_warned() {
        let linked = linked_app(
            "---\nmodels: docs claude-sonnet-5.5 high, design max\n---\n",
            Vec::new(),
        );
        let squads = SquadStore::default();
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        skills
            .add_agent(
                "arch",
                "---\ndescription: Architect\nmodel: claude-opus-5.5\n---\nDesign it.",
            )
            .unwrap();
        skills
            .add_agent("scribe", "---\ndescription: Scribe\n---\nWrite it down.")
            .unwrap();
        let departures = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            linked.departures(&plan, &[], &squads, &skills, &|_| PlanChecks::Local)
        };
        let own = "a @w1:app model=gpt-5.5 Write the docs\n\
                   b @w1:app effort=low Fix the parser\n\
                   c @w1:web Fix the web app\n\
                   ok after a approve @me Check it\n\
                   ship after b pr @w1:app";
        assert_eq!(departures(own), Vec::new());
        for header in ["model: gpt-5.5", "effort: low"] {
            let text = format!("{header}\nd @w1:app Fix the parser");
            assert_eq!(departures(&text), Vec::new(), "{header}");
        }
        assert_eq!(departures("d @w1:app agent=arch Design it"), Vec::new());
        let warned = departures("d @w1:app Fix the parser");
        assert_eq!(warned.len(), 1, "{warned:#?}");
        assert_eq!(
            (warned[0].step.as_deref(), warned[0].error, warned[0].code),
            (Some("d"), false, Some(CODE))
        );
        assert_eq!(
            warned[0].message,
            "names no model= or effort=, nor does the plan (model:, effort:), but the plan \
             conventions of app (acme/app) give kinds of work their own (models: docs \
             claude-sonnet-5.5 high, design max)"
        );
        let add = |option: &str| Edit::Add {
            step: "d".into(),
            option: option.into(),
        };
        assert_eq!(
            warned[0].fixes,
            [
                Fix {
                    label: "Add model=claude-sonnet-5.5 effort=high (docs work)".into(),
                    edits: vec![add("model=claude-sonnet-5.5"), add("effort=high")],
                },
                Fix {
                    label: "Add effort=max (design work)".into(),
                    edits: vec![add("effort=max")],
                },
            ]
        );
        assert_eq!(departures("d @w1:app agent=scribe Fix the parser"), warned);
    }

    /// Issue #1646: folder app's repository, acme/app, gives its pull requests the label
    /// windows (`pr_labels:`). A pull request step in app adds it after its own labels, each
    /// once, case aside; one in another folder, and a step that opens no pull request, add
    /// only their own.
    #[test]
    fn a_repositorys_pr_labels_go_on_its_folders_pull_request_steps_after_their_own() {
        let linked = Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse("---\npr_labels: windows\n---\n").unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        };
        let plan = Plan::parse(
            "a @w1:app do\nship after a pr @w1:app\n\
             b after ship @w1:app do\nown after b pr @w1:app labels=ci,Windows\n\
             c @w1:web do\nweb after c pr @w1:web labels=ci",
        )
        .unwrap();
        let labels = |id: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            linked.pr_labels(step, &[], &SquadStore::default())
        };
        assert_eq!(labels("ship"), ["windows"]);
        assert_eq!(labels("own"), ["ci", "Windows"]);
        assert_eq!(labels("web"), ["ci"]);
        assert!(labels("a").is_empty());
    }

    /// Issue #4183: acme/web on github.com and on corp.ghe.com are two repositories, so a step in
    /// each follows its own plan conventions, and a plan in both uses both. A repository linked
    /// on neither host has none, and Azure Repos' several hosts are one.
    #[test]
    fn a_step_follows_the_conventions_of_its_repository_on_its_own_host() {
        let on = |host: &str, repo: &str, label: &str| RepoConventions {
            folder: label.into(),
            repo: repo.into(),
            host: host.into(),
            conventions: Conventions::parse(&format!("---\npr_labels: {label}\n---\n")).unwrap(),
            missing_docs: Vec::new(),
        };
        let linked = Linked {
            repos: vec![
                on("github.com", "acme/web", "public"),
                on("corp.ghe.com", "acme/web", "corp"),
                on("dev.azure.com", "acme/shop/api", "azure"),
            ],
            ..Linked::default()
        };
        let peers = [crate::project::tests::peer(
            "w1",
            &[
                ("web", "acme/web"),
                ("work", "Corp.ghe.com/acme/web"),
                ("other", "other.ghe.com/acme/web"),
                ("api", "acme.visualstudio.com/acme/shop/api"),
            ],
        )];
        let plan = Plan::parse(
            "a @w1:web do\nweb after a pr @w1:web\nb @w1:work do\nwork after b pr @w1:work\n\
             c @w1:other do\nother after c pr @w1:other\nd @w1:api do\napi after d pr @w1:api",
        )
        .unwrap();
        let squads = SquadStore::default();
        let labels = |id: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            linked.pr_labels(step, &peers, &squads)
        };
        assert_eq!(labels("web"), ["public"]);
        assert_eq!(labels("work"), ["corp"]);
        assert!(labels("other").is_empty());
        assert_eq!(labels("api"), ["azure"]);
        let used = linked.used(&plan, &peers, &squads);
        let used: Vec<&str> = used.iter().map(|r| r.folder.as_str()).collect();
        assert_eq!(used, ["public", "corp", "azure"]);
    }

    /// Issue #2884: acme/app's plan conventions force `clippy` (`force:`). A step in app that
    /// verifies it has it forced, after its own `force=`, each once; a check the step doesn't
    /// run isn't, nor is clippy in another folder. A forced check is one `verify:` adds to each
    /// model step too. A bad name is refused.
    #[test]
    fn a_repositorys_forced_checks_are_forced_on_its_folders_steps_that_run_them() {
        let linked = app_with("---\nverify: fmt, clippy\nforce: clippy, hooks\n---\n");
        let plan = Plan::parse(
            "a @w1:app verify=fmt,clippy do\nb @w1:app verify=fmt,clippy,test force=test,clippy do\n\
             c @w1:app verify=fmt do\nd @w1:web verify=clippy do",
        )
        .unwrap();
        let forced = |id: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            linked.forced(step, &[], &SquadStore::default())
        };
        assert_eq!(forced("a"), ["clippy"]);
        assert_eq!(forced("b"), ["test", "clippy"]);
        assert!(forced("c").is_empty());
        assert!(forced("d").is_empty());
        // A forced check is one each model step runs too, as verify: says, before or after it:
        // applying the conventions adds it to c, which then has it forced.
        assert_eq!(
            linked.repos[0].conventions.verify,
            ["fmt", "clippy", "hooks"]
        );
        let text = "c @w1:app verify=fmt do";
        let applied = linked
            .apply(text, "", &[], &SquadStore::default(), None)
            .text;
        let c = &Plan::parse(&applied).unwrap().steps[0];
        let mut checks = c.checks.clone();
        checks.sort();
        assert_eq!(checks, ["clippy", "fmt", "hooks"], "{applied}");
        assert_eq!(
            linked.forced(c, &[], &SquadStore::default()),
            ["clippy", "hooks"]
        );
        for text in [
            "---\nverify: fmt\nforce: clippy\n---\n",
            "---\nforce: clippy\nverify: fmt\n---\n",
        ] {
            let c = Conventions::parse(text).unwrap();
            assert_eq!(c.verify, ["fmt", "clippy"], "{text}");
            assert_eq!(c.force, ["clippy"], "{text}");
        }
        let error = format!(
            "{:#}",
            Conventions::parse("---\nforce: a=b\n---\n").unwrap_err()
        );
        assert!(
            error.contains("force: \"a=b\" isn't a check's name"),
            "{error}"
        );
    }

    /// Issue #4421: a plan's squad, forced checks, waits and pull request labels come from the
    /// plan conventions of its project's repositories only. acme/app's hold in shop and in no
    /// project, but not in site, whose only repository is acme/app on another host, nor in a
    /// project the profile doesn't have, though the plan's folder has acme/app's name.
    #[test]
    fn a_plan_in_a_project_takes_its_rules_from_that_projects_repositories_only() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let clone = dir.path().join("app");
        std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
        std::fs::write(
            clone.join(FILE),
            "---\nsquad: devs\nforce: fmt\nwait: overlapping\npr_labels: windows\n---\n",
        )
        .unwrap();
        let app = crate::github::Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone,
            branch: "main".into(),
        };
        RepoStore { repos: vec![app] }
            .save(&profile.repos_path())
            .unwrap();
        crate::project::ProjectStore::update(&profile.projects_path(), |store| {
            for (name, repo) in [("shop", "acme/app"), ("site", "corp.ghe.com/acme/app")] {
                store.set(Project::new(name, &[repo.to_owned()], &[], None)?);
            }
            Ok(())
        })
        .unwrap();
        let mut squads = SquadStore::default();
        squads.set("devs", vec!["w1".into()]).unwrap();
        for (project, held) in [
            ("", true),
            ("project: shop\n", true),
            ("project: site\n", false),
            ("project: gone\n", false),
        ] {
            let text = format!("{project}a @w1:app verify=fmt do\nship after a pr @w1:app");
            let plan = Plan::parse(&text).unwrap();
            let linked = Linked::of_plan(&profile, &plan);
            let rules = (
                linked.squad_of(&plan.steps[0], &[], &squads),
                linked.forced(&plan.steps[0], &[], &squads),
                linked.waits_on_overlap(&plan, &[], &squads),
                linked.pr_labels(&plan.steps[1], &[], &squads),
            );
            let expected = if held {
                (
                    Some("devs"),
                    vec!["fmt".into()],
                    true,
                    vec!["windows".into()],
                )
            } else {
                (None, Vec::new(), false, Vec::new())
            };
            assert_eq!(rules, expected, "{text}");
        }
    }

    /// This repository's own plan conventions (issue #1394): steps on #devboxes, checks in
    /// CI, `verify=fmt,clippy` on each step, waits on overlapping work, and only the tests an
    /// implementation step adds or changes.
    #[test]
    fn this_repositorys_plan_conventions_read_as_its_owner_plans() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = Conventions::read(root)
            .unwrap()
            .expect("the repository has them");
        assert_eq!(read.squad.as_deref(), Some("devboxes"));
        assert_eq!(read.checks, Some(PlanChecks::Ci));
        assert_eq!(read.verify, ["fmt", "clippy"]);
        assert!(read.wait_on_overlap);
        assert_eq!(read.fan_in_timeout, Some(45 * 60));
        assert!(
            read.text.contains(
                "Implementation steps run only the tests they add or change, by name, never the \
                 whole suite."
            ),
            "{}",
            read.text
        );
    }

    /// Folder app's repository, acme/app, with plan conventions `text`.
    fn app_with(text: &str) -> Linked {
        Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse(text).unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        }
    }

    /// Plan conventions that leave the whole suite to the pull request's CI, as this
    /// repository's do (#2835).
    const SUITE_IN_CI: &str = "---\nchecks: ci\nverify: fmt, clippy\n---\n\
        - Each step runs only the tests it adds or changes, by name, never the whole suite.\n";

    /// Issue #2835: where acme/app's plan conventions leave the whole suite to the pull
    /// request's CI, the plan check warns of the review step that runs it (`verify=…,test`),
    /// naming that step, with a fix that takes `test` out; with a `// decision:` line that says
    /// why, the warning names that reason. Conventions that run it on the worker
    /// (`verify: test`), or don't leave checks to CI, give the same step no warning.
    #[test]
    fn the_plan_check_warns_of_a_step_that_runs_the_whole_suite_its_conventions_leave_to_ci() {
        let text = "fix @w1:app verify=fmt,clippy,changed Change src/parser.rs\n\
                    review after fix @w1:app apply=fix verify=fmt,clippy,changed,test attempts=2 \
                    Review it\n\
                    ship after review pr @w1:app";
        let squads = SquadStore::default();
        let runs = |linked: &Linked, text: &str| {
            linked.suite_runs(&Plan::parse(text).unwrap(), text, &[], &squads)
        };

        let warned = runs(&app_with(SUITE_IN_CI), text);
        assert_eq!(warned.len(), 1, "{warned:#?}");
        assert_eq!(warned[0].step.as_deref(), Some("review"));
        assert_eq!((warned[0].error, warned[0].code), (false, Some(CODE)));
        assert_eq!(
            warned[0].message,
            "step review runs the whole test suite (verify=test), which the plan conventions of \
             app (acme/app) leave to the pull request's CI: run only their checks, and \
             `changed` for the tests the step adds or changes (checks: ci)"
        );
        assert_eq!(
            warned[0].fixes,
            [Fix {
                label: "Remove verify=test".into(),
                edits: vec![Edit::Remove {
                    step: "review".into(),
                    option: "verify=test".into(),
                }],
            }]
        );

        let why = "the review runs the whole suite on the worker: CI can't run the GPU tests";
        let decided = format!("// decision: {why}\n{text}");
        let warned = runs(&app_with(SUITE_IN_CI), &decided);
        assert_eq!(warned.len(), 1, "{warned:#?}");
        assert_eq!(warned[0].step.as_deref(), Some("review"));
        assert!(
            warned[0].message.ends_with(&format!(
                "CI, though the plan decides why: {why} (checks: ci)"
            )),
            "{}",
            warned[0].message
        );

        for allows in [
            "---\nchecks: ci\nverify: test, lint\n---\n",
            "---\nverify: fmt, clippy\n---\n",
            "---\nchecks: local\nverify: fmt, clippy\n---\n",
        ] {
            assert_eq!(runs(&app_with(allows), text), Vec::new(), "{allows}");
        }

        // A decision that leaves the suite to CI is no reason to run it on the worker.
        let to_ci = format!("// decision: the pull request's CI runs the whole suite\n{text}");
        let warned = runs(&app_with(SUITE_IN_CI), &to_ci);
        assert_eq!(warned.len(), 1, "{warned:#?}");
        assert!(
            !warned[0].message.contains("decides why") && warned[0].fixes.len() == 1,
            "{}",
            warned[0].message
        );
        let applied = app_with(SUITE_IN_CI)
            .apply(&to_ci, "", &[], &squads, None)
            .text;
        let plan = Plan::parse(&applied).unwrap();
        assert!(
            plan.steps
                .iter()
                .all(|s| !s.checks.contains(&"test".to_owned())),
            "{applied}"
        );
    }

    const ROLE_FLOORS: &str = "---\ncode_timeout: 90m\ndocs_timeout: 30m\nreview_timeout: 75m\n\
                               fan_in_timeout: 45m\nship_timeout: 3h\n---\n";

    #[test]
    fn each_role_gets_its_own_floor_without_run_history_and_keeps_longer_timeouts() {
        let linked = app_with(ROLE_FLOORS);
        let squads = SquadStore::default();
        let text = "patch @w1:app timeout=15m Fix timeout=10m in the example\n\
                    docs-api @w1:app Write the docs\n\
                    extra @w1:app timeout=2h Add tests\n\
                    other @w1:app timeout=90m Fix the parser\n\
                    combine after patch,docs-api,extra,other @w1:app apply=patch,docs-api,extra,other \
                    timeout=10m Review the combined work\n\
                    audit after combine @w1:app using claude timeout=30m apply=combine Review it\n\
                    publish after audit pr @w1:app timeout=2h Ship it\n\
                    docs-team team @w1:app timeout=5m Write more\n\
                    review-other @w1:web timeout=5m Check it";
        let applied = linked.apply(text, "", &[], &squads, None).text;
        let plan = Plan::parse(&applied).unwrap();
        let minutes: Vec<_> = (plan.steps.iter())
            .map(|s| s.timeout.map(|secs| secs / 60))
            .collect();
        // docs-api keeps its default hour, longer than its floor.
        let least = [90, 0, 120, 90, 50, 75, 180, 5, 5].map(|m| (m > 0).then_some(m));
        assert_eq!(minutes, least, "{applied}");
        assert_eq!(plan.steps[0].own_text(), "Fix timeout=10m in the example");
        assert_eq!(linked.apply(&applied, "", &[], &squads, None).text, applied);
        assert!(convention_warnings(&linked, &applied).is_empty());

        let only_code = app_with("---\ncode_timeout: 90m\n---\n");
        let applied = only_code.apply(text, "", &[], &squads, None).text;
        let plan = Plan::parse(&applied).unwrap();
        assert_eq!(plan.steps[1].timeout, None);
        assert_eq!(plan.steps[4].timeout, Some(10 * 60));
        assert_eq!(plan.steps[5].timeout, Some(30 * 60));
        assert_eq!(plan.steps[6].timeout, Some(2 * 3600));
    }

    /// Issue #4402: a step without `timeout=` that has no limit, or a default at least as long
    /// as its role's minimum, gets none from the conventions or the measured times: it would
    /// only shorten the step.
    #[test]
    fn a_minimum_adds_a_timeout_only_where_the_default_is_shorter() {
        use super::super::role_times::Times;
        let linked = app_with(ROLE_FLOORS);
        let squads = SquadStore::default();
        let text = "patch @w1:app using claude Change it\n\
                    tidy @w1:app using codex Tidy it\n\
                    docs @w1:app Document it\n\
                    slow @w1:app Rewrite it\n\
                    combine after patch,tidy,docs,slow @w1:app using claude \
                    apply=patch,tidy,docs,slow Combine it\n\
                    publish after combine pr @w1:app Ship it";
        let timeouts = |text: &str| -> Vec<_> {
            let plan = Plan::parse(text).unwrap();
            plan.steps.iter().map(|s| s.timeout).collect()
        };
        let only_slow = |minutes: u64| [None, None, None, Some(minutes * 60), None, None];
        let applied = linked.apply(text, "", &[], &squads, None).text;
        assert_eq!(timeouts(&applied), only_slow(90), "{applied}");
        assert!(convention_warnings(&linked, &applied).is_empty());

        let p90s = [
            (Role::Code, 100),
            (Role::Docs, 60),
            (Role::Join, 100),
            (Role::Ship, 240),
        ];
        let roles = p90s.map(|(role, minutes)| {
            let times = Times {
                median_ms: minutes * 30_000,
                p90_ms: minutes * 60_000,
                count: 10,
            };
            (role, times)
        });
        let history = History::from([("app".to_owned(), BTreeMap::from(roles))]);
        let measured = with_measured_timeouts(text.to_owned(), &history);
        assert_eq!(timeouts(&measured), only_slow(100), "{measured}");
    }

    #[test]
    fn the_drafter_and_plan_check_get_the_same_role_timeout_floors() {
        let linked = app_with(ROLE_FLOORS);
        let squads = SquadStore::default();
        let prompt = linked.prompt_text(&squads);
        let text = "patch @w1:app Change it\n\
                    docs-api after patch @w1:app apply=patch timeout=10m Document it\n\
                    join-api after patch,docs-api @w1:app apply=patch,docs-api timeout=15m Finish it\n\
                    review-api after join-api @w1:app apply=join-api timeout=45m Check it\n\
                    publish after review-api pr @w1:app timeout=1h";
        let plan = Plan::parse(text).unwrap();
        let warnings = linked.short_timeouts(plan.steps.iter(), &[], &squads);
        assert_eq!(linked.short_fan_ins(&plan, &[], &squads).len(), 1);
        let expected = [
            ("patch", "code_timeout", "90m"),
            ("docs-api", "docs_timeout", "30m"),
            ("join-api", "fan_in_timeout", "45m"),
            ("review-api", "review_timeout", "75m"),
            ("publish", "ship_timeout", "3h"),
        ];
        assert_eq!(warnings.len(), expected.len(), "{warnings:#?}");
        assert_eq!(convention_warnings(&linked, text).len(), expected.len());
        for (warning, (step, key, least)) in warnings.iter().zip(expected) {
            let setting = format!("{key}: {least}");
            assert!(
                prompt.lines().any(|line| {
                    line.contains(&setting) && line.contains(&format!("`timeout={least}`"))
                }),
                "{prompt}"
            );
            assert_eq!(warning.step.as_deref(), Some(step));
            assert!(warning.message.ends_with(&format!("({setting})")));
            assert_eq!(
                warning.fixes[0].edits,
                [Edit::Add {
                    step: step.into(),
                    option: format!("timeout={least}"),
                }]
            );
        }
        let unlimited = "patch @w1:app using claude Change it\npublish after patch pr @w1:app";
        assert!(convention_warnings(&linked, unlimited).is_empty());
    }

    /// Plan conventions that give fan-ins at least 45 minutes (#3827).
    const FAN_IN_45M: &str = "---\nfan_in_timeout: 45m\n---\n";

    /// What the plan check says of a plan in folder app, whose conventions are `text`, where
    /// step join applies the work of `branches` steps, with `options` on its line.
    fn join_warnings(text: &str, branches: usize, options: &str) -> Vec<Problem> {
        let ids: Vec<String> = (1..=branches).map(|n| format!("s{n}")).collect();
        let steps: String = ids
            .iter()
            .map(|id| format!("{id} @w1:app Change src/{id}.rs\n"))
            .collect();
        let ids = ids.join(",");
        let plan = format!("{steps}join after {ids} @w1:app {options} apply={ids} Join the work");
        Plan::parse(&plan).unwrap();
        let dir = tempfile::tempdir().unwrap();
        app_with(text).check(
            &plan,
            &[],
            &SquadStore::default(),
            &Skills::new(dir.path().join("skills")),
            &|_| PlanChecks::Local,
            None,
        )
    }

    /// Issue #3827: where a folder's conventions say `fan_in_timeout: 45m`, the plan check warns
    /// of a fan-in there with a shorter `timeout=`, naming its minimum, 5 minutes longer for
    /// each branch past three, with a fix that sets it. One that meets it isn't warned of, nor
    /// a step that applies one step's work, nor a fan-in where the conventions have no such line.
    #[test]
    fn the_plan_check_warns_of_a_fan_in_with_a_shorter_timeout_than_its_conventions_give_it() {
        let warned = join_warnings(FAN_IN_45M, 3, "timeout=15m");
        assert_eq!(
            warned,
            [Problem {
                step: Some("join".into()),
                claim: None,
                code: Some(CODE),
                error: false,
                info: false,
                details: Vec::new(),
                message: "step join's `timeout=15m` is shorter than the plan conventions' fan-in \
                          minimum of 45m for 3 branches (fan_in_timeout: 45m)"
                    .into(),
                fixes: vec![Fix {
                    label: "Set timeout=45m".into(),
                    edits: vec![Edit::Add {
                        step: "join".into(),
                        option: "timeout=45m".into(),
                    }],
                }],
            }]
        );
        let seven = join_warnings(FAN_IN_45M, 7, "timeout=60m");
        assert_eq!(seven.len(), 1, "{seven:#?}");
        assert!(
            seven[0].message.contains("fan-in minimum of 65m"),
            "{seven:#?}"
        );
        for (text, branches, options) in [
            (FAN_IN_45M, 3, "timeout=45m"),
            (FAN_IN_45M, 5, "timeout=55m"),
            (FAN_IN_45M, 1, "timeout=15m"),
            ("---\nsteps: 1-9\n---\n", 3, "timeout=15m"),
        ] {
            assert_eq!(
                join_warnings(text, branches, options),
                [],
                "{text} {branches} {options}"
            );
        }
    }

    /// Issue #3827: a fan-in without a `timeout=` has the runtime's default, the hour one
    /// Copilot run may take. The plan check warns of it, saying it is the default, only where
    /// its minimum is longer. Claude's runs have no such limit, so its fan-in isn't warned of.
    #[test]
    fn a_fan_in_without_a_timeout_is_warned_of_only_when_the_default_is_under_its_minimum() {
        let warned = join_warnings(FAN_IN_45M, 7, "");
        assert_eq!(warned.len(), 1, "{warned:#?}");
        assert_eq!(
            warned[0].message,
            "step join's default timeout of 1h (it sets no `timeout=`) is shorter than the plan \
             conventions' fan-in minimum of 65m for 7 branches, 45m plus 5m for each past three \
             (fan_in_timeout: 45m)"
        );
        assert_eq!(join_warnings(FAN_IN_45M, 3, ""), []);
        assert_eq!(join_warnings(FAN_IN_45M, 7, "using claude"), []);
    }

    /// Issue #3827: the fan-in that drafting and the plan check's fixes add, to ship work on
    /// separate branches in one pull request, gets the timeout its conventions give a fan-in of
    /// that many branches where its default hour is shorter, so the plan they make isn't warned
    /// of. Their pull request step has no limit, so it gets none (#4402).
    #[test]
    fn a_fan_in_the_conventions_add_gets_their_timeout() {
        let linked = app_with("---\nchecks: ci\nfan_in_timeout: 45m\nship_timeout: 3h\n---\n");
        let squads = SquadStore::default();
        let steps: String = (1..=7)
            .map(|n| format!("s{n} @w1:app Change src/s{n}.rs\n"))
            .collect();
        let text = format!("checks: ci\n{steps}");
        let applied = linked.apply_all(&text, "", &[], &squads, None).text;
        let plan = Plan::parse(&applied).unwrap();
        let join = plan.steps.iter().find(|s| joins(s)).unwrap();
        assert_eq!(
            (join.apply.len(), join.timeout),
            (7, Some(65 * 60)),
            "{applied}"
        );
        let ship = plan.steps.iter().find(|s| s.pr).unwrap();
        assert_eq!(ship.timeout, None, "{applied}");
        assert_eq!(linked.short_fan_ins(&plan, &[], &squads), [], "{applied}");

        let two = "checks: ci\na @w1:app Change a\nb @w1:app Change b";
        let applied = linked.apply_all(two, "", &[], &squads, None).text;
        let plan = Plan::parse(&applied).unwrap();
        let join = plan.steps.iter().find(|s| joins(s)).unwrap();
        assert_eq!((join.apply.len(), join.timeout), (2, None), "{applied}");
        assert_eq!(linked.short_fan_ins(&plan, &[], &squads), [], "{applied}");
    }

    /// Issue #3827: where the minimum for a fan-in's branches is longer than any `timeout=`, the
    /// plan check says so, with no fix, as none would parse. A fan-in the conventions add then
    /// gets the longest `timeout=`, and is warned of too.
    #[test]
    fn a_fan_in_minimum_longer_than_any_timeout_is_reported_without_a_fix() {
        let week = "---\nfan_in_timeout: 7d\n---\n";
        assert_eq!(join_warnings(week, 3, "timeout=7d"), []);
        let warned = join_warnings(week, 4, "timeout=7d");
        assert_eq!(warned.len(), 1, "{warned:#?}");
        assert_eq!(
            warned[0].message,
            "step join's `timeout=7d` is shorter than the plan conventions' fan-in minimum of \
             10085m for 4 branches, 7d plus 5m for each past three; `timeout=` takes at most 7d, \
             so join fewer branches or shorten the conventions' minimum (fan_in_timeout: 7d)"
        );
        assert_eq!(warned[0].fixes, []);

        let linked = app_with("---\nchecks: ci\nfan_in_timeout: 7d\n---\n");
        let squads = SquadStore::default();
        let steps: String = (1..=4)
            .map(|n| format!("s{n} @w1:app Change src/s{n}.rs\n"))
            .collect();
        let text = format!("checks: ci\n{steps}");
        let applied = linked.apply_all(&text, "", &[], &squads, None).text;
        let plan = Plan::parse(&applied).unwrap();
        let join = plan.steps.iter().find(|s| joins(s)).unwrap();
        assert_eq!(join.timeout, Some(MAX_TIMEOUT), "{applied}");
        assert_eq!(linked.short_fan_ins(&plan, &[], &squads), warned);

        let short = applied.replace("timeout=7d", "timeout=1h");
        let raised = linked.apply(&short, "", &[], &squads, None).text;
        let plan = Plan::parse(&raised).unwrap();
        assert_eq!(linked.short_fan_ins(&plan, &[], &squads), warned);
    }

    /// Issue #2835: a `// decision:` line that says not to run the whole suite, or leaves it to
    /// CI, is no reason to run it on the worker, whether it names a `verify=` or the suite; one
    /// that says why the worker runs it is, even when another clause of it says no.
    #[test]
    fn a_decision_against_running_the_whole_suite_is_no_reason_to_run_it() {
        let plan = |said: &str| format!("// decision: {said}\nfix @w1:app verify=test Do it");
        for against in [
            "Never use `verify=test`; CI runs the whole suite",
            "Never use `verify=test`",
            "Don’t add verify=fmt,claims to the review",
            "don't run the whole suite on the worker",
        ] {
            assert_eq!(suite_decision(&plan(against)), None, "{against}");
        }
        for why in [
            "the review keeps `verify=test`: CI can't run the GPU tests",
            "the review runs the whole suite on the worker: CI can't run the GPU tests",
        ] {
            assert_eq!(suite_decision(&plan(why)), Some(why));
        }
    }

    /// Issue #2835: drafting takes the checks that run the whole suite out of the model steps
    /// of a folder whose conventions leave it to CI, and only there, but keeps them where a
    /// `// decision:` line says why, and on a step they are the only checks of.
    #[test]
    fn drafts_take_the_whole_suite_out_of_steps_only_where_the_conventions_leave_it_to_ci() {
        let text = "fix @w1:app verify=fmt,changed,test Change src/parser.rs\n\
                    review after fix @w1:app apply=fix verify=test attempts=2 Review it\n\
                    alone @w1:app verify=test,claims attempts=2 Run it";
        let squads = SquadStore::default();
        let apply = |linked: &Linked, text: &str| linked.apply(text, "", &[], &squads, None).text;

        let applied = apply(&app_with("---\nchecks: ci\n---\n"), text);
        assert!(
            applied.ends_with(
                "\nchecks: ci\n\
                 fix @w1:app verify=fmt,changed Change src/parser.rs\n\
                 review after fix @w1:app apply=fix verify=test attempts=2 Review it\n\
                 alone @w1:app verify=test,claims attempts=2 Run it"
            ),
            "{applied}"
        );
        let applied = apply(&app_with(SUITE_IN_CI), text);
        assert!(
            applied.contains(
                "\nfix @w1:app verify=clippy verify=fmt,changed Change src/parser.rs\n\
                 review after fix @w1:app verify=fmt,clippy apply=fix attempts=2 Review it\n"
            ),
            "{applied}"
        );
        let plan = Plan::parse(&applied).unwrap();
        assert!(
            plan.steps
                .iter()
                .all(|s| !s.checks.iter().any(|c| c == "test" || c == "claims")),
            "{applied}"
        );

        let decided = format!("// decision: the review runs the whole suite on the worker\n{text}");
        let applied = apply(&app_with(SUITE_IN_CI), &decided);
        let plan = Plan::parse(&applied).unwrap();
        assert!(
            plan.steps[1].checks.contains(&"test".to_owned()),
            "{applied}"
        );

        let applied = apply(
            &app_with("---\nchecks: ci\nverify: test, lint\n---\n"),
            text,
        );
        assert!(
            Plan::parse(&applied).unwrap().steps[0]
                .checks
                .contains(&"test".to_owned()),
            "{applied}"
        );
    }

    /// Folder app's repository, acme/app, keeps plan conventions: its steps run on #devs with
    /// `verify=test,lint`, checks run in CI, plans wait for overlapping work and a change
    /// gets 3 to 4 steps. A plan written by hand that departs from them is warned of each
    /// departure, never refused, each warning ending with the convention it is about, with a
    /// fix where the plan check has one; an overlap it could wait for names `wait:`. A plan
    /// that follows them, or works in a folder without conventions, gets no such warning.
    #[test]
    fn the_plan_check_warns_where_a_hand_written_plan_departs_from_its_folders_conventions() {
        let linked = Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse(
                    "---\nsquad: devs\nchecks: ci\nverify: test, lint\nwait: overlapping\n\
                     steps: 3-4\n---\n",
                )
                .unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        };
        let squads = SquadStore {
            squads: vec![crate::plan::Squad {
                name: "devs".into(),
                members: vec!["w1".into()],
            }],
        };
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let departures = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            linked.departures(&plan, &[], &squads, &skills, &|_| PlanChecks::Local)
        };

        let followed = "checks: ci\n\
                        fix #devs:app verify=test,lint Change src/parser.rs\n\
                        review after fix approve @me Check the fix\n\
                        ship after review pr #devs:app";
        assert_eq!(departures(followed), Vec::new());
        assert_eq!(departures("a @w1:web do it"), Vec::new());

        let departed =
            departures("fix @w1:app verify=test Change src/parser.rs\nship after fix pr @w1:app");
        let said: Vec<(Option<&str>, &str)> = departed
            .iter()
            .map(|p| (p.step.as_deref(), p.message.rsplit_once(" (").unwrap().1))
            .collect();
        assert_eq!(
            said,
            [
                (Some("fix"), "squad: devs)"),
                (Some("fix"), "verify: test, lint)"),
                (Some("ship"), "squad: devs)"),
                (None, "checks: ci)"),
                (Some("ship"), "steps: 3-4)"),
            ],
            "{departed:#?}"
        );
        assert!(
            departed
                .iter()
                .all(|p| !p.error && p.code == Some("plan_conventions")),
            "{departed:#?}"
        );
        assert_eq!(
            departed[0].message,
            "runs on @w1:app, but the plan conventions of app (acme/app) run the folder's steps \
             on #devs:app (squad: devs)"
        );
        assert_eq!(
            departed[1].fixes,
            [Fix {
                label: "Add verify=lint".into(),
                edits: vec![Edit::Add {
                    step: "fix".into(),
                    option: "verify=lint".into(),
                }],
            }]
        );
        assert_eq!(
            departed[3].message,
            "the plan has no checks: line, so checks run as the profile says, on the worker, but \
             the plan conventions of app (acme/app) run them in the pull request's CI \
             (checks: ci)"
        );
        assert_eq!(
            departed[3].fixes,
            [Fix {
                label: "Set checks: ci".into(),
                edits: vec![Edit::SetHeader {
                    header: "checks",
                    value: Some("ci".into()),
                }],
            }]
        );
        assert_eq!(
            departed[4].message,
            "its change has 2 steps (fix, ship), but the plan conventions of app (acme/app) give \
             a change 3 to 4 steps (steps: 3-4)"
        );
        // Where the profile runs the checks of folder app in CI, as the conventions say, though
        // its other folders' on the worker, a plan without a checks: line follows them.
        let plan =
            Plan::parse("fix @w1:app verify=test Change src/parser.rs\nship after fix pr @w1:app")
                .unwrap();
        let in_folder = |folder: Option<&str>| match folder {
            Some("app") => PlanChecks::Ci,
            _ => PlanChecks::Local,
        };
        let departed = linked.departures(&plan, &[], &squads, &skills, &in_folder);
        assert!(
            departed
                .iter()
                .all(|p| !p.message.ends_with("(checks: ci)")),
            "{departed:#?}"
        );

        let overlap = Overlap {
            files: vec!["src/parser.rs".into()],
            sure: Default::default(),
            plan: Some(7),
            pull: None,
            pulls: Vec::new(),
            repo: None,
            diffs: Vec::new(),
            opened: Vec::new(),
            over: Vec::new(),
            waitable: false,
            message: "Shares 1 file with plan 7 (Speed up the parser)".into(),
            guesses: Vec::new(),
            wait: Some(Wait::Plan(7)),
        };
        let overlaps = std::slice::from_ref(&overlap);
        let plan = Plan::parse(followed).unwrap();
        let problems = linked.overlap_problems(&plan, &[], &squads, overlaps);
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert_eq!(
            problems[0].message,
            format!("Shares 1 file with plan 7 (Speed up the parser): {WAITS_AT_START}")
        );
        assert_eq!(problems[0].details, ["src/parser.rs"]);
        let mut fixes = overlap.problem().fixes;
        fixes.push(run_without_waiting(&plan));
        assert_eq!(problems[0].fixes, fixes);
        let elsewhere = Plan::parse("a @w1:web do it").unwrap();
        assert_eq!(
            linked.overlap_problems(&elsewhere, &[], &squads, overlaps),
            [overlap.problem()]
        );
    }

    /// The plan conventions of folder proofkin (mcbelton/proofkin) as this repository's say:
    /// squad devboxes, CI checks, `verify:` and a pull request label (#2890).
    fn proofkin_conventions() -> (Linked, SquadStore) {
        let linked = Linked {
            repos: vec![RepoConventions {
                folder: "proofkin".into(),
                repo: "mcbelton/proofkin".into(),
                host: "github.com".into(),
                conventions: Conventions::parse(
                    "---\nsquad: devboxes\nchecks: ci\nverify: fmt, clippy\npr_labels: windows\n\
                     ---\n",
                )
                .unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        };
        let squads = SquadStore {
            squads: vec![crate::plan::Squad {
                name: "devboxes".into(),
                members: vec!["w1".into()],
            }],
        };
        (linked, squads)
    }

    /// Issue #2890: the plan Board items' Plan it wrote for #2805 runs on `#any` and opens no
    /// pull request. The plan check offers to move its step to the conventions' squad
    /// (**Run on #devboxes:proofkin**) and **Apply the conventions**, which gives a plan that
    /// departs from nothing: on the squad, with `verify=`, `checks: ci`, and one pull request
    /// step after the work, with the conventions' label.
    #[test]
    fn apply_the_conventions_fixes_a_plan_it_plan_that_runs_on_any_and_opens_no_pull_request() {
        let (linked, squads) = proofkin_conventions();
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let check =
            |text: &str| linked.check(text, &[], &squads, &skills, &|_| PlanChecks::Local, None);
        let text = "// 1 wave: #2805\nkind: bug\n\
                    do #any:proofkin issue=#2805 Boss calls update-branch on a pull request the \
                    owner already merged. It should stop.";
        let warned = check(text);
        let squad = warned
            .iter()
            .find(|p| p.message.ends_with("(squad: devboxes)"))
            .expect("a squad warning");
        assert_eq!(
            squad.fixes[0],
            Fix {
                label: "Run on #devboxes:proofkin".into(),
                edits: vec![Edit::SetTarget {
                    step: "do".into(),
                    target: "#devboxes:proofkin".into(),
                }],
            }
        );
        assert!(
            warned.iter().any(|p| p
                .message
                .contains("the work stays on the workers' branches")),
            "{warned:#?}"
        );
        let all = &squad.fixes[1];
        assert_eq!(all.label, APPLY_ALL);
        assert!(
            warned.iter().all(|p| p.fixes.last() == Some(all)),
            "{warned:#?}"
        );
        let [
            Edit::SetText {
                from,
                text: applied,
            },
        ] = all.edits.as_slice()
        else {
            panic!("{all:#?}");
        };
        assert_eq!(from, text);
        assert_eq!(check(applied), Vec::new(), "{applied}");
        let plan = Plan::parse(applied).unwrap();
        assert_eq!(plan.checks, Some(PlanChecks::Ci), "{applied}");
        let pulls: Vec<&Step> = plan.steps.iter().filter(|s| s.pr).collect();
        assert_eq!(pulls.len(), 1, "{applied}");
        assert_eq!(
            pulls[0].target,
            Target::Squad("devboxes".into()),
            "{applied}"
        );
        assert_eq!(pulls[0].after, ["do"], "{applied}");
        assert_eq!(pulls[0].labels, ["windows"], "{applied}");
        assert!(
            applied.ends_with(
                "ship after do pr #devboxes:proofkin labels=windows Boss calls update-branch on \
                 a pull request the owner already merged"
            ),
            "{applied}"
        );
        let work = plan.steps.iter().find(|s| s.id == "do").unwrap();
        assert_eq!(work.target, Target::Squad("devboxes".into()), "{applied}");
        assert_eq!(work.checks, ["fmt", "clippy"], "{applied}");
    }

    /// Issue #2890: a plan whose work ships through pull requests by its folder's conventions
    /// but opens none is warned that its work stays on the workers' branches, with a fix that
    /// adds one pull request step after its last steps, which clears the warning. A plan that
    /// opens one, or works in a folder without conventions, gets no such warning.
    #[test]
    fn a_plan_that_opens_no_pull_request_where_its_conventions_ship_through_them_is_warned() {
        let (linked, squads) = proofkin_conventions();
        let missing = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            linked.missing_pull_problems(&plan, text, &[], &squads)
        };
        let text = "checks: ci\n\
                    fix #devboxes:proofkin verify=fmt,clippy Change src/parser.rs\n\
                    docs after fix #devboxes:proofkin apply=fix verify=fmt,clippy Document it\n\
                    review after fix,docs approve @me Check it";
        let warned = missing(text);
        assert_eq!(warned.len(), 1, "{warned:#?}");
        assert_eq!(
            warned[0].message,
            "no step opens a pull request in proofkin, so the work stays on the workers' \
             branches, but the plan conventions of proofkin (mcbelton/proofkin) ship it through \
             pull requests (checks: ci)"
        );
        let [Edit::AddLine { after, line }] = warned[0].fixes[0].edits.as_slice() else {
            panic!("{warned:#?}");
        };
        assert_eq!(
            warned[0].fixes[0].label,
            "Open a pull request on #devboxes:proofkin"
        );
        assert_eq!(after, "review");
        assert_eq!(
            line,
            "ship after review pr #devboxes:proofkin labels=windows Change src/parser.rs"
        );
        let fixed = format!("{text}\n{line}");
        assert_eq!(missing(&fixed), Vec::new(), "{fixed}");

        assert_eq!(missing("a @w1:web do it"), Vec::new());
        let no_labels = app_with("---\nverify: fmt\n---\n");
        let plan = Plan::parse("a @w1:app do it").unwrap();
        assert_eq!(
            no_labels.missing_pull_problems(&plan, "a @w1:app do it", &[], &squads),
            Vec::new()
        );
    }

    /// Issue #2890: where a folder's work is on separate branches (no `apply=` joins it), the
    /// pull request its conventions ask for comes after a step that joins that work, and
    /// after the plan's last steps, so it still waits for their sign-off and ships all of the
    /// work; the plan it gives departs from nothing.
    #[test]
    fn a_missing_pull_request_joins_work_on_separate_branches_after_the_sign_off() {
        let (linked, squads) = proofkin_conventions();
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let check =
            |text: &str| linked.check(text, &[], &squads, &skills, &|_| PlanChecks::Ci, None);
        let apart = "checks: ci\n\
                     a #devboxes:proofkin verify=fmt,clippy Change src/a.rs\n\
                     b #devboxes:proofkin verify=fmt,clippy Change src/b.rs\n\
                     review after a,b approve @me Check it";
        let applied = linked.apply_all(apart, "", &[], &squads, None).text;
        assert_eq!(
            applied,
            format!(
                "{apart}\n\
                 join after a,b #devboxes:proofkin apply=a,b verify=fmt,clippy Join the work of \
                 a and b\n\
                 ship after review,join pr #devboxes:proofkin labels=windows Change src/a.rs"
            )
        );
        assert_eq!(check(&applied), Vec::new(), "{applied}");

        let chained = "checks: ci\n\
                       a #devboxes:proofkin verify=fmt,clippy Change src/a.rs\n\
                       b after a #devboxes:proofkin verify=fmt,clippy Change src/b.rs";
        let plan = Plan::parse(chained).unwrap();
        let warned = linked.missing_pull_problems(&plan, chained, &[], &squads);
        let lines: Vec<(&str, &str)> = warned[0].fixes[0]
            .edits
            .iter()
            .map(|edit| match edit {
                Edit::AddLine { after, line } => (after.as_str(), line.as_str()),
                _ => panic!("{warned:#?}"),
            })
            .collect();
        assert_eq!(
            lines,
            [
                (
                    "b",
                    "join after a,b #devboxes:proofkin apply=a,b verify=fmt,clippy Join the work \
                     of a and b"
                ),
                (
                    "join",
                    "ship after join pr #devboxes:proofkin labels=windows Change src/a.rs"
                ),
            ]
        );
        let fixed = format!("{chained}\n{}\n{}", lines[0].1, lines[1].1);
        assert_eq!(check(&fixed), Vec::new(), "{fixed}");
    }

    /// Issue #2890: **Run on #squad:folder** isn't offered where moving the folder's steps
    /// to the squad would give a plan that doesn't parse: here the pull request step's peer
    /// kept the other peer's work off its branch, and on the squad both would be its sources
    /// on separate branches. Where the plan parses with them there, it is offered.
    #[test]
    fn run_on_the_squad_is_offered_only_where_the_plan_parses_with_its_steps_there() {
        let linked = app_with("---\nsquad: devs\n---\n");
        let mut squads = SquadStore::default();
        squads
            .set("devs", vec!["alice".into(), "bob".into()])
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let squad_fixes = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            linked
                .departures(&plan, &[], &squads, &skills, &|_| PlanChecks::Local)
                .into_iter()
                .filter(|p| p.message.ends_with("(squad: devs)"))
                .map(|p| p.fixes.len())
                .collect::<Vec<_>>()
        };
        let apart = "a @alice:app Do A\nb after a @bob:app Do B\nship after b pr @bob:app Ship";
        assert_eq!(squad_fixes(apart), [0, 0, 0]);
        let joined =
            "a @alice:app Do A\nb after a @bob:app apply=a Do B\nship after b pr @bob:app Ship";
        assert_eq!(squad_fixes(joined), [1, 1, 1]);
    }

    /// Issue #2523: plan conventions whose `verify:` names the built-in `hooks` give it to each
    /// model step in the folder, with the step's own checks, and not to its sign-offs, its
    /// pull request steps or steps in other folders; the plan they give departs from nothing.
    #[test]
    fn plan_conventions_with_verify_hooks_give_it_to_the_folders_model_steps() {
        let linked = Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse("---\nverify: fmt, hooks\n---\n").unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        };
        assert_eq!(linked.repos[0].conventions.verify, ["fmt", "hooks"]);
        let squads = SquadStore::default();
        let text = "fix @w1:app verify=fmt Fix it\n\
                    review after fix @w1:app apply=fix Review it\n\
                    ok after review approve @me Approve it\n\
                    ship after ok pr @w1:app\n\
                    web @w1:web Change the site";
        let applied = linked.apply(text, "", &[], &squads, None).text;
        let plan = Plan::parse(&applied).unwrap();
        let checks = |id: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            let mut checks = step.checks.clone();
            checks.sort();
            checks
        };
        assert_eq!(checks("fix"), ["fmt", "hooks"], "{applied}");
        assert_eq!(checks("review"), ["fmt", "hooks"], "{applied}");
        for id in ["ok", "ship", "web"] {
            assert!(checks(id).is_empty(), "{id}: {applied}");
        }
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let departures = linked.departures(&plan, &[], &squads, &skills, &|_| PlanChecks::Local);
        assert_eq!(departures, Vec::new());
        let unapplied = Plan::parse(text).unwrap();
        let departed = linked.departures(&unapplied, &[], &squads, &skills, &|_| PlanChecks::Local);
        assert_eq!(
            departed[0].fixes,
            [Fix {
                label: "Add verify=hooks".into(),
                edits: vec![Edit::Add {
                    step: "fix".into(),
                    option: "verify=hooks".into(),
                }],
            }],
            "{departed:#?}"
        );
    }

    /// Issue #1943: a step that says `pin=strict` truly needs its machine. Applying its folder's
    /// plan conventions (as drafting does) leaves it on its peer, where a step without it goes
    /// to the conventions' squad, and the plan check doesn't warn that it departs from them,
    /// so the drafted plan passes the check, which refuses `pin=strict` on a squad step.
    #[test]
    fn plan_conventions_leave_a_pin_strict_step_on_its_peer() {
        let linked = Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse("---\nsquad: devs\nverify: test\n---\n").unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        };
        let mut squads = SquadStore::default();
        squads.set("devs", vec!["w1".into()]).unwrap();
        let text = "gpu @w1:app pin=strict Run the benchmarks\nfix @w1:app Fix it";
        let applied = linked.apply(text, "", &[], &squads, None).text;
        let plan = Plan::parse(&applied).unwrap();
        assert_eq!(plan.steps[0].target, Target::Peer("w1".into()), "{applied}");
        assert!(plan.steps[0].pin.strict, "{applied}");
        assert_eq!(plan.steps[0].checks, ["test"], "it still gets verify=");
        assert_eq!(plan.steps[1].target, Target::Squad("devs".into()));
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let departures = linked.departures(&plan, &[], &squads, &skills, &|_| PlanChecks::Local);
        assert!(
            departures
                .iter()
                .all(|p| p.step.as_deref() != Some("gpu") || !p.message.contains("squad: devs")),
            "{departures:#?}"
        );
    }

    /// Plan 698 runs here with open pull request #7, which changes src/x.rs: a step of it
    /// committed the file, and no step's text names it (#1582). With `wait: overlapping`, a
    /// plan of folder app that changes src/x.rs and waits for #7 doesn't overlap with plan
    /// 698, and gets no `wait: plan 698`; one that doesn't wait gets `wait: #7`, not the plan.
    /// Once a later step of plan 698 names src/x.rs, the plan waits for plan 698 as well.
    #[test]
    fn a_plan_sharing_only_a_running_plans_pull_request_waits_for_it_not_the_plan() {
        let running = |named: &[&str]| {
            let mut files = waits::PlanFiles::guessed(named.iter().copied());
            files.add_sure(&BTreeSet::from(["src/x.rs".to_owned()]));
            Running {
                plan: 698,
                title: "Repository links".into(),
                repo: Some("acme/app".into()),
                files,
                pulls: vec![7],
                ..Running::default()
            }
        };
        let pull = OpenPull {
            number: 7,
            title: "Open repository links in a new tab".into(),
            files: BTreeSet::from(["src/x.rs".to_owned()]),
        };
        let mut linked = Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse("---\nwait: overlapping\n---\n").unwrap(),
                missing_docs: Vec::new(),
            }],
            running: vec![running(&["docs/links.md"])],
            pulls: BTreeMap::from([("acme/app".to_owned(), vec![pull])]),
            ..Linked::default()
        };
        let apply = |linked: &Linked, text: &str| {
            let squads = SquadStore::default();
            linked.apply(text, "", &[], &squads, Some("acme/app")).text
        };
        let applied =
            "// Plan conventions of app (acme/app, .proofkin/plan-conventions.md) applied";

        let waiting = "wait: #7\nfix @w1:app Change src/x.rs";
        let plan = Plan::parse(waiting).unwrap();
        let files = waits::plan_files(&plan, &Default::default());
        let pulls = &linked.pulls["acme/app"];
        let found = waits::overlaps(&files, &plan.waits, &linked.running, pulls, true);
        assert!(found.is_empty(), "{found:#?}");
        assert_eq!(apply(&linked, waiting), waiting);

        assert_eq!(
            apply(&linked, "fix @w1:app Change src/x.rs"),
            format!("{applied}\nwait: #7\nfix @w1:app Change src/x.rs")
        );

        linked.running = vec![running(&["docs/links.md", "src/x.rs"])];
        assert_eq!(
            apply(&linked, waiting),
            format!("wait: #7\n{applied}\nwait: plan 698\nfix @w1:app Change src/x.rs")
        );
    }

    /// The comment a plan gets when the conventions of folder app (acme/app) change it.
    const APPLIED: &str =
        "// Plan conventions of app (acme/app, .proofkin/plan-conventions.md) applied";

    /// Issue #2529: Dependabot's open pull requests #2502 and #2506 change Cargo.toml, as
    /// does a plan of folder app, whose conventions say `wait: overlapping`, and so does #7.
    /// Without a `supersedes:` line the plan waits for all three, at drafting and at its start.
    /// With `supersedes: #2502, acme/app#2506` it waits for neither of them, only for #7, which
    /// it doesn't take over; a pull request of another repository with #2506's number doesn't
    /// take #2506 out.
    #[test]
    fn a_plan_makes_no_overlap_wait_for_the_pull_requests_it_supersedes() {
        let mut linked = linked_app("---\nwait: overlapping\n---\n", Vec::new());
        let pull = |number: u64, title: &str| OpenPull {
            number,
            title: title.into(),
            files: BTreeSet::from(["Cargo.toml".to_owned()]),
        };
        linked.pulls.insert(
            "acme/app".into(),
            vec![
                pull(2502, "Bump lopdf from 0.38 to 0.42"),
                pull(2506, "Bump cross-spawn from 7.0.6 to 7.1.2"),
                pull(7, "Pin the toolchain"),
            ],
        );
        let squads = SquadStore::default();
        let waits_of = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            let mut waits: Vec<String> = linked
                .overlap_waits(&plan, None, &[], &squads, Some("acme/app"))
                .iter()
                .map(ToString::to_string)
                .collect();
            waits.sort();
            waits
        };
        let deps = "deps @w1:app Change Cargo.toml to update lopdf and cross-spawn";

        assert_eq!(waits_of(deps), ["#2502", "#2506", "#7"]);

        let taking_over = format!("supersedes: #2502, acme/app#2506\n{deps}");
        assert_eq!(waits_of(&taking_over), ["#7"]);
        assert_eq!(
            drafted(&linked, &taking_over),
            format!("supersedes: #2502, acme/app#2506\n{APPLIED}\nwait: #7\n{deps}")
        );

        let elsewhere = format!("supersedes: #2502, acme/lib#2506\n{deps}");
        assert_eq!(waits_of(&elsewhere), ["#2506", "#7"]);
    }

    /// What the plan check says of an overlap that the `wait: overlapping` of folder app's
    /// conventions makes a plan wait for (#2577).
    const WAITS_AT_START: &str = "the plan conventions of app (acme/app) make a plan wait for \
        the running plans and open pull requests that change the same files (wait: \
        overlapping): they add this wait when the plan starts, even without a wait: line, so \
        deleting its wait: lines doesn't stop it. Run without waiting (wait: off) starts it at \
        once, and their pull requests may conflict";

    /// Issue #2577: plan 1879 has started and changes src/x.rs, as this plan of folder app,
    /// whose conventions say `wait: overlapping`, does. The plan check's warning says the
    /// conventions add the wait when the plan starts, without a `wait:` line, and offers Run
    /// without waiting beside Run after it: it replaces the plan's `wait:` lines with `wait:
    /// off`. With `wait: off`, drafting adds no wait, the check at its start finds none (it
    /// isn't even run), and the warning says the plan waits for nothing; its Run after it
    /// removes `wait: off` first. `wait: off` is refused beside another `wait:` line.
    #[test]
    fn run_without_waiting_sets_wait_off_and_the_conventions_add_no_wait_at_the_start() {
        let linked = linked_app(
            "---\nwait: overlapping\n---\n",
            vec![running_in_app(
                1879,
                "Inbox",
                "inbox @w1:app Change src/x.rs",
            )],
        );
        let squads = SquadStore::default();
        let overlap = overlap_with(1879, "Inbox", &["src/x.rs"]);
        let overlaps = std::slice::from_ref(&overlap);
        let fix = "fix @w1:app Change src/x.rs";

        let plan = Plan::parse(&format!("priority: urgent\nwait: #12\n{fix}")).unwrap();
        let problems = linked.overlap_problems(&plan, &[], &squads, overlaps);
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert_eq!(
            problems[0].message,
            format!("Shares 1 file with plan 1879 (Inbox): {WAITS_AT_START}")
        );
        let labels: Vec<&str> = problems[0].fixes.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["Run after it", "Run without waiting"]);
        assert_eq!(
            problems[0].fixes[1].edits,
            [
                Edit::SetHeader {
                    header: "wait",
                    value: None,
                },
                Edit::AddHeader {
                    header: "wait",
                    value: "off".into(),
                },
            ]
        );

        let off = Plan::parse(&format!("priority: urgent\nwait: off\n{fix}")).unwrap();
        assert!(off.wait_off && off.waits.is_empty());
        assert!(!linked.waits_on_overlap(&off, &[], &squads));
        assert!(
            linked
                .overlap_waits(&off, Some(2123), &[], &squads, Some("acme/app"))
                .is_empty()
        );
        let text = format!("wait: off\n{fix}");
        assert_eq!(drafted(&linked, &text), text);
        let problems = linked.overlap_problems(&off, &[], &squads, overlaps);
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert!(
            problems[0].message.ends_with(
                "(wait: overlapping), but this plan waits for nothing (wait: off): both run, and \
                 their pull requests may conflict"
            ),
            "{problems:#?}"
        );
        assert_eq!(
            problems[0].fixes,
            [Fix {
                label: "Run after it".into(),
                edits: vec![
                    Edit::SetHeader {
                        header: "wait",
                        value: None,
                    },
                    Edit::AddHeader {
                        header: "wait",
                        value: "plan 1879".into(),
                    },
                ],
            }]
        );

        for text in [
            "wait: off\nwait: plan 1879\na @w1:app x",
            "wait: #3\nwait: off\na @w1:app x",
        ] {
            let error = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(
                error.contains("line 2: wait: off has the plan wait for nothing"),
                "{error}"
            );
        }
        let twice = format!(
            "{:#}",
            Plan::parse("wait: off\nwait: OFF\na @w1:app x").unwrap_err()
        );
        assert!(twice.contains("wait: off is given twice"), "{twice}");
    }

    /// Makes `folder` a repository whose main has a commit of its files.
    async fn commit_on_main(folder: &Path) {
        let config = [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
        ];
        for args in [
            &["init", "-q"][..],
            &["symbolic-ref", "HEAD", "refs/heads/main"],
            &["add", "-A"],
            &["commit", "-q", "-m", "App"],
        ] {
            git(folder, &[&config[..], args].concat()).await.unwrap();
        }
    }

    /// Issue #4421: a project can have acme/app on two hosts, one linked and one read from
    /// Connect's copy, both as folder app. The shared docs each doesn't have are read from its
    /// own branch: only corp.ghe.com's has no CHANGELOG.md.
    #[tokio::test]
    async fn the_missing_shared_docs_of_a_repository_are_read_on_its_own_host() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = RepoStore::default();
        for (host, docs) in [
            ("github.com", &["README.md", "CHANGELOG.md"][..]),
            ("corp.ghe.com", &["README.md"]),
        ] {
            let clone = dir.path().join(host);
            std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
            std::fs::write(clone.join(FILE), "Each step changes one area.\n").unwrap();
            for doc in docs {
                std::fs::write(clone.join(doc), "# App\n").unwrap();
            }
            commit_on_main(&clone).await;
            store.repos.push(crate::github::Repo {
                name: "app".into(),
                slug: "acme/app".into(),
                host: host.into(),
                path: clone,
                branch: "main".into(),
            });
        }
        let mut linked = Linked::load(&store);
        linked.read_missing_docs(&store).await;
        let missing: Vec<_> = (linked.repos.iter())
            .map(|r| (r.host.as_str(), r.missing_docs.join(",")))
            .collect();
        assert_eq!(
            missing,
            [
                ("github.com", String::new()),
                ("corp.ghe.com", "CHANGELOG.md".to_owned())
            ]
        );
    }

    /// Issue #2487: acme/app's plan conventions have no `shared:` line, so its shared docs are
    /// README.md and CHANGELOG.md, but its branch has no CHANGELOG.md. The plan check reads
    /// that from the branch and warns, without refusing the plan, of a step that adds an entry
    /// to CHANGELOG.md there. A step told to create it, or to add it, and one that runs after
    /// such a step, aren't warned; nor is a step in a folder without conventions, nor one that
    /// changes README.md.
    #[tokio::test]
    async fn the_plan_check_warns_of_a_step_changing_a_shared_doc_its_branch_doesnt_have() {
        let dir = tempfile::tempdir().unwrap();
        let clone = dir.path().join("app");
        std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
        std::fs::write(clone.join(FILE), "Each step changes one area.\n").unwrap();
        std::fs::write(clone.join("README.md"), "# App\n").unwrap();
        commit_on_main(&clone).await;
        let store = RepoStore {
            repos: vec![crate::github::Repo {
                name: "app".into(),
                slug: "acme/app".into(),
                host: "github.com".into(),
                path: clone,
                branch: "main".into(),
            }],
        };
        let plan = Plan::parse(
            "docs @w1:app Change README.md: describe the export. Add an entry for it to \
             CHANGELOG.md.\n\
             start @w1:app Create CHANGELOG.md with a first entry.\n\
             later after start @w1:app Add an entry for the export to CHANGELOG.md.\n\
             init @w1:app Add a new CHANGELOG.md.\n\
             web @w1:web Add an entry to CHANGELOG.md.",
        )
        .unwrap();
        let squads = SquadStore::default();
        let mut linked = Linked::load(&store);
        assert_eq!(linked.missing_doc_notes(&plan, &[], &squads), Vec::new());
        linked.read_missing_docs(&store).await;
        assert_eq!(linked.repos[0].missing_docs, ["CHANGELOG.md"]);
        let notes = linked.missing_doc_notes(&plan, &[], &squads);
        assert_eq!(notes.len(), 1, "{notes:#?}");
        assert_eq!(
            (notes[0].step.as_deref(), notes[0].error, notes[0].code),
            (Some("docs"), false, Some(CODE))
        );
        assert_eq!(
            notes[0].message,
            "changes CHANGELOG.md, which acme/app's branch doesn't have: this step would create \
             it. The plan conventions of app name CHANGELOG.md as shared docs; tell the step to \
             create it if the change needs it, else leave it out"
        );
    }

    /// Folder app's repository, acme/app, with plan conventions `text`, and the plans
    /// `running` here, all started.
    fn linked_app(text: &str, running: Vec<Running>) -> Linked {
        Linked {
            repos: vec![RepoConventions {
                folder: "app".into(),
                repo: "acme/app".into(),
                host: "github.com".into(),
                conventions: Conventions::parse(text).unwrap(),
                missing_docs: Vec::new(),
            }],
            running,
            ..Linked::default()
        }
    }

    /// Plan `plan` (`title`) running here in acme/app, as plan `text` says.
    fn running_in_app(plan: u64, title: &str, text: &str) -> Running {
        Running {
            plan,
            title: title.into(),
            repo: Some("acme/app".into()),
            files: waits::plan_files(&Plan::parse(text).unwrap(), &Default::default()),
            ..Running::default()
        }
    }

    /// Plan `text` drafted with `linked`'s conventions applied, acme/app the plans' tracker
    /// repository.
    fn drafted(linked: &Linked, text: &str) -> String {
        let squads = SquadStore::default();
        linked.apply(text, "", &[], &squads, Some("acme/app")).text
    }

    /// The plan check's warnings about where plan `text` overlaps with `linked`'s running
    /// plans and open pull requests.
    fn checked(linked: &Linked, text: &str) -> Vec<Problem> {
        let plan = Plan::parse(text).unwrap();
        let files = waits::plan_files(&plan, &Default::default());
        let pulls = linked.pulls.get("acme/app").cloned().unwrap_or_default();
        let found = waits::overlaps(&files, &plan.waits, &linked.running, &pulls, true);
        linked.overlap_problems(&plan, &[], &SquadStore::default(), &found)
    }

    /// Plan 659 runs here and has started: its docs step changes README.md, as nearly every
    /// plan's does, and open pull request #1570 changes CHANGELOG.md (#1593). With `wait:
    /// overlapping`, a plan of folder app whose only overlaps with them are in those shared
    /// docs gets no `wait:` line, and the plan check folds the overlaps into one info note,
    /// without a fix to wait for them: updating the branch resolves the conflict.
    #[test]
    fn a_plan_overlapping_a_running_plan_only_in_readme_gets_no_wait_and_the_check_notes_it() {
        let mut linked = linked_app(
            "---\nwait: overlapping\n---\n",
            vec![running_in_app(
                659,
                "Plan graph",
                "graph @w1:app Change ui/plan-graph.js\n\
                 docs after graph @w1:app Document it in README.md",
            )],
        );
        let pull = OpenPull {
            number: 1570,
            title: "Release notes".into(),
            files: BTreeSet::from(["CHANGELOG.md".to_owned()]),
        };
        linked.pulls.insert("acme/app".into(), vec![pull]);
        let text = "fix @w1:app Change src/pulls.rs\n\
                    docs after fix @w1:app Document it in README.md and CHANGELOG.md";

        assert_eq!(drafted(&linked, text), text);

        let problems = checked(&linked, text);
        let said: Vec<(&str, bool, bool)> = problems
            .iter()
            .map(|p| (p.message.as_str(), p.error, p.info))
            .collect();
        assert_eq!(
            said,
            [(
                "Like plan 659 and open pull request #1570, it changes CHANGELOG.md and \
                 README.md, which are shared docs and make no plan wait: updating a pull \
                 request's branch resolves conflicts there, as the plan conventions of app \
                 (acme/app) say (shared: README.md, CHANGELOG.md)",
                false,
                true
            )]
        );
        assert!(problems.iter().all(|p| p.fixes.is_empty()), "{problems:#?}");
    }

    /// Plan 668 runs here but hasn't started: its waits hold it (#1593). With `wait:
    /// overlapping`, a plan of folder app that changes src/x.rs, as plan 668's steps do, gets
    /// no `wait: plan 668`, so it doesn't wait for all that plan 668 waits for, and the plan
    /// check notes the overlap without a fix. Run as plan 900, it has started when plan 668
    /// reaches its start: the same check makes plan 668 wait for plan 900, not for itself.
    /// Whichever starts first goes first.
    #[test]
    fn a_plan_that_hasnt_started_holds_no_other_and_waits_for_the_one_running_when_it_starts() {
        let images = "images @w1:app Change src/x.rs to attach images\n\
                      ship after images pr @w1:app";
        let mut linked = linked_app(
            "---\nwait: overlapping\n---\n",
            vec![running_in_app(668, "Attach images", images)],
        );
        linked.unstarted.insert(668);
        let fix = "fix @w1:app Change src/x.rs";

        assert_eq!(drafted(&linked, fix), fix);
        let problems = checked(&linked, fix);
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert_eq!(
            problems[0].message,
            "Shares 1 file with plan 668 (Attach images): plan 668 hasn't started, \
             so it makes no plan wait: whichever of the two starts first goes first, and the \
             other waits for it when it starts, as the plan conventions of app (acme/app) say \
             (wait: overlapping)"
        );
        assert!(problems[0].fixes.is_empty(), "{problems:#?}");

        linked.running.push(running_in_app(900, "Fix it", fix));
        linked.unstarted.clear();
        let squads = SquadStore::default();
        let starting = Plan::parse(images).unwrap();
        assert_eq!(
            linked.overlap_waits(&starting, Some(668), &[], &squads, Some("acme/app")),
            [Wait::Plan(900)]
        );
    }

    /// Plans 668 and 669 run here and haven't started: both change src/x.rs, and their waits
    /// are met at once, so both reach their start together (#1593). Their checks run one at a
    /// time: plan 669's, first, gives it no wait for plan 668, which hasn't started, so
    /// neither holds the other for good. Plan 669 then counts as started, and plan 668's
    /// check makes it wait for plan 669: the two never run at once.
    #[test]
    fn two_overlapping_plans_reaching_their_start_together_start_one_after_the_other() {
        let images = "images @w1:app Change src/x.rs to attach images";
        let fix = "fix @w1:app Change src/x.rs";
        let mut linked = linked_app(
            "---\nwait: overlapping\n---\n",
            vec![
                running_in_app(668, "Attach images", images),
                running_in_app(669, "Fix it", fix),
            ],
        );
        linked.unstarted = BTreeSet::from([668, 669]);
        let squads = SquadStore::default();
        let check = |linked: &Linked, text: &str, this: u64| {
            let plan = Plan::parse(text).unwrap();
            linked.overlap_waits(&plan, Some(this), &[], &squads, Some("acme/app"))
        };

        assert_eq!(check(&linked, fix, 669), Vec::new());
        linked.unstarted.remove(&669);
        assert_eq!(check(&linked, images, 668), [Wait::Plan(669)]);
    }

    /// Plan 698 runs here and has started: its steps change src/x.rs and README.md (#1593).
    /// With `wait: overlapping`, a plan of folder app that changes them too still gets `wait:
    /// plan 698`, as before: a shared doc beside src/x.rs doesn't settle the overlap, and the
    /// plan check says the conventions make the plan wait, with its fix.
    #[test]
    fn an_overlap_in_source_with_a_started_plan_still_waits_for_that_plan() {
        let linked = linked_app(
            "---\nwait: overlapping\n---\n",
            vec![running_in_app(
                698,
                "Repository links",
                "links @w1:app Change src/x.rs\ndocs after links @w1:app Change README.md",
            )],
        );
        let text = "fix @w1:app Change src/x.rs and README.md";

        assert_eq!(
            drafted(&linked, text),
            format!("{APPLIED}\nwait: plan 698\n{text}")
        );
        let problems = checked(&linked, text);
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert_eq!(
            problems[0].message,
            format!(
                "Shares 2 files with plan 698 (Repository links), 1 of them a shared doc, which \
                 makes no wait: {WAITS_AT_START}"
            )
        );
        assert_eq!(
            problems[0].details,
            ["src/x.rs", "README.md (shared doc: makes no wait)"]
        );
        assert_eq!(
            problems[0].fixes,
            [
                Fix {
                    label: "Run after it".into(),
                    edits: vec![Edit::AddHeader {
                        header: "wait",
                        value: "plan 698".into(),
                    }],
                },
                Fix {
                    label: "Run without waiting".into(),
                    edits: vec![Edit::AddHeader {
                        header: "wait",
                        value: "off".into(),
                    }],
                },
            ]
        );
    }

    /// The plan conventions of folder app name its shared docs, `shared: README.md, docs/**`,
    /// as CODEOWNERS patterns (#1593). Plans 844 and 845 run here and have started: an
    /// overlap with plan 844 only in docs/guide.md holds no plan, but CHANGELOG.md, shared
    /// without the line, isn't now, so an overlap with plan 845 there makes the plan wait.
    /// Without a `shared:` line the shared docs are README.md and CHANGELOG.md; `shared: []`
    /// names none, and a pattern with a space is refused.
    #[test]
    fn a_shared_line_names_the_docs_whose_overlaps_hold_no_plan() {
        let text = "---\nwait: overlapping\nshared: README.md, docs/**\n---\n";
        let named = Conventions::parse(text).unwrap();
        assert_eq!(named.shared_docs(), ["README.md", "docs/**"]);
        assert!(named.shares("docs/guide.md") && named.shares("docs/plans/waits.md"));
        assert!(!named.shares("CHANGELOG.md") && !named.shares("src/docs.rs"));
        let default = Conventions::parse("---\nwait: overlapping\n---\n").unwrap();
        assert_eq!(default.shared_docs(), ["README.md", "CHANGELOG.md"]);
        assert!(default.shares("CHANGELOG.md") && !default.shares("docs/guide.md"));
        let none = Conventions::parse("---\nshared: []\n---\n").unwrap();
        assert!(!none.shares("README.md"));
        let refused = Conventions::parse("---\nshared: docs/my guide.md\n---\n").unwrap_err();
        let error = format!("{refused:#}");
        assert!(
            error.contains("shared: \"docs/my guide.md\" isn't a path pattern"),
            "{error}"
        );

        let linked = linked_app(
            text,
            vec![
                running_in_app(844, "Knowledge", "docs @w1:app Change docs/guide.md"),
                running_in_app(845, "Release", "notes @w1:app Change CHANGELOG.md"),
            ],
        );
        let guide = "docs @w1:app Change docs/guide.md";
        assert_eq!(drafted(&linked, guide), guide);
        let problems = checked(&linked, guide);
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert!(
            problems[0].message.ends_with(
                "it changes docs/guide.md, which is shared docs and makes no plan wait: updating \
                 a pull request's branch resolves conflicts there, as the plan conventions of app \
                 (acme/app) say (shared: README.md, docs/**)"
            ),
            "{problems:#?}"
        );
        let notes = "notes @w1:app Change CHANGELOG.md";
        assert_eq!(
            drafted(&linked, notes),
            format!("{APPLIED}\nwait: plan 845\n{notes}")
        );
    }

    /// Plan `plan` (`title`)'s overlap with this plan in `files`, as the plan check finds it.
    fn overlap_with(plan: u64, title: &str, files: &[&str]) -> Overlap {
        let files: Vec<String> = files.iter().map(|f| (*f).to_owned()).collect();
        Overlap {
            message: format!(
                "Shares {} with plan {plan} ({title})",
                match files.len() {
                    1 => "1 file".to_owned(),
                    n => format!("{n} files"),
                }
            ),
            files,
            sure: Default::default(),
            plan: Some(plan),
            pull: None,
            pulls: Vec::new(),
            repo: None,
            diffs: Vec::new(),
            opened: Vec::new(),
            over: Vec::new(),
            waitable: false,
            guesses: Vec::new(),
            wait: Some(Wait::Plan(plan)),
        }
    }

    /// Issue #2034: plan 1381 has started and changes README.md and ui/app/70-live.js, as
    /// this plan of folder app does. With `wait: overlapping` the overlap makes the plan wait
    /// for plan 1381 because of ui/app/70-live.js alone. Issue #2739: the warning's text is one
    /// short line that names plan 1381 and counts the files without listing them; its details
    /// list ui/app/70-live.js, then README.md apart, as a shared doc that makes no wait.
    #[test]
    fn an_overlap_that_makes_a_plan_wait_names_only_its_files_and_the_shared_docs_apart() {
        let linked = linked_app("---\nwait: overlapping\n---\n", Vec::new());
        let plan = Plan::parse("fix @w1:app Change ui/app/70-live.js and README.md").unwrap();
        let overlap = overlap_with(
            1381,
            "Track runs in Azure Boards",
            &["README.md", "ui/app/70-live.js"],
        );
        let problems = linked.overlap_problems(
            &plan,
            &[],
            &SquadStore::default(),
            std::slice::from_ref(&overlap),
        );
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert_eq!(
            problems[0].message,
            format!(
                "Shares 2 files with plan 1381 (Track runs in Azure Boards), 1 of them a shared \
                 doc, which makes no wait: {WAITS_AT_START}"
            )
        );
        assert_eq!(
            problems[0].details,
            ["ui/app/70-live.js", "README.md (shared doc: makes no wait)"]
        );
        assert!(!problems[0].info && !problems[0].error);
        let mut fixes = overlap.problem().fixes;
        fixes.push(run_without_waiting(&plan));
        assert_eq!(problems[0].fixes, fixes);
    }

    /// Issue #2034: five started plans change README.md only, as this plan does, and plan 1381
    /// changes ui/app/70-live.js too. The overlaps only in the shared docs fold into one info
    /// note at the end of the check, naming each plan and README.md once, with no fix; the
    /// overlap that makes the plan wait stays a warning.
    #[test]
    fn overlaps_only_in_shared_docs_fold_into_one_info_note_at_the_end_of_the_check() {
        let linked = linked_app("---\nwait: overlapping\n---\n", Vec::new());
        let plan = Plan::parse("fix @w1:app Change ui/app/70-live.js and README.md").unwrap();
        let readme = |n: u64| overlap_with(n, &format!("Plan {n}"), &["README.md"]);
        let overlaps = [
            readme(1396),
            readme(1406),
            overlap_with(1381, "Live", &["README.md", "ui/app/70-live.js"]),
            readme(1340),
            readme(1346),
            readme(1406),
            readme(1411),
        ];
        let problems = linked.overlap_problems(&plan, &[], &SquadStore::default(), &overlaps);
        let said: Vec<(&str, bool, bool, usize)> = problems
            .iter()
            .map(|p| (p.message.as_str(), p.error, p.info, p.fixes.len()))
            .collect();
        assert_eq!(said.len(), 2, "{problems:#?}");
        assert!(
            said[0]
                .0
                .starts_with("Shares 2 files with plan 1381 (Live), 1 of them a shared doc"),
            "{problems:#?}"
        );
        assert_eq!((said[0].1, said[0].2, said[0].3), (false, false, 2));
        assert_eq!(
            said[1],
            (
                "Like plans 1396, 1406, 1340, 1346 and 1411, it changes README.md, which is \
                 shared docs and makes no plan wait: updating a pull request's branch resolves \
                 conflicts there, as the plan conventions of app (acme/app) say (shared: \
                 README.md, CHANGELOG.md)",
                false,
                true,
                0
            )
        );
        assert_eq!(problems[1].code, Some("plan_overlap"));
        // Serialized, only an info note says so.
        let json = serde_json::to_value(&problems).unwrap();
        assert_eq!(json[1]["info"], true);
        assert!(json[0].get("info").is_none(), "{json:#}");
    }

    /// Issue #2034: plan 1381 has started and changes ui/app/70-live.js and README.md. The
    /// check at this plan's start makes it wait for plan 1381 because of ui/app/70-live.js
    /// alone, and the wait keeps that file, so its text, which its card, its `wait:` line's
    /// tooltip and plan_run.waits[].text show, says both change it. A wait added with Run
    /// after it names the files of the overlap it settles, and a wait for a plan known
    /// without them names those both plans change now, both but the shared docs.
    #[test]
    fn a_plans_wait_names_the_files_that_make_it_wait() {
        use crate::plan::RunPauses;
        use crate::plan::waits::Status;

        let both = "Change ui/app/70-live.js and README.md";
        let linked = linked_app(
            "---\nwait: overlapping\n---\n",
            vec![running_in_app(
                1381,
                "Track runs in Azure Boards",
                &format!("live @w1:app {both}"),
            )],
        );
        let squads = SquadStore::default();
        let plan = Plan::parse(&format!("fix @w1:app {both}")).unwrap();
        let live = vec!["ui/app/70-live.js".to_owned()];
        let found = linked.overlap_waits_naming(&plan, Some(1416), &[], &squads, Some("acme/app"));
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(
            (&found[0].wait, &found[0].files),
            (&Wait::Plan(1381), &live)
        );

        let waiting = "Waiting for plan 1381 (Track runs in Azure Boards) to finish and merge \
                       its pull requests";
        let said = |pauses: &RunPauses| {
            let on = pauses.waits()[0].clone();
            let status = Status::Waiting(waiting.into()).naming(&on.files);
            pauses.saw(vec![(on.wait, status)]);
            pauses.waits()[0].text.clone()
        };
        let pauses = RunPauses::default();
        assert!(pauses.wait_for(found[0].clone()));
        assert_eq!(
            said(&pauses),
            format!("{waiting}: both change ui/app/70-live.js")
        );

        // Run after it on the plan's card: the files of the overlap it settles, but the shared
        // docs, which the card's overlap names too.
        let pauses = RunPauses::default();
        pauses.set_overlaps(vec![overlap_with(
            1381,
            "Track runs in Azure Boards",
            &["README.md", "ui/app/70-live.js"],
        )]);
        assert!(pauses.wait_for(WaitOn::new(Wait::Plan(1381))));
        let kept = &pauses.waits()[0].files;
        assert_eq!(linked.waiting_named(&plan, &[], &squads, kept), live);
        assert!(pauses.now().overlaps.is_empty());

        // A `wait: plan 1381` line: the files both plans change, but README.md.
        let mine = linked.waiting_files(
            &plan,
            &[],
            &squads,
            &waits::plan_files(&plan, &Default::default()),
        );
        assert_eq!(waits::both_change(&mine, &linked.running[0]), live);
        // Blocked or met, it says what it says.
        let blocked = Status::Blocked("Waiting for you: plan 1381 failed".into());
        assert_eq!(blocked.clone().naming(&live), blocked);
    }

    /// Issue #2346: plans 1824 and 1830 have started: plan 1824's step says it changes
    /// src/mcp.rs, and plan 1830's step committed src/lead.rs. This plan's steps say they change
    /// both, so the check at its start makes it wait for each, and each wait keeps what made it,
    /// which the plan's card shows with it: the step of each plan whose text says it changes the
    /// file, with that sentence and the file, but nothing of plan 1830's, whose commit says so.
    /// A wait added with Run after it keeps those of the overlap it settles.
    #[test]
    fn each_wait_the_check_at_a_plans_start_makes_shows_the_sentences_that_made_it() {
        use crate::plan::RunPauses;
        use crate::plan::waits::Guess;

        let committed = "lead @w1:app Change src/lead.rs";
        let mut lead = running_in_app(1830, "Lead", committed);
        let commit = BTreeSet::from(["src/lead.rs".to_owned()]);
        lead.files = waits::plan_files(
            &Plan::parse(committed).unwrap(),
            &BTreeMap::from([("lead".to_owned(), commit)]),
        );
        let theirs = "Add a tool to src/mcp.rs";
        let tools = running_in_app(1824, "Lead tools", &format!("tools @w1:app {theirs}"));
        let linked = linked_app("---\nwait: overlapping\n---\n", vec![tools, lead]);
        let change = "Change `src/mcp.rs`: give the lead's tools a time limit.";
        let log = "Then fix the log in src/lead.rs";
        let text = format!("fix @w1:app {change}\nlog after fix @w1:app {log}");
        let plan = Plan::parse(&text).unwrap();
        let squads = SquadStore::default();
        let found = linked.overlap_waits_naming(&plan, Some(1861), &[], &squads, Some("acme/app"));
        let guess = |plan: Option<u64>, step: &str, sentence: &str, file: &str| Guess {
            plan,
            step: step.into(),
            sentence: sentence.into(),
            files: vec![file.into()],
        };
        assert_eq!(found.len(), 2, "{found:#?}");
        assert_eq!(found[0].wait, Wait::Plan(1830));
        assert_eq!(found[0].guesses, [guess(None, "log", log, "src/lead.rs")]);
        assert_eq!(found[1].wait, Wait::Plan(1824));
        assert_eq!(
            found[1].guesses,
            [
                guess(None, "fix", change, "src/mcp.rs"),
                guess(Some(1824), "tools", theirs, "src/mcp.rs"),
            ]
        );

        // The plan's card shows them with each wait.
        let pauses = RunPauses::default();
        for on in found.clone() {
            assert!(pauses.wait_for(on));
        }
        let card = serde_json::to_value(pauses.waits()).unwrap();
        assert_eq!(
            card[1]["guesses"],
            serde_json::json!([
                { "step": "fix", "sentence": change, "files": ["src/mcp.rs"] },
                { "plan": 1824, "step": "tools", "sentence": theirs, "files": ["src/mcp.rs"] },
            ])
        );

        // Run after it on the card: those of the overlap it settles.
        let files = waits::plan_files(&plan, &Default::default());
        let pauses = RunPauses::default();
        pauses.set_overlaps(waits::overlaps(&files, &[], &linked.running, &[], true));
        assert!(pauses.wait_for(WaitOn::new(Wait::Plan(1824))));
        assert_eq!(pauses.waits()[0].guesses, found[1].guesses);
    }

    /// Issue #2034: a step's text names ui/app/70-live.js, another's names 70-live.js, the
    /// last part of that path: the plan's files count it once, as the path, and so does its
    /// overlap with plan 1381, whose steps name both too. README.md that a commit changes,
    /// at the repository's top, stays beside docs/README.md.
    #[test]
    fn a_bare_file_name_that_ends_a_path_the_plan_names_counts_once_as_that_path() {
        let text = "fix @w1:app Change ui/app/70-live.js\n\
                    more after fix @w1:app Then fix the timer in 70-live.js";
        let plan = Plan::parse(text).unwrap();
        let files = waits::plan_files(&plan, &Default::default());
        let mut guessed = waits::PlanFiles::guessed(["ui/app/70-live.js"]);
        guessed.sentences.insert(
            "ui/app/70-live.js".into(),
            waits::Sentence {
                step: "fix".into(),
                text: "Change ui/app/70-live.js".into(),
            },
        );
        assert_eq!(files, guessed);

        let running = [running_in_app(1381, "Live", text)];
        let found = waits::overlaps(&files, &[], &running, &[], true);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].files, ["ui/app/70-live.js"]);
        assert_eq!(found[0].message, "Shares 1 file with plan 1381 (Live)");

        // A commit's README.md is the one at the top: it stays.
        let mut docs = waits::PlanFiles::guessed(["docs/README.md"]);
        docs.add_sure(&BTreeSet::from(["README.md".to_owned()]));
        assert_eq!(
            docs.files,
            BTreeSet::from(["README.md".to_owned(), "docs/README.md".to_owned()])
        );
        // Named, and a commit changes its path: once, as that path, which a step names.
        let mut named = waits::PlanFiles::guessed(["70-live.js"]);
        named.add_sure(&BTreeSet::from(["ui/app/70-live.js".to_owned()]));
        assert_eq!(
            named.files,
            BTreeSet::from(["ui/app/70-live.js".to_owned()])
        );
        assert!(named.named.contains("ui/app/70-live.js"));
    }
}
