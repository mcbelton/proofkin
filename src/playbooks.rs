//! Playbooks: ready-made plans for the whole lifecycle, filled in with your peers,
//! folders and checks. Each is a normal plan (claims, steps, checks, approvals):
//!
//! - `bootstrap`: a fresh project, with all prerequisites for development (toolchain,
//!   README, tests, CI, claims), proven by the owner's checks;
//! - `discover`: an existing project, reverse-engineered into the knowledge base
//!   (architecture, build and run, risks, glossary), confirmed by a person;
//! - `sdlc`: a change through design, implementation, independent verification,
//!   security, privacy and compliance gates and release approval;
//! - `learn`: insights and troubleshooting guide drafts from how the system runs;
//! - `spec`: spec-driven development: a feature's spec, REST API contract and UX
//!   prototype, proven by built-in checks and accepted before any code;
//! - `design`: the feature's SDLC design artifacts and a review pack (a deck per
//!   audience and a customer feedback document), reviewed by each audience;
//! - `implement-spec`: the feature built from its accepted spec, a test per criterion;
//! - `rehearse`: the feature's reviews rehearsed before they happen: agents play each
//!   stakeholder in parallel, then a synthesis of actions and prepared answers;
//! - `agent-factory`: an agent kept as code: its blueprint and evals proven by the
//!   built-in `agent:*` checks, its evaluation's signed report, a red-team squad's review
//!   and sign-offs, then a release from the folder's commit;
//! - `release`: a release of a repository the boss tracks: notes drafted from the list
//!   `proofkin release notes` makes (saved as knowledge), the owner's sign-off on them and
//!   the version, then the pull request bumping the version, merged once its CI passes;
//!   `proofkin release publish` then tags and publishes the release;
//! - `develop-sdlc`: the flow Proofkin is developed with: a change's issue, model steps on
//!   chosen agents under the quick checks, the last one under all of CI's checks, the
//!   owner's acceptance, the pull request (review, conflict and CI rounds), then a release
//!   once a batch is in;
//! - `e2e`: end-to-end UX tests of a web app in the folder: Playwright tests a model writes
//!   from its spec and test plan (each user flow with the keyboard, both themes, axe,
//!   screenshots), run by the folder's `e2e` check, then accepted by a person.
//! - `perf`: performance tests of a service or library in the folder: k6 load tests or
//!   benchmarks a model writes from its SLOs, run by the folder's `perf` check against the
//!   baseline and the SLOs, with the model's analysis (see [`crate::perf`]), then accepted.
//! - `review-docs`: a folder's documents reviewed by a model with the code and the spec:
//!   `review/ai-review.md`, its findings and the diagrams checked against the code, proven
//!   by the built-in `review:findings` check (see [`crate::docs_review`]);
//! - `improve-docs`: the findings picked in the Documents view applied after an approval,
//!   to the documents or the code, under the design checks, then a pull request;
//! - `readiness`: a feature's production readiness in `ready/` (requirements, checklist,
//!   report) proven by the built-in `ready:*` checks and approved, then an issue on the
//!   tracker for each gap (see [`crate::ready`]).
//!
//! A profile also keeps playbooks of its own ([`Saved`], saved from the web UI's graph view):
//! plans with `{{var}}` placeholders and a description, offered with the built-in ones.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

const PLAYBOOKS: &[(&str, &str, &str)] = &[
    (
        "bootstrap",
        "Fresh project: set up everything needed for development, with evidence",
        include_str!("../playbooks/bootstrap.plan"),
    ),
    (
        "discover",
        "Existing project: reverse-engineer it into the knowledge base",
        include_str!("../playbooks/discover.plan"),
    ),
    (
        "sdlc",
        "A change through design, verification, security, privacy, compliance and release gates",
        include_str!("../playbooks/sdlc.plan"),
    ),
    (
        "learn",
        "Insights and troubleshooting guides from how the system runs",
        include_str!("../playbooks/learn.plan"),
    ),
    (
        "spec",
        "Spec-driven: a feature's spec, REST API contract and UX prototype, checked and accepted before code",
        include_str!("../playbooks/spec.plan"),
    ),
    (
        "design",
        "A feature's SDLC design (architecture, ADRs, diagrams, data, threats, tests, operations) and review decks per audience",
        include_str!("../playbooks/design.plan"),
    ),
    (
        "implement-spec",
        "Implement a feature from its accepted spec package, with a test proving each acceptance criterion",
        include_str!("../playbooks/implement-spec.plan"),
    ),
    (
        SPEC_IMPORT,
        "Implement a Spec Kit feature, an OpenSpec change or a spec document on SharePoint or OneDrive: a claim per user story, requirement and success criterion, each proven by a test or a sign-off",
        include_str!("../playbooks/implement-speckit.plan"),
    ),
    (
        "rehearse",
        "Rehearse a feature's reviews: agents play each stakeholder in parallel, then actions and prepared answers",
        include_str!("../playbooks/rehearse.plan"),
    ),
    (
        "brief",
        "A one-page brief from Microsoft 365 meetings, email and files, reviewed and signed off by you",
        include_str!("../playbooks/brief.plan"),
    ),
    (
        "agent-factory",
        "An agent kept as code: blueprint and evals proven by agent:* checks, its evaluation's report, a red-team squad, sign-offs, then a release from the folder's commit",
        include_str!("../playbooks/agent-factory.plan"),
    ),
    (
        "release",
        "A release of a tracked repository: notes from what was merged since the last release, your sign-off on them and the version, then the version bump's pull request, merged once its CI passes",
        include_str!("../playbooks/release.plan"),
    ),
    (
        "develop-sdlc",
        "The flow Proofkin is developed with: an issue built on chosen agents under the quick checks, finished under all of CI's checks, accepted, its pull request through review, conflict and CI rounds, then a release once a batch is in",
        include_str!("../playbooks/develop-sdlc.plan"),
    ),
    (
        "e2e",
        "End-to-end UX tests of a web app: Playwright tests of every user flow from its spec and test plan, with the keyboard, in both themes, with axe and screenshots, run by the e2e check and accepted by you",
        include_str!("../playbooks/e2e.plan"),
    ),
    (
        "perf",
        "Performance tests of a service or library: k6 load tests or benchmarks from its SLOs, run by the perf check against the baseline and the SLOs, with a model's analysis of what is slow and fixes, accepted by you",
        include_str!("../playbooks/perf.plan"),
    ),
    (
        crate::docs_review::REVIEW_PLAYBOOK,
        "Review documents with a model: findings (wrong, missing, inconsistent, unclear) with where they are and a suggested change, and the diagrams checked against the code",
        include_str!("../playbooks/review-docs.plan"),
    ),
    (
        crate::docs_review::IMPROVE_PLAYBOOK,
        "Improve documents from their review: the findings you picked applied after your approval, to the documents or the code, under the design checks, then a pull request",
        include_str!("../playbooks/improve-docs.plan"),
    ),
    (
        crate::ready::PLAYBOOK,
        "Production readiness: requirements traced and measurable, a readiness checklist and its report filled from the spec, design and code, proven by ready:* checks and approved, then an issue for each gap",
        include_str!("../playbooks/readiness.plan"),
    ),
];

/// Names and descriptions of the playbooks.
pub fn list() -> Vec<(&'static str, &'static str)> {
    PLAYBOOKS.iter().map(|(n, d, _)| (*n, *d)).collect()
}

/// Each playbook's name, description and plan text, with `{{var}}` where a name of yours
/// goes (a model that writes a plan gets them as examples, see [`crate::plan_draft`]).
pub fn templates() -> Vec<(&'static str, &'static str, &'static str)> {
    PLAYBOOKS.to_vec()
}

fn template(name: &str) -> Result<&'static str> {
    PLAYBOOKS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, _, t)| *t)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "there is no playbook '{name}' (there are: {})",
                PLAYBOOKS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
            )
        })
}

fn default(playbook: &str, var: &str) -> Option<&'static str> {
    Some(match var {
        "folder" if playbook == "learn" => "data",
        "folder" => "app",
        "project" => "the project",
        "approver" | "privacy_approver" | "product_owner" | "tech_lead" | "security_champion"
        | "leader" => "me",
        "reviewers" => "qa",
        "change_id" if playbook == "agent-factory" => return None,
        "change_id" => "change",
        "build" => "build",
        "test" => "test",
        "lint" => "lint",
        "secscan" => "secscan",
        "licenses" => "licenses",
        "secrets" => "secrets",
        "list" => RELEASE_LIST,
        "quick" if playbook == "develop-sdlc" => "fmt,clippy",
        "ci" if playbook == "develop-sdlc" => "fmt,clippy,test,claims",
        "app" if playbook == "e2e" => "the web app in the folder",
        "e2e" => crate::e2e::CHECK,
        "service" if playbook == "perf" => "the service in the folder",
        "perf" => crate::perf::CHECK,
        "docs" => "all",
        "checks" if playbook == crate::docs_review::IMPROVE_PLAYBOOK => {
            "design:arch,design:data,design:threats,design:tests,design:ops"
        }
        _ => return None,
    })
}

/// A plain-language outline of a playbook: what each step does, what it proves and
/// what you need to run it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Outline {
    pub claims: Vec<(String, String)>,
    pub steps: Vec<String>,
    pub needs: Vec<String>,
}

const PICKED_PEER: &str = "PICKED-PEER";
const PICKED_FOLDER: &str = "PICKED-FOLDER";
const PICKED_SPEC: &str = "PICKED-SPEC";
/// The issue an outline fills in before one is named; outlines never show a step's issue.
const PICKED_ISSUE: &str = "#1";
/// The playbook that imports a Spec Kit or OpenSpec spec, or a spec document on SharePoint
/// or OneDrive (see [`crate::spec_import`]).
pub const SPEC_IMPORT: &str = "implement-speckit";
/// The knowledge topic the `release` playbook reads the list of changes from by default.
const RELEASE_LIST: &str = "release-changes";

/// Describes playbook `name` step by step, before any value is filled in.
pub fn outline(name: &str) -> Result<Outline> {
    outline_with(name, &BTreeMap::new())
}

/// Describes playbook `name` step by step, with the values `given` filled in (as
/// `playbook show --set` takes them) and the others still to pick.
pub fn outline_with(name: &str, given: &BTreeMap<String, String>) -> Result<Outline> {
    outline_of(name, template(name)?, given)
}

/// Describes the playbook `name` whose plan is `text` (a built-in one, or one a profile
/// saved) step by step, with the values `given` filled in and the others still to pick: a
/// value with no default stands for itself (`{{reviewer}}` is `reviewer`).
pub fn outline_of(name: &str, text: &str, given: &BTreeMap<String, String>) -> Result<Outline> {
    use crate::plan::{ANY_SQUAD, Plan, Target};
    let mut vars = given.clone();
    for (var, default) in variables_in(name, text) {
        if vars.contains_key(&var) {
            continue;
        }
        let value = match var.as_str() {
            "peer" => PICKED_PEER.to_owned(),
            "folder" => PICKED_FOLDER.to_owned(),
            "spec" => PICKED_SPEC.to_owned(),
            "issue" => PICKED_ISSUE.to_owned(),
            "change" => "the change you describe".to_owned(),
            "change_id" if name == "agent-factory" => "AGENT".to_owned(),
            "project" => "your project".to_owned(),
            "subject" => "the subject you describe".to_owned(),
            "audience" => "the audience you name".to_owned(),
            "findings" => "the findings you pick".to_owned(),
            _ if default.is_some() => continue,
            _ => var.clone(),
        };
        vars.insert(var, value);
    }
    let rendered = if is_built_in(name) {
        render(name, &vars)?
    } else {
        render_text(name, text, &vars)?
    };
    let plan = Plan::parse(&rendered)?;
    let who = |target: &Target| match target {
        Target::Peer(p) if p == PICKED_PEER => "the peer you pick".to_owned(),
        Target::Peer(p) if p == "me" => "you".to_owned(),
        Target::Peer(p) => format!("@{p}"),
        Target::Squad(s) => format!("a member of squad #{s}"),
        Target::Workiq => "Microsoft 365 (Work IQ)".to_owned(),
    };
    let first_sentence = |text: &str| {
        let end = text.find(". ").map(|i| i + 1).unwrap_or(text.len());
        text[..end].trim().to_owned()
    };
    let mut steps = Vec::new();
    let (mut checks, mut squads, mut topics) = (Vec::new(), Vec::new(), Vec::new());
    let mut approvals = false;
    let mut builds_on = false;
    let (mut pull_requests, mut auto_merge) = (false, false);
    for step in &plan.steps {
        let mut line = format!("**{}**", step.id);
        if !step.after.is_empty() {
            line += &format!(" (after {})", step.after.join(", "));
        }
        if step.approve {
            approvals = true;
            let who = who(&step.target);
            let verb = if who == "you" {
                "sign off"
            } else {
                "signs off"
            };
            line += &format!(": {who} {verb}: {}", first_sentence(&step.prompt));
        } else if step.pr {
            pull_requests = true;
            let folder = match step.share.as_deref() {
                Some(PICKED_FOLDER) => "the folder you pick".to_owned(),
                Some(f) => format!("its '{f}' folder"),
                None => "its folder".to_owned(),
            };
            line += &format!(
                ": {} opens the pull request of the work before it in {folder}",
                who(&step.target)
            );
            let title = step.own_text().trim();
            if !title.is_empty() {
                line += &format!(", titled \"{title}\"");
            }
            if step.merge_owner {
                line += ". You merge it.";
            } else if step.merge_hold {
                auto_merge = true;
                line += ". Its merge starts held: the boss merges it once you release the hold.";
            } else {
                auto_merge = true;
                line += ". The boss merges it once its CI passes, with automatic merges on.";
            }
        } else {
            let folder = match step.share.as_deref() {
                Some(PICKED_FOLDER) => " in the folder you pick".to_owned(),
                Some(f) => format!(" in its '{f}' folder"),
                None => String::new(),
            };
            line += &format!(": {}{folder}", who(&step.target));
            if !step.skills.is_empty() {
                line += &format!(", following the {} skill", step.skills.join(" and "));
            }
            line += &format!(": {}", first_sentence(&step.prompt));
            if let Some((first, others)) = step.apply.split_first() {
                line +=
                    &format!(" It first applies the commit of step {first} in its own worktree");
                if !others.is_empty() {
                    line += &format!(
                        ", and merges the work of step{} {} onto it",
                        if others.len() == 1 { "" } else { "s" },
                        others.join(" and ")
                    );
                }
                line += ".";
            }
            if !step.checks.is_empty() {
                let (built_in, own): (Vec<&String>, Vec<&String>) = step
                    .checks
                    .iter()
                    .partition(|c| crate::spec::is_built_in(c));
                let names = |list: &[&String]| {
                    list.iter()
                        .map(|c| format!("`{c}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let mut what = Vec::new();
                if !own.is_empty() {
                    what.push(format!(
                        "the folder's {} check{}",
                        names(&own),
                        if own.len() == 1 { "" } else { "s" }
                    ));
                }
                if !built_in.is_empty() {
                    what.push(format!(
                        "the built-in {} check{}",
                        names(&built_in),
                        if built_in.len() == 1 { "" } else { "s" }
                    ));
                }
                line += &format!(
                    " Then {} must pass{}.",
                    what.join(" and "),
                    step.attempts
                        .map(|n| format!(" (up to {n} attempts, each told what failed)"))
                        .unwrap_or_default()
                );
                checks.extend(own.into_iter().cloned());
            }
            if !step.apply.is_empty() {
                builds_on = true;
            }
            if let Some(topic) = &step.save {
                line += &format!(" The result is saved as knowledge '{topic}'.");
            }
            if !step.context.is_empty() {
                if step.context.iter().any(|t| t == "all") {
                    line += " It is given the whole knowledge base.";
                } else {
                    line += &format!(" It is given the knowledge {}.", step.context.join(", "));
                }
                topics.extend(step.context.iter().filter(|t| *t != "all").cloned());
            }
            if let Target::Squad(s) = &step.target {
                squads.push(s.clone());
            }
        }
        if !step.claims.is_empty() {
            line += &format!(" Proves {}.", step.claims.join(", "));
        }
        steps.push(line);
    }
    checks.sort();
    checks.dedup();
    squads.sort();
    squads.dedup();
    topics.sort();
    topics.dedup();
    let mut needs = Vec::new();
    if plan
        .steps
        .iter()
        .any(|step| !step.approve && !step.is_workiq())
    {
        needs.push(
            "A connected peer that runs tasks (Copilot, Claude or Codex) and shares a folder with you"
                .to_owned(),
        );
    }
    if plan.steps.iter().any(|step| step.is_workiq()) {
        needs
            .push("Work IQ signed in on your own agent (no Microsoft 365 grant needed)".to_owned());
    }
    if !checks.is_empty() {
        needs.push(format!(
            "Full access to that folder, and these checks defined on it by its owner (share add --check): {}",
            checks.join(", ")
        ));
    }
    if builds_on {
        needs.push(
            "The folder shared with --worktrees: steps apply the commit of an earlier step"
                .to_owned(),
        );
    }
    if !squads.is_empty() {
        // The built-in #any is named like any squad, but there is none to create.
        let named: Vec<String> = squads
            .iter()
            .map(|s| match s.as_str() {
                ANY_SQUAD => {
                    format!("#{s} (built in: every peer on your allowlist, no squad to create)")
                }
                _ => format!("#{s}"),
            })
            .collect();
        needs.push(format!("A squad of reviewers: {}", named.join(", ")));
    }
    if !topics.is_empty() {
        let saved_by = if name == "release" {
            "save what proofkin release notes prints with proofkin kb add TOPIC FILE"
        } else {
            "the discover playbook saves them"
        };
        needs.push(format!(
            "Knowledge topics {} ({saved_by})",
            topics.join(", ")
        ));
    }
    if pull_requests {
        needs.push(
            "That folder linked to its GitHub repository and taking pull request steps (its owner runs proofkin share pull-requests FOLDER), with edit access for you"
                .to_owned(),
        );
    }
    if auto_merge {
        needs.push(
            "Automatic merges on (proofkin plans merge auto) for the boss to merge the pull request once its CI passes; else you merge it"
                .to_owned(),
        );
    }
    if approvals {
        needs.push("Someone to sign off: you, or a connected teammate".to_owned());
    }
    Ok(Outline {
        claims: plan
            .claims
            .iter()
            .map(|c| (c.id.clone(), c.text.clone()))
            .collect(),
        steps,
        needs,
    })
}

/// The `{{name}}` placeholders of a playbook, with their defaults (None: required).
pub fn variables(name: &str) -> Result<Vec<(String, Option<&'static str>)>> {
    Ok(variables_in(name, template(name)?))
}

/// The `{{name}}` placeholders of playbook `name`'s plan `text`, in order, with their
/// defaults (None: required).
pub fn variables_in(name: &str, text: &str) -> Vec<(String, Option<&'static str>)> {
    let mut vars: Vec<(String, Option<&'static str>)> = Vec::new();
    for part in text.split("{{").skip(1) {
        if let Some((var, _)) = part.split_once("}}")
            && !vars.iter().any(|(v, _)| v == var)
        {
            vars.push((var.to_owned(), default(name, var)));
        }
    }
    vars
}

fn is_built_in(name: &str) -> bool {
    PLAYBOOKS.iter().any(|(n, _, _)| *n == name)
}

/// A filled-in playbook: the plan, and the knowledge to save in the profile before it
/// runs (the implement-speckit playbook saves the spec it imports).
#[derive(Debug, Clone)]
pub struct Rendered {
    pub text: String,
    /// (topic, text, where it came from).
    pub knowledge: Vec<(String, String, String)>,
    /// For the person who filled it in: what was imported, and warnings.
    pub notes: Vec<String>,
}

impl Rendered {
    /// Saves the knowledge in `kb`; returns the topics.
    pub fn save_knowledge(&self, kb: &crate::knowledge::KnowledgeBase) -> Result<Vec<String>> {
        for (topic, text, source) in &self.knowledge {
            kb.write(topic, text, source)?;
        }
        Ok(self.knowledge.iter().map(|k| k.0.clone()).collect())
    }
}

/// `vars` checked, with defaults for those not given. Values may not contain line
/// breaks; ids (peers, folders, checks, topics) must be single words.
fn values(name: &str, vars: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    values_in(name, template(name)?, vars)
}

/// [`values`] for playbook `name`'s plan `text`.
fn values_in(
    name: &str,
    text: &str,
    vars: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    let mut missing = Vec::new();
    for (var, default) in variables_in(name, text) {
        let value = match (vars.get(&var), default) {
            (Some(v), _) => v.trim().to_owned(),
            (None, Some(d)) => d.to_owned(),
            (None, None) => {
                missing.push(var);
                continue;
            }
        };
        if value.is_empty() || value.contains(['\n', '\r']) {
            bail!("{var} must be a single, non-empty line");
        }
        let free_text = matches!(
            var.as_str(),
            "audience" | "change" | "findings" | "project" | "spec" | "subject"
        ) || (name == "e2e" && var == "app")
            || (name == "perf" && var == "service");
        if !free_text && value.contains(char::is_whitespace) {
            bail!("{var} must be a single word, got {value:?}");
        }
        values.insert(var, value);
    }
    if !missing.is_empty() {
        bail!(
            "playbook '{name}' needs: {} (e.g. --set {}=...)",
            missing.join(", "),
            missing[0]
        );
    }
    Ok(values)
}

/// The playbook as plan text with `vars` (and defaults) filled in, and the knowledge
/// it needs. For [`SPEC_IMPORT`], `spec` is read and becomes the claims; a spec that is a
/// document's link is read through Work IQ, by [`render_document`] only.
pub fn render_full(name: &str, vars: &BTreeMap<String, String>) -> Result<Rendered> {
    let values = values(name, vars)?;
    if name == SPEC_IMPORT
        && let Some(spec) = values.get("spec").filter(|s| *s != PICKED_SPEC)
    {
        if crate::workiq::document::is_link(spec) {
            crate::workiq::document::share_path(spec)?;
            bail!(
                "the {name} playbook reads a spec on SharePoint or OneDrive through Work IQ, \
                 with a profile's sign-in: run proofkin spec import --from <link> --profile NAME \
                 --set peer=..., or pick it in the web UI's Plan mode"
            );
        }
        let import = crate::spec_import::read(std::path::Path::new(spec))?;
        let source = format!("{} {}", import.kind.label(), import.dir.display());
        return rendered(&import, &values, source);
    }
    Ok(Rendered {
        text: filled(template(name)?, &values)?,
        knowledge: Vec::new(),
        notes: Vec::new(),
    })
}

/// Plan `text` with each `{{var}}` replaced by its value, checked as a plan.
fn filled(text: &str, values: &BTreeMap<String, String>) -> Result<String> {
    let mut text = text.to_owned();
    for (var, value) in values {
        text = text.replace(&format!("{{{{{var}}}}}"), value);
    }
    crate::plan::Plan::parse(&text)?;
    Ok(text)
}

/// Playbook `name`'s plan `text` (such as a saved one, see [`Saved`]) with `vars` (and
/// defaults) filled in, checked as a plan.
pub fn render_text(name: &str, text: &str, vars: &BTreeMap<String, String>) -> Result<String> {
    filled(text, &values_in(name, text, vars)?)
}

/// Whether filling in playbook `name` with `vars` reads a document through Work IQ
/// ([`render_document`]): the [`SPEC_IMPORT`] playbook with a link as its spec.
pub fn reads_document(name: &str, vars: &BTreeMap<String, String>) -> bool {
    name == SPEC_IMPORT
        && vars
            .get("spec")
            .is_some_and(|spec| crate::workiq::document::is_link(spec))
}

/// The [`SPEC_IMPORT`] playbook filled in with `vars`, whose spec is the link of a Word,
/// Markdown or text document on SharePoint or OneDrive. The document is read through `work`
/// (audited, held to the profile's Work IQ budgets); a link that isn't one is refused before
/// any call. The knowledge's source names the document by its file name, not its link.
pub async fn render_document(
    vars: &BTreeMap<String, String>,
    work: &dyn crate::workiq::context::WorkContext,
) -> Result<Rendered> {
    let values = values(SPEC_IMPORT, vars)?;
    let url = values.get("spec").map(String::as_str).unwrap_or_default();
    let doc = crate::workiq::document::read(work, url).await?;
    let import = crate::spec_import::from_document(&doc)?;
    let source = format!("{} {} (Work IQ)", import.kind.label(), import.rel);
    rendered(&import, &values, source)
}

/// The plan and knowledge of a spec `import`, with the playbook's `values` as its roles.
fn rendered(
    import: &crate::spec_import::Import,
    values: &BTreeMap<String, String>,
    source: String,
) -> Result<Rendered> {
    let roles = crate::spec_import::Roles {
        peer: &values["peer"],
        folder: &values["folder"],
        reviewers: &values["reviewers"],
        test: &values["test"],
        approver: &values["approver"],
    };
    let text = crate::spec_import::plan_text(import, &roles)?;
    let mut notes = vec![crate::spec_import::summary(import)];
    notes.extend(import.warnings.iter().map(|w| format!("Warning: {w}")));
    Ok(Rendered {
        text,
        knowledge: vec![(import.topic.clone(), import.knowledge.clone(), source)],
        notes,
    })
}

/// The playbook as plan text with `vars` (and defaults) filled in, for playbooks that
/// need no knowledge saved first.
pub fn render(name: &str, vars: &BTreeMap<String, String>) -> Result<String> {
    let rendered = render_full(name, vars)?;
    if !rendered.knowledge.is_empty() {
        bail!(
            "the {name} playbook saves the spec it imports as knowledge in a profile: \
             run proofkin spec import <folder> --profile NAME (--set peer=...), or pick it in the web UI's Plan mode"
        );
    }
    Ok(rendered.text)
}

/// A playbook a profile saved: a plan with `{{var}}` placeholders (see [`variables_in`];
/// the built-in defaults apply, such as `folder` = `app` and `approver` = `me`), offered
/// with the built-in playbooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub description: String,
    pub text: String,
}

#[derive(Default, Serialize, Deserialize)]
struct SavedFile {
    #[serde(default)]
    playbooks: Vec<Saved>,
}

/// The longest saved playbook's plan, in bytes.
const MAX_SAVED_TEXT: usize = 64 * 1024;
/// The longest saved playbook's name and description, in characters.
const MAX_SAVED_NAME: usize = 48;
const MAX_SAVED_DESCRIPTION: usize = 200;
/// The most playbooks a profile saves.
const MAX_SAVED: usize = 200;

/// Saving a playbook under a name the profile already uses, without replacing it.
#[derive(Debug)]
pub struct AlreadySaved(pub String);

impl std::fmt::Display for AlreadySaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "there is already a playbook '{}'; replace it, or choose another name",
            self.0
        )
    }
}

impl std::error::Error for AlreadySaved {}

/// The playbooks saved in the file at `path` (`playbooks.json` in a profile), in the order
/// they were first saved.
pub fn saved(path: &Path) -> Result<Vec<Saved>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str::<SavedFile>(&text)
            .with_context(|| format!("parsing {}", path.display()))?
            .playbooks),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The playbook saved as `name` at `path`, if there is one.
pub fn find_saved(path: &Path, name: &str) -> Result<Option<Saved>> {
    Ok(saved(path)?.into_iter().find(|p| p.name == name))
}

/// Why `playbook` can't be saved, if it can't: its name (lowercase letters, digits and `-`,
/// not a built-in one's), a one-line description, and a plan that reads as a plan once each
/// `{{var}}` (letters, digits, `_` and `-`) has its default or its own name.
pub fn check_saved(playbook: &Saved) -> Result<()> {
    let name = &playbook.name;
    if name.is_empty()
        || name.chars().count() > MAX_SAVED_NAME
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        || name.starts_with('-')
    {
        bail!(
            "a playbook's name is 1 to {MAX_SAVED_NAME} lowercase letters, digits and dashes, \
             got {name:?}"
        );
    }
    if is_built_in(name) {
        bail!("'{name}' is a built-in playbook; choose another name");
    }
    let description = playbook.description.trim();
    if description.is_empty()
        || description.contains(['\n', '\r'])
        || description.chars().count() > MAX_SAVED_DESCRIPTION
    {
        bail!("a playbook's description is one line of 1 to {MAX_SAVED_DESCRIPTION} characters");
    }
    let text = &playbook.text;
    if text.trim().is_empty() {
        bail!("the playbook has no plan");
    }
    if text.len() > MAX_SAVED_TEXT {
        bail!("the playbook's plan is over {} KiB", MAX_SAVED_TEXT / 1024);
    }
    let mut values = BTreeMap::new();
    for (var, default) in variables_in(name, text) {
        let mut chars = var.chars();
        if !chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            bail!(
                "{{{{{var}}}}} isn't a variable: name variables with letters, digits, _ and -, \
                 such as {{{{change}}}}"
            );
        }
        let value = default.map(str::to_owned).unwrap_or_else(|| var.clone());
        values.insert(var, value);
    }
    let mut example = text.clone();
    for (var, value) in &values {
        example = example.replace(&format!("{{{{{var}}}}}"), value);
    }
    if example.contains("{{") || example.contains("}}") {
        bail!("the playbook's plan has an unclosed {{{{ or }}}}: write variables as {{{{name}}}}");
    }
    crate::plan::Plan::parse(&example)
        .map_err(|e| anyhow::anyhow!("the plan doesn't read as a plan: {e:#}"))?;
    Ok(())
}

/// Saves `playbook` in the file at `path` once [`check_saved`] passes, under its lock.
/// A name already saved is an [`AlreadySaved`] error unless `replace`; returns whether it
/// replaced one.
pub fn save(path: &Path, mut playbook: Saved, replace: bool) -> Result<bool> {
    playbook.description = playbook.description.trim().to_owned();
    check_saved(&playbook)?;
    let _lock = crate::store::FileLock::acquire(path)?;
    let mut file = SavedFile {
        playbooks: saved(path)?,
    };
    let replaced = match file.playbooks.iter_mut().find(|p| p.name == playbook.name) {
        Some(_) if !replace => return Err(AlreadySaved(playbook.name).into()),
        Some(existing) => {
            *existing = playbook;
            true
        }
        None => {
            if file.playbooks.len() >= MAX_SAVED {
                bail!("a profile keeps up to {MAX_SAVED} playbooks; remove one first");
            }
            file.playbooks.push(playbook);
            false
        }
    };
    crate::store::write_atomic_private(path, &serde_json::to_vec_pretty(&file)?)?;
    Ok(replaced)
}

/// Removes the playbook saved as `name` from the file at `path`, under its lock; returns
/// whether there was one.
pub fn remove_saved(path: &Path, name: &str) -> Result<bool> {
    let _lock = crate::store::FileLock::acquire(path)?;
    let mut file = SavedFile {
        playbooks: saved(path)?,
    };
    let before = file.playbooks.len();
    file.playbooks.retain(|p| p.name != name);
    if file.playbooks.len() == before {
        return Ok(false);
    }
    crate::store::write_atomic_private(path, &serde_json::to_vec_pretty(&file)?)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Plan;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    #[test]
    fn every_playbook_renders_to_a_valid_plan_with_claims() {
        let all = vars(&[
            ("peer", "alice"),
            ("change", "Add CSV export"),
            ("change_id", "csv"),
            ("spec", PICKED_SPEC),
            ("subject", "Q4 priorities and risks"),
            ("audience", "the leadership team"),
            ("issue", "#7"),
            (
                "findings",
                "F1 (wrong, design/architecture.md › Components): No cache. Suggestion: Drop it.",
            ),
        ]);
        for (name, _) in list() {
            let text = render(name, &all).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!(!text.contains("{{"), "{name}: {text}");
            let plan = Plan::parse(&text).unwrap();
            assert!(!plan.claims.is_empty(), "{name} proves claims");
            for claim in &plan.claims {
                assert!(
                    plan.steps.iter().any(|s| s.claims.contains(&claim.id)),
                    "{name}: no step proves {}",
                    claim.id
                );
            }
            // Every model step follows a skill that exists.
            let skills = crate::skills::Skills::new(std::env::temp_dir().join("p2p-no-skills"));
            for step in plan.steps.iter().filter(|s| s.runs_model()) {
                assert!(
                    !step.skills.is_empty(),
                    "{name}: step {} has no skill",
                    step.id
                );
                skills.instructions(&step.skills).unwrap();
            }
            // Every claim is backed by runtime checks or a sign-off, never a model alone.
            for step in plan.steps.iter().filter(|s| !s.claims.is_empty()) {
                assert!(
                    step.approve || !step.checks.is_empty(),
                    "{name}: step {}",
                    step.id
                );
            }
        }
        let sdlc = Plan::parse(&render("sdlc", &all).unwrap()).unwrap();
        let verify = sdlc.steps.iter().find(|s| s.id == "verify").unwrap();
        assert_eq!(verify.apply, ["impl"]);
        assert_eq!(verify.target, crate::plan::Target::Squad("qa".into()));
        let discover = Plan::parse(&render("discover", &all).unwrap()).unwrap();
        assert!(
            discover
                .steps
                .iter()
                .any(|s| s.save.as_deref() == Some("architecture"))
        );
    }

    #[test]
    fn brief_fills_in_the_owner_and_needs_only_work_iq_and_signoffs() {
        use crate::plan::{Kind, Target};
        assert_eq!(
            variables("brief").unwrap(),
            [
                ("subject".into(), None),
                ("audience".into(), None),
                ("approver".into(), Some("me"))
            ]
        );
        let text = render(
            "brief",
            &vars(&[("subject", "Q4 risks"), ("audience", "team leads")]),
        )
        .unwrap();
        let plan = Plan::parse(&text).unwrap();
        assert_eq!(plan.kind, Some(Kind::Task));
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("kind: task"));
        assert_eq!(
            lines.next(),
            Some("about: Write a one-page brief on Q4 risks for team leads.")
        );
        assert_eq!(plan.steps.len(), 5);
        assert!(plan.steps.iter().all(|step| {
            if step.approve {
                step.target == Target::Peer("me".into())
            } else {
                step.is_workiq() && step.applies_changes().is_none()
            }
        }));
        assert_eq!(plan.steps[2].changes, Some(1));
        assert_eq!(plan.steps[4].claims, ["BRIEF-1", "BRIEF-2", "BRIEF-3"]);
        let outline = outline("brief").unwrap();
        assert_eq!(outline.claims.len(), 3);
        assert!(
            outline
                .needs
                .iter()
                .any(|need| need.contains("Work IQ signed in"))
        );
        assert!(
            !outline
                .needs
                .iter()
                .any(|need| need.contains("connected peer"))
        );
        assert!(
            outline
                .steps
                .iter()
                .any(|step| step.contains("Microsoft 365 (Work IQ)"))
        );
    }

    #[test]
    fn outlines_say_what_a_playbook_does_before_it_is_filled_in() {
        let discover = outline("discover").unwrap();
        assert_eq!(discover.claims.len(), 4);
        let arch = &discover.steps[0];
        assert!(
            arch.starts_with("**architecture**: the peer you pick in the folder you pick, following the reverse-engineer skill: Reverse-engineer this codebase."),
            "{arch}"
        );
        assert!(arch.contains("saved as knowledge 'architecture'"), "{arch}");
        let build = discover
            .steps
            .iter()
            .find(|s| s.starts_with("**build**"))
            .unwrap();
        assert!(
            build.contains("the folder's `test` check must pass") && build.contains("Proves KB-2"),
            "{build}"
        );
        assert!(discover.steps.last().unwrap().contains("you sign off"));
        assert!(
            discover
                .needs
                .iter()
                .any(|n| n.contains("checks defined on it by its owner") && n.contains("test"))
        );

        let sdlc = outline("sdlc").unwrap();
        let verify = sdlc
            .steps
            .iter()
            .find(|s| s.starts_with("**verify**"))
            .unwrap();
        assert!(
            verify.contains("a member of squad #qa")
                && verify.contains("applies the commit of step impl"),
            "{verify}"
        );
        assert!(sdlc.needs.iter().any(|n| n.contains("#qa")));
        let spec = outline("spec").unwrap();
        let api = spec
            .steps
            .iter()
            .find(|s| s.starts_with("**api**"))
            .unwrap();
        assert!(
            api.contains("following the api-contract skill")
                && api.contains("the built-in `spec:spec`, `spec:api` checks must pass")
                && api.contains("applies the commit of step spec"),
            "{api}"
        );
        assert!(
            !spec.needs.iter().any(|n| n.contains("Full access")),
            "built-in checks need no full access: {:?}",
            spec.needs
        );
        assert!(spec.needs.iter().any(|n| n.contains("--worktrees")));
        let implement = outline("implement-spec").unwrap();
        let impl_ = &implement.steps[0];
        assert!(
            impl_.contains("the folder's `test`, `lint` checks and the built-in `spec:api`, `spec:trace` checks must pass"),
            "{impl_}"
        );
        let design = outline("design").unwrap();
        assert_eq!(design.claims.len(), 9);
        let pack = design
            .steps
            .iter()
            .find(|s| s.starts_with("**pack** (after plans)"))
            .unwrap();
        assert!(
            pack.contains("following the review-technical and review-product and review-leadership and review-customer skill")
                && pack.contains("`review:decks`"),
            "{pack}"
        );
        let lt = design.steps.last().unwrap();
        assert!(
            lt.starts_with("**lt-review** (after tech-review, security-review, privacy-review, product-review): you sign off"),
            "{lt}"
        );
        let rehearse = outline("rehearse").unwrap();
        let parallel = rehearse
            .steps
            .iter()
            .filter(|s| {
                s.contains("a member of squad #qa") && s.contains("stakeholder-simulation skill")
            })
            .count();
        assert_eq!(parallel, 6, "one stakeholder per step, all at once");
        let synthesis = rehearse
            .steps
            .iter()
            .find(|s| s.starts_with("**synthesis**"))
            .unwrap();
        assert!(
            synthesis.contains("the built-in `review:rehearsal` check must pass"),
            "{synthesis}"
        );
        assert!(!design.needs.iter().any(|n| n.contains("Full access")));
        assert!(
            sdlc.needs
                .iter()
                .any(|n| n.contains("Knowledge topics architecture, risks"))
        );
        for (name, _) in list() {
            let o = outline(name).unwrap();
            assert!(
                !o.steps.is_empty() && !o.claims.is_empty() && !o.needs.is_empty(),
                "{name}"
            );
            assert!(
                o.steps.iter().all(|s| !s.contains("PICKED")),
                "{name}: {:?}",
                o.steps
            );
        }
    }

    #[test]
    fn explaining_a_playbook_on_any_names_it_and_says_no_squad_is_created() {
        let sdlc = outline_with("sdlc", &vars(&[("reviewers", "any")])).unwrap();
        let verify = sdlc
            .steps
            .iter()
            .find(|s| s.starts_with("**verify**"))
            .unwrap();
        assert!(verify.contains("a member of squad #any"), "{verify}");
        let any = "A squad of reviewers: #any (built in: every peer on your allowlist, no \
                   squad to create)";
        assert!(sdlc.needs.iter().any(|n| n == any), "{:?}", sdlc.needs);
        // Others are named as they were, and only the values given are filled in.
        let qa = outline_with("sdlc", &vars(&[("peer", "alice")])).unwrap();
        assert!(qa.needs.iter().any(|n| n == "A squad of reviewers: #qa"));
        assert!(
            qa.steps[0].contains("@alice in the folder you pick"),
            "{:?}",
            qa.steps
        );
    }

    #[test]
    fn the_spec_kit_playbook_imports_the_spec_as_claims_and_knowledge() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let feature = fixtures.join("speckit/specs/001-photo-albums");
        let given = vars(&[
            ("spec", feature.to_str().unwrap()),
            ("peer", "alice"),
            ("reviewers", "review"),
        ]);
        let rendered = render_full(SPEC_IMPORT, &given).unwrap();
        let plan = crate::plan::Plan::parse(&rendered.text).unwrap();
        assert_eq!(plan.claims.len(), 7);
        assert_eq!(
            plan.steps[1].target,
            crate::plan::Target::Squad("review".into())
        );
        assert_eq!(rendered.knowledge[0].0, "spec-001-photo-albums");
        assert!(
            rendered.notes[0].starts_with("Spec Kit feature specs/001-photo-albums (Photo Albums): 5 claims proven by tests, 2 by sign-off; 1 of 5 tasks done"),
            "{:?}",
            rendered.notes
        );
        assert!(rendered.notes[1].starts_with("Warning: spec.md has 1 open question"));

        let dir = tempfile::tempdir().unwrap();
        let kb = crate::knowledge::KnowledgeBase::new(dir.path().join("knowledge"));
        assert_eq!(
            rendered.save_knowledge(&kb).unwrap(),
            ["spec-001-photo-albums"]
        );
        assert!(
            kb.read("spec-001-photo-albums")
                .unwrap()
                .contains("Create an album")
        );
        crate::knowledge::check_topics(&kb, &plan.steps[0].context).unwrap();

        // Without a profile to save the spec in, it can't be rendered.
        let err = render(SPEC_IMPORT, &given).unwrap_err().to_string();
        assert!(err.contains("proofkin spec import"), "{err}");
        // A folder with several specs says which.
        let several = vars(&[("spec", fixtures.to_str().unwrap()), ("peer", "alice")]);
        let err = render_full(SPEC_IMPORT, &several).unwrap_err();
        assert_eq!(
            err.downcast_ref::<crate::spec_import::SeveralSpecs>()
                .unwrap()
                .0
                .len(),
            2
        );
    }

    #[test]
    fn rendering_needs_required_values_and_rejects_bad_ones() {
        let err = render("sdlc", &vars(&[("peer", "alice")]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("needs: change"), "{err}");
        let err = render("discover", &BTreeMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("needs: peer"), "{err}");
        assert!(render("discover", &vars(&[("peer", "a b")])).is_err());
        assert!(render("sdlc", &vars(&[("peer", "a"), ("change", "x\ny")])).is_err());
        assert!(render("nope", &BTreeMap::new()).is_err());
        let text = render("discover", &vars(&[("peer", "bob"), ("folder", "repo")])).unwrap();
        assert!(text.contains("@bob:repo") && text.contains("approve @me"));
        let vars = variables("sdlc").unwrap();
        assert!(vars.contains(&("change".into(), None)));
        assert!(vars.contains(&("test".into(), Some("test"))));
        let err = render(
            "agent-factory",
            &super::tests::vars(&[("peer", "alice"), ("change", "Answers from the notes")]),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("needs: change_id"), "the agent's name: {err}");
    }

    /// The release playbook and its skill are built in and listed; the playbook drafts the
    /// notes from the list saved as knowledge, has them and the version signed off, bumps
    /// the version under the folder's build check and opens that work's pull request, and
    /// passes the plan check against a peer whose clone takes pull request steps.
    #[test]
    fn the_release_playbook_drafts_notes_signs_them_off_and_opens_the_version_bump() {
        use crate::llm::{Access, Provider};
        use crate::plan::Target;
        assert!(list().iter().any(|(name, _)| *name == "release"));
        let dir = tempfile::tempdir().unwrap();
        let skills = crate::skills::Skills::new(dir.path().join("skills"));
        assert!(
            skills
                .list()
                .iter()
                .any(|s| s.name == "release-notes" && s.source == "built-in")
        );
        let skill = skills.instructions(&["release-notes".into()]).unwrap();
        assert!(
            skill.contains("## <Title> (#<issue>, PR #<n>)")
                && skill.contains("Breaking changes and required actions come first")
                && skill.contains("a breaking change: the next major version"),
            "{skill}"
        );

        let text = render("release", &vars(&[("peer", "alice"), ("folder", "repo")])).unwrap();
        let plan = Plan::parse(&text).unwrap();
        let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["notes", "ok", "bump", "ship"]);
        let (notes, ok, bump, ship) = (
            &plan.steps[0],
            &plan.steps[1],
            &plan.steps[2],
            &plan.steps[3],
        );
        assert_eq!(
            notes.share, None,
            "the draft isn't part of the pull request"
        );
        assert_eq!(
            (notes.skills.clone(), notes.context.clone()),
            (
                vec!["release-notes".to_owned()],
                vec![RELEASE_LIST.to_owned()]
            )
        );
        assert!(ok.approve && ok.target == Target::Peer("me".into()));
        assert_eq!(ok.claims, ["RELEASE-1", "RELEASE-2"]);
        assert_eq!(bump.after, ["notes", "ok"]);
        assert_eq!(
            (bump.share.as_deref(), bump.checks.clone()),
            (Some("repo"), vec!["build".to_owned()])
        );
        assert!(ship.pr && !ship.merge_owner && ship.after == ["bump"]);
        assert_eq!(ship.share.as_deref(), Some("repo"));

        let alice = crate::agent::PeerInfo {
            name: "alice".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![
                crate::shares::ShareInfo {
                    name: crate::shares::DATA_SHARE.into(),
                    access: Access::WorkspaceWrite,
                    ..Default::default()
                },
                crate::shares::ShareInfo {
                    name: "repo".into(),
                    access: Access::Full,
                    checks: vec!["build".into()],
                    worktrees: true,
                    pull_requests: true,
                    ..Default::default()
                },
            ],
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        };
        let kb = crate::knowledge::KnowledgeBase::new(dir.path().join("kb"));
        let check = |kb: &crate::knowledge::KnowledgeBase| {
            crate::plan::preflight(
                &plan,
                std::slice::from_ref(&alice),
                &crate::plan::SquadStore::default(),
                kb,
                &skills,
                &crate::plan::Recipients::default(),
            )
        };
        let missing = check(&kb);
        assert!(
            missing
                .iter()
                .any(|p| p.error && p.message.contains("no topic 'release-changes'")),
            "the list must be saved first: {missing:?}"
        );
        kb.write("release-changes", "## Bug\n- Fix login (#7, PR #9)", "test")
            .unwrap();
        let problems = check(&kb);
        assert!(problems.iter().all(|p| !p.error), "{problems:?}");

        let outline = outline("release").unwrap();
        let ship = outline.steps.last().unwrap();
        assert!(
            ship.contains("opens the pull request of the work before it in the folder you pick")
                && ship.contains("once its CI passes"),
            "{ship}"
        );
        assert!(
            outline
                .needs
                .iter()
                .any(|n| n.contains("proofkin share pull-requests"))
                && outline
                    .needs
                    .iter()
                    .any(|n| n.contains("proofkin plans merge auto"))
                && outline
                    .needs
                    .iter()
                    .any(|n| n.contains("release-changes") && n.contains("release notes")),
            "{:?}",
            outline.needs
        );
    }

    fn peer_sharing(name: &str, checks: &[&str]) -> crate::agent::PeerInfo {
        use crate::llm::{Access, Provider};
        crate::agent::PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![
                crate::shares::ShareInfo {
                    name: crate::shares::DATA_SHARE.into(),
                    access: Access::WorkspaceWrite,
                    ..Default::default()
                },
                crate::shares::ShareInfo {
                    name: "app".into(),
                    access: Access::Full,
                    checks: checks.iter().map(|c| (*c).to_owned()).collect(),
                    worktrees: true,
                    pull_requests: true,
                    ..Default::default()
                },
            ],
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    /// The built-in e2e playbook: a model step following the e2e skill under the folder's
    /// e2e check, then the owner's acceptance; only the peer is left to pick.
    #[test]
    fn the_e2e_playbook_writes_playwright_tests_under_the_e2e_check() {
        let needed: Vec<String> = variables("e2e")
            .unwrap()
            .into_iter()
            .filter(|(_, default)| default.is_none())
            .map(|(var, _)| var)
            .collect();
        assert_eq!(needed, ["peer"]);
        let plan = Plan::parse(&render("e2e", &vars(&[("peer", "alice")])).unwrap()).unwrap();
        let write = &plan.steps[0];
        assert_eq!(write.skills, ["e2e"]);
        assert_eq!(write.checks, [crate::e2e::CHECK]);
        assert!(write.prompt.contains("keyboard"), "{}", write.prompt);
        assert!(plan.steps[1].approve);
        let skill = crate::skills::Skills::new(std::env::temp_dir().join("p2p-no-skills"))
            .instructions(&["e2e".to_owned()])
            .unwrap();
        for needed in ["AxeBuilder", "colorScheme", "toBeFocused", "screenshot"] {
            assert!(skill.contains(needed), "the e2e skill covers {needed}");
        }
    }

    /// The built-in perf playbook: a model step following the perf skill under the folder's
    /// perf check and the built-in check of its analysis, then the owner's acceptance; only
    /// the peer is left to pick.
    #[test]
    fn the_perf_playbook_writes_load_tests_and_an_analysis_under_the_perf_checks() {
        let needed: Vec<String> = variables("perf")
            .unwrap()
            .into_iter()
            .filter(|(_, default)| default.is_none())
            .map(|(var, _)| var)
            .collect();
        assert_eq!(needed, ["peer"]);
        let plan = Plan::parse(&render("perf", &vars(&[("peer", "alice")])).unwrap()).unwrap();
        let measure = &plan.steps[0];
        assert_eq!(measure.skills, ["perf"]);
        assert_eq!(measure.checks, [crate::perf::CHECK, crate::perf::ANALYSIS]);
        assert!(measure.prompt.contains("SLOs"), "{}", measure.prompt);
        assert!(plan.steps[1].approve);
        let skill = crate::skills::Skills::new(std::env::temp_dir().join("p2p-no-skills"))
            .instructions(&["perf".to_owned()])
            .unwrap();
        for needed in [
            "k6",
            "criterion",
            "handleSummary",
            "PROOFKIN_PERF_DIR",
            "perf/slos.json",
            "perf/analysis.md",
            "Slowest:",
        ] {
            assert!(skill.contains(needed), "the perf skill covers {needed}");
        }
    }

    /// The built-in develop-sdlc playbook: the change's issue on a model step under the
    /// quick checks, a squad's review, the last model step under all of CI's checks, the
    /// owner's acceptance, the pull request the boss merges once its CI passes, then the
    /// release's sign-off. Filled in, it passes the plan check against peers sharing the
    /// folder with those checks, and its issue has a repository to go to.
    #[test]
    fn the_develop_sdlc_playbook_passes_the_plan_check() {
        use crate::plan::{NamedIssue, Target};
        assert!(list().iter().any(|(name, _)| *name == "develop-sdlc"));
        let needed: Vec<String> = variables("develop-sdlc")
            .unwrap()
            .into_iter()
            .filter(|(_, default)| default.is_none())
            .map(|(var, _)| var)
            .collect();
        assert_eq!(needed, ["peer", "issue"]);
        let text = render("develop-sdlc", &vars(&[("peer", "alice"), ("issue", "#7")])).unwrap();
        let plan = Plan::parse(&text).unwrap();
        let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            ["build", "review", "finish", "accept", "pull", "release"]
        );
        let models: Vec<_> = plan.steps.iter().filter(|s| s.runs_model()).collect();
        assert_eq!(models[0].issue, Some(NamedIssue::Local(7)));
        for step in &models[..models.len() - 1] {
            assert_eq!(
                step.checks,
                ["fmt", "clippy"],
                "{}: the quick checks",
                step.id
            );
        }
        let last = models.last().unwrap();
        assert_eq!(
            (last.id.as_str(), last.checks.clone()),
            (
                "finish",
                vec![
                    "fmt".into(),
                    "clippy".into(),
                    "test".into(),
                    "claims".into()
                ]
            )
        );
        assert_eq!(plan.steps[1].target, Target::Squad("qa".into()));
        let pull = &plan.steps[4];
        assert!(
            pull.pr && !pull.merge_owner,
            "the boss merges once CI passes"
        );
        assert_eq!(crate::plan::pr_branch_sources(&plan, pull)[0].id, "finish");
        assert!(plan.steps[3].approve && plan.steps[5].approve);
        assert_eq!(plan.steps[5].after, ["pull"]);

        let dir = tempfile::tempdir().unwrap();
        let skills = crate::skills::Skills::new(dir.path().join("skills"));
        let kb = crate::knowledge::KnowledgeBase::new(dir.path().join("kb"));
        let mut squads = crate::plan::SquadStore::default();
        squads.set("qa", vec!["bob".into()]).unwrap();
        let ci = ["fmt", "clippy", "test", "claims"];
        let peers = [peer_sharing("alice", &ci), peer_sharing("bob", &ci)];
        let problems = crate::plan::preflight(
            &plan,
            &peers,
            &squads,
            &kb,
            &skills,
            &crate::plan::Recipients::default(),
        );
        assert!(problems.iter().all(|p| !p.error), "{problems:?}");
        crate::tracker::check_issue_destination(&plan, Some("owner/repo")).unwrap();

        let outline = outline("develop-sdlc").unwrap();
        assert!(
            outline.steps[0].starts_with(
                "**build**: the peer you pick in the folder you pick, following the \
                 implement-change skill: Make the change its issue asks for, with tests."
            ),
            "{:?}",
            outline.steps
        );
    }

    /// The documents' review (#1041): review-docs has a model write review/ai-review.md with
    /// the design-doc and code-review skills, under the built-in review:findings check; the
    /// improve-docs plan made from the picked findings names them, asks the owner first, and
    /// only then changes anything under the documents' checks and opens the pull request.
    #[test]
    fn the_docs_review_playbooks_review_under_the_findings_check_and_improve_after_approval() {
        let review = render(
            crate::docs_review::REVIEW_PLAYBOOK,
            &vars(&[("peer", "alice")]),
        )
        .unwrap();
        let plan = Plan::parse(&review).unwrap();
        let [step] = &plan.steps[..] else {
            panic!("{review}")
        };
        assert_eq!(step.checks, [crate::docs_review::CHECK]);
        assert_eq!(step.skills, ["design-doc", "code-review"]);
        assert!(
            step.prompt
                .contains("these documents with the code and the spec: all")
        );
        assert!(step.prompt.contains(crate::docs_review::REVIEW));

        let findings =
            crate::docs_review::parse(include_str!("../design-starter/review/ai-review.md"))
                .findings;
        let mut picked = crate::docs_review::improve_vars(&findings, &["F1", "F3"]).unwrap();
        picked.insert("peer".into(), "alice".into());
        let text = render(crate::docs_review::IMPROVE_PLAYBOOK, &picked).unwrap();
        let plan = Plan::parse(&text).unwrap();
        let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["ok", "improve", "ship"]);
        let (ok, improve, ship) = (&plan.steps[0], &plan.steps[1], &plan.steps[2]);
        assert!(ok.approve && ok.after.is_empty());
        assert_eq!(improve.after, ["ok"]);
        assert_eq!(improve.checks, ["design:arch", "spec:spec"]);
        assert!(ship.pr && ship.after == ["improve"]);
        for step in [ok, improve] {
            assert!(
                step.prompt.contains(&findings[0].named()),
                "{}",
                step.prompt
            );
            assert!(
                step.prompt.contains(&findings[2].named()),
                "{}",
                step.prompt
            );
            assert!(!step.prompt.contains("F2 ("), "{}", step.prompt);
        }
        // Without picked checks, every design check.
        let defaults = render(
            crate::docs_review::IMPROVE_PLAYBOOK,
            &vars(&[
                ("peer", "alice"),
                ("findings", "F1 (unclear, README.md): x"),
            ]),
        )
        .unwrap();
        assert!(
            defaults
                .contains("verify=design:arch,design:data,design:threats,design:tests,design:ops")
        );
    }

    /// A saved playbook is a plan with `{{var}}` placeholders under a new name and a
    /// description: it is listed, filled in like a built-in one, replaced only when asked,
    /// and removed; a built-in name, a bad variable or a plan that doesn't parse is refused.
    #[test]
    fn a_saved_playbook_is_checked_kept_and_filled_in_like_a_built_in_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playbooks.json");
        let book = |name: &str, text: &str| Saved {
            name: name.into(),
            description: " Fix a bug and sign it off ".into(),
            text: text.into(),
        };
        let text = "fix @{{peer}}:{{folder}} skill=implement-change Fix: {{change}}.\n\
                    ok after fix approve @{{approver}} Ship it?";
        assert!(!save(&path, book("fix-bug", text), false).unwrap());
        let all = saved(&path).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].description, "Fix a bug and sign it off");
        assert_eq!(
            variables_in("fix-bug", &all[0].text),
            [
                ("peer".into(), None),
                ("folder".into(), Some("app")),
                ("change".into(), None),
                ("approver".into(), Some("me")),
            ]
        );
        let plan = render_text(
            "fix-bug",
            text,
            &vars(&[("peer", "bob"), ("change", "the login bug")]),
        )
        .unwrap();
        assert!(plan.starts_with("fix @bob:app skill=implement-change Fix: the login bug."));
        let err = render_text("fix-bug", text, &vars(&[("peer", "bob")])).unwrap_err();
        assert!(err.to_string().contains("needs: change"), "{err}");
        let outline = outline_of("fix-bug", text, &BTreeMap::new()).unwrap();
        assert!(
            outline.steps[0].contains("the peer you pick"),
            "{:?}",
            outline
        );

        let err = save(&path, book("fix-bug", "x @bob:app Other"), false).unwrap_err();
        assert!(err.downcast_ref::<AlreadySaved>().is_some(), "{err}");
        assert!(save(&path, book("fix-bug", "x @bob:app Other"), true).unwrap());
        assert_eq!(
            find_saved(&path, "fix-bug").unwrap().unwrap().text,
            "x @bob:app Other"
        );
        for (name, text, says) in [
            ("sdlc", text, "built-in"),
            ("Fix Bug", text, "lowercase"),
            ("other", "fix @{{a b}}:app Fix", "isn't a variable"),
            ("other", "fix @{{peer}:app Fix", "unclosed"),
            (
                "other",
                "fix after nothing @bob:app Fix",
                "doesn't read as a plan",
            ),
        ] {
            let err = save(&path, book(name, text), false)
                .unwrap_err()
                .to_string();
            assert!(err.contains(says), "{name}: {err}");
        }
        assert!(remove_saved(&path, "fix-bug").unwrap());
        assert!(!remove_saved(&path, "fix-bug").unwrap());
        assert!(saved(&path).unwrap().is_empty());
    }
}
