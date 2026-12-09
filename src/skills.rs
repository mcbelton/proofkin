//! Skills: reusable instructions for agents (how to bootstrap a project, review
//! security, debug an incident, ...). A plan step names them with `skill=a,b` and
//! the boss puts their text in the step's prompt, so every peer gets the same
//! procedure whichever provider runs it. Built-in skills ship with proofkin
//! (`skills/*.md`); a profile's own skills (`<profile>/skills/<name>.md`) are added
//! to them and replace built-ins of the same name. Enabled plugins add theirs
//! (`SKILL.md`): by name when no other skill has it, always as `<plugin>.<skill>`.
//! A repository's own skills (`.proofkin/skills/<name>.md`, versioned with its code) go
//! with every model task in its folder, on the worker that runs it, and replace the
//! requester's skill of the same name unless that is a profile skill whose front matter
//! says `overrides: repository` (see [`crate::repository_skills`] and `docs/skills.md`).
//! A step in a linked repository's folder may name one that no other skill has: the boss
//! finds it in the repository's clone and sends the name alone ([`Skills::sections_in`]).
//!
//! A skill is Markdown with front matter:
//!
//! ```text
//! ---
//! name: security-review
//! description: Security review of a change against common vulnerability classes
//! ---
//! # Security review
//! ...
//! ```
//!
//! A profile's own skills have a sharing scope (see [`crate::knowledge::scope`]): a step's
//! `skill=` puts one in the prompt of the peer that runs the step only within it, and a private
//! one never ([`Skills::step_sections`]). Built-in, plugin and repository skills go wherever a
//! step names them.
//!
//! An agent is a role a plan step can take (`agent=name`): Markdown instructions with
//! front matter naming the skills it follows and the MCP servers it uses, the layout
//! of GitHub Copilot and Claude Code agents (`tools` and `model` are left out: what a
//! step may do is set by the folder's owner, and the peer picks its model):
//!
//! ```text
//! ---
//! name: security-reviewer
//! description: Reviews a change for security problems
//! skills: [security-review, code-review]
//! mcp-servers: [semgrep]
//! ---
//! You review changes the way a security engineer would...
//! ```
//!
//! A profile's own agents live in `<profile>/agents/<name>.md`; enabled plugins add
//! theirs (`agents/*.md`), by name when no other agent has it, always as
//! `<plugin>.<agent>`. A plugin agent's skills are its plugin's skills first.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::knowledge::scope::{self, Kind, Part, Scope, ScopeStore, Sharing, Span};
use crate::profile::validate_name;

/// The longest skill read from a file (it goes into prompts).
pub(crate) const MAX_SKILL_BYTES: u64 = 64 * 1024;

const BUILT_IN: &[(&str, &str)] = &[
    (
        "bootstrap-project",
        include_str!("../skills/bootstrap-project.md"),
    ),
    (
        "reverse-engineer",
        include_str!("../skills/reverse-engineer.md"),
    ),
    (
        "build-run-discovery",
        include_str!("../skills/build-run-discovery.md"),
    ),
    ("risk-review", include_str!("../skills/risk-review.md")),
    ("design-doc", include_str!("../skills/design-doc.md")),
    (
        "implement-change",
        include_str!("../skills/implement-change.md"),
    ),
    ("code-review", include_str!("../skills/code-review.md")),
    (
        "security-review",
        include_str!("../skills/security-review.md"),
    ),
    (
        "privacy-review",
        include_str!("../skills/privacy-review.md"),
    ),
    (
        "compliance-check",
        include_str!("../skills/compliance-check.md"),
    ),
    ("ops-insights", include_str!("../skills/ops-insights.md")),
    ("tsg-writing", include_str!("../skills/tsg-writing.md")),
    (
        "incident-debugging",
        include_str!("../skills/incident-debugging.md"),
    ),
    ("write-spec", include_str!("../skills/write-spec.md")),
    (
        "agent-blueprint",
        include_str!("../skills/agent-blueprint.md"),
    ),
    ("agent-evals", include_str!("../skills/agent-evals.md")),
    ("api-contract", include_str!("../skills/api-contract.md")),
    ("prototype-ux", include_str!("../skills/prototype-ux.md")),
    (
        "spec-to-claims",
        include_str!("../skills/spec-to-claims.md"),
    ),
    (
        "architecture-design",
        include_str!("../skills/architecture-design.md"),
    ),
    ("adr", include_str!("../skills/adr.md")),
    ("data-design", include_str!("../skills/data-design.md")),
    (
        "threat-modeling",
        include_str!("../skills/threat-modeling.md"),
    ),
    ("test-strategy", include_str!("../skills/test-strategy.md")),
    (
        "operability-design",
        include_str!("../skills/operability-design.md"),
    ),
    (
        "review-technical",
        include_str!("../skills/review-technical.md"),
    ),
    (
        "review-product",
        include_str!("../skills/review-product.md"),
    ),
    (
        "review-leadership",
        include_str!("../skills/review-leadership.md"),
    ),
    (
        "review-customer",
        include_str!("../skills/review-customer.md"),
    ),
    (
        "stakeholder-simulation",
        include_str!("../skills/stakeholder-simulation.md"),
    ),
    (
        "feedback-synthesis",
        include_str!("../skills/feedback-synthesis.md"),
    ),
    ("release-notes", include_str!("../skills/release-notes.md")),
    ("release-batch", include_str!("../skills/release-batch.md")),
    ("diagnose", include_str!("../skills/diagnose.md")),
    ("split-move", include_str!("../skills/split-move.md")),
    ("e2e", include_str!("../skills/e2e.md")),
    ("perf", include_str!("../skills/perf.md")),
    (
        "production-readiness",
        include_str!("../skills/production-readiness.md"),
    ),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    /// `built-in`, `profile` or `plugin`.
    pub source: &'static str,
    /// The plugin it comes from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

/// A skill as a step's prompt carries it (`### Skill: <name>` and its text), so the worker
/// finds it there: a skill of the same name in the folder's repository takes its place,
/// unless its owner says it overrides the repository's (see [`crate::repository_skills`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSection {
    pub name: String,
    /// Its text's length in bytes, after its `### Skill: <name>` line.
    pub len: usize,
    /// Its text's SHA-256.
    pub sha256: String,
    /// It is a profile skill whose front matter says `overrides: repository`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overrides_repository: bool,
}

/// Whether a skill's front matter says it overrides a repository's skill of its name
/// (`overrides: repository`).
fn overrides_repository(text: &str) -> bool {
    front_matter(text)
        .0
        .get("overrides")
        .is_some_and(|v| v.iter().any(|v| v.eq_ignore_ascii_case("repository")))
}

/// A skill of an enabled plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSkillRef {
    pub plugin: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// The skills [`Skills::step_sections`] puts in a plan step's prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepSkills {
    /// Their sections, as [`Skills::sections_in`] gives them but for the private profile
    /// skills.
    pub text: String,
    /// Where each skill in `text` is, for the worker.
    pub sections: Vec<SkillSection>,
    /// Each profile skill named, with its scope and where its section is in `text`: none for
    /// a private one, which no step's prompt has.
    pub parts: Vec<Part>,
}

/// Reads a skill to import: a `SKILL.md`, a folder with one, or a Markdown file.
/// Returns its name (from its front matter, else its folder or file name) and text.
pub fn read_skill_file(path: &Path) -> Result<(String, String)> {
    let file = if path.is_dir() {
        path.join("SKILL.md")
    } else {
        path.to_path_buf()
    };
    let meta = std::fs::metadata(&file).with_context(|| {
        format!(
            "{} has no SKILL.md or isn't a Markdown file",
            path.display()
        )
    })?;
    if meta.len() > MAX_SKILL_BYTES {
        bail!(
            "{} is over 64 KB; skills go into prompts, keep them short",
            file.display()
        );
    }
    let text =
        std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let text = text.trim_start_matches('\u{feff}').to_owned();
    let fallback = if file.file_name().is_some_and(|n| n == "SKILL.md") {
        file.parent().and_then(|p| p.file_name())
    } else {
        file.file_stem()
    }
    .and_then(|n| n.to_str())
    .unwrap_or_default()
    .to_owned();
    let name = front_matter_name(&text).unwrap_or(fallback);
    validate_name(&name)
        .with_context(|| format!("the skill's name {name:?} isn't usable; rename it"))?;
    Ok((name, text))
}

/// The `name:` in a skill's front matter, if it has one.
pub fn front_matter_name(text: &str) -> Option<String> {
    text.trim_start_matches('\u{feff}')
        .strip_prefix("---")
        .and_then(|r| r.split_once("\n---"))
        .and_then(|(head, _)| {
            head.lines()
                .find_map(|l| l.strip_prefix("name:"))
                .map(|n| n.trim().trim_matches(['"', '\'']).to_owned())
        })
        .filter(|n| !n.is_empty())
}

/// Splits front matter from the body; returns (description, body).
pub(crate) fn parse(text: &str) -> (String, &str) {
    let Some(rest) = text.strip_prefix("---") else {
        return (String::new(), text);
    };
    let Some((head, body)) = rest.split_once("\n---") else {
        return (String::new(), text);
    };
    let description = head
        .lines()
        .find_map(|l| l.strip_prefix("description:"))
        .map(|d| d.trim().to_owned())
        .unwrap_or_default();
    (description, body.trim_start_matches(['\r', '\n']))
}

/// Front matter as `key -> values`, and the body after it. A value is `key: value`
/// (a list for list keys: `[a, b]` or `a, b`), or a block under the key: `- item`
/// lines, or a map whose keys are the values (`mcp-servers:` with a server per key).
pub fn front_matter(text: &str) -> (BTreeMap<String, Vec<String>>, &str) {
    const ONE_VALUE: &[&str] = &["name", "description", "model"];
    let text = text.trim_start_matches('\u{feff}');
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some((head, body)) = text
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
    else {
        return (fields, text);
    };
    let unquote = |v: &str| v.trim().trim_matches(['"', '\'']).trim().to_owned();
    let list = |v: &str| -> Vec<String> {
        v.split(',')
            .map(unquote)
            .filter(|v| !v.is_empty())
            .collect()
    };
    let mut key: Option<String> = None;
    let mut indent_of_block: Option<usize> = None;
    for line in head.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        // A list may sit at the key's own indent (`skills:` then `- a`).
        if indent == 0 && !trimmed.starts_with('-') {
            indent_of_block = None;
            key = None;
            let Some((k, v)) = trimmed.split_once(':') else {
                continue;
            };
            let (k, v) = (k.trim().to_owned(), v.trim());
            let values = if let Some(inner) = v.strip_prefix('[').and_then(|v| v.strip_suffix(']'))
            {
                list(inner)
            } else if v.is_empty() {
                Vec::new()
            } else if ONE_VALUE.contains(&k.as_str()) {
                vec![unquote(v)]
            } else {
                list(v)
            };
            fields.insert(k.clone(), values);
            key = Some(k);
        } else if let Some(k) = &key {
            if indent_of_block.is_some_and(|i| indent > i) {
                continue;
            }
            indent_of_block = Some(indent);
            let entry = fields.entry(k.clone()).or_default();
            if let Some(item) = trimmed.strip_prefix('-') {
                entry.push(unquote(item));
            } else if let Some((map_key, _)) = trimmed.split_once(':') {
                entry.push(unquote(map_key));
            }
        }
    }
    // The body starts on the line after the closing `---`.
    let body = body.split_once('\n').map_or("", |(_, rest)| rest);
    (fields, body.trim_start_matches(['\r', '\n']))
}

/// A role a plan step can take: its instructions, the skills it follows and the MCP
/// servers it uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentDef {
    pub name: String,
    pub description: String,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    pub instructions: String,
    /// The model its file names (`model:`), for steps with it that name none (if their
    /// peer allows it); `inherit`, and names that aren't model names, are left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `profile`, `factory` or `plugin`.
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// For a factory agent: the release it is (its active one, or the one named).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// For a deprecated factory agent: what plans should use instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
    /// What its file has that isn't used here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Reads an agent file: its front matter (name, description, skills, MCP servers) and
/// instructions. `fallback` names it when the front matter doesn't.
pub fn parse_agent(text: &str, fallback: &str) -> Result<AgentDef> {
    let (fields, body) = front_matter(text);
    let one = |key: &str| {
        fields
            .get(key)
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_default()
    };
    let name = Some(one("name"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fallback.to_owned());
    validate_name(&name)
        .with_context(|| format!("the agent's name {name:?} isn't usable; rename it"))?;
    let skills: Vec<String> = ["skills", "skill"]
        .iter()
        .flat_map(|k| fields.get(*k).cloned().unwrap_or_default())
        .collect();
    let mcp: Vec<String> = ["mcp-servers", "mcpServers", "mcp"]
        .iter()
        .flat_map(|k| fields.get(*k).cloned().unwrap_or_default())
        .collect();
    for (what, names) in [("skill", &skills), ("MCP server", &mcp)] {
        if let Some(bad) = names.iter().find(|n| validate_name(n).is_err()) {
            bail!("agent '{name}' names the {what} {bad:?}, which isn't a usable name");
        }
    }
    let mut notes = Vec::new();
    if fields.contains_key("tools") {
        notes.push(
            "its tools list is left out: what a step may do is set by the folder's owner".into(),
        );
    }
    let model = match one("model").trim() {
        "" => None,
        m if m.eq_ignore_ascii_case("inherit") => None,
        m if crate::models::check_name(m).is_ok() => Some(m.to_owned()),
        m => {
            notes.push(format!("its model {m:?} isn't a model name: left out"));
            None
        }
    };
    let instructions = body.trim().to_owned();
    if instructions.is_empty() {
        bail!("agent '{name}' has no instructions after its front matter");
    }
    Ok(AgentDef {
        name,
        description: one("description"),
        skills,
        mcp,
        instructions,
        model,
        source: "profile",
        plugin: None,
        version: None,
        deprecated: None,
        notes,
    })
}

/// An agent of an enabled plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginAgentRef {
    pub plugin: String,
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Skills {
    dir: PathBuf,
    plugins: Vec<PluginSkillRef>,
    /// The profile's own agents, next to its skills (`<profile>/agents`).
    agents_dir: PathBuf,
    plugin_agents: Vec<PluginAgentRef>,
    /// The profile's agent factory: its agents' releases (see [`crate::factory::release`]).
    factory: Option<crate::factory::FactoryStore>,
    /// Where the profile's linked repositories are listed (see [`Skills::with_linked_repos`]).
    linked_repos: Option<PathBuf>,
}

/// What a step's folder has of its repository's own skills, for [`Skills::sections_in`].
#[derive(Default)]
struct FolderSkills {
    /// The skills the clone of the repository linked as the folder keeps.
    names: Vec<String>,
    /// What an error about a name none of the sources has says of them (see [`missing`]).
    checked: String,
}

/// The error for skill `name` when no source has it: built-in, profile and plugin skills,
/// then `repository`, what the step's folder's repository skills were (see [`FolderSkills`]).
fn missing(name: &str, repository: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "there is no skill '{name}': no built-in, profile or plugin skill has that name \
         (see proofkin skill list){repository}"
    )
}

impl Skills {
    /// The skills (and agents) of a profile whose own skills live in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self {
            agents_dir: dir.with_file_name("agents"),
            dir,
            plugins: Vec::new(),
            plugin_agents: Vec::new(),
            factory: None,
            linked_repos: None,
        }
    }

    /// With the repositories linked to the profile, listed in `repos` (its `repos.json`, see
    /// [`crate::github::RepoStore`]): a step in one's folder may name a skill that only the
    /// repository keeps in `.proofkin/skills/`, as its clone here has it (see
    /// [`Skills::sections_in`]).
    pub fn with_linked_repos(mut self, repos: impl Into<PathBuf>) -> Self {
        self.linked_repos = Some(repos.into());
        self
    }

    /// With the released agents of the profile's agent factory, after its own agents and
    /// before its plugins'.
    pub fn with_factory(mut self, store: crate::factory::FactoryStore) -> Self {
        self.factory = Some(store);
        self
    }

    /// With the agents of enabled plugins: (plugin, agent, its file).
    pub fn with_plugin_agents(mut self, agents: Vec<(String, String, PathBuf)>) -> Self {
        self.plugin_agents = agents
            .into_iter()
            .map(|(plugin, name, path)| PluginAgentRef { plugin, name, path })
            .collect();
        self
    }

    /// With the skills of enabled plugins: (plugin, skill, its `SKILL.md`).
    pub fn with_plugins(
        mut self,
        skills: Vec<(String, crate::plugins::PluginSkill, PathBuf)>,
    ) -> Self {
        self.plugins = skills
            .into_iter()
            .map(|(plugin, s, path)| PluginSkillRef {
                plugin,
                name: s.name,
                description: s.description,
                path,
            })
            .collect();
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where its owner's sharing of the profile's skills is kept (see
    /// [`crate::knowledge::scope`]).
    fn scope_path(&self) -> PathBuf {
        self.dir.join(scope::FILE)
    }

    /// What its owner set for the profile's skills' sharing.
    pub fn scopes(&self) -> Result<ScopeStore> {
        ScopeStore::load(&self.scope_path())
            .context("what the profile's skills may be shared with can't be read")
    }

    /// Profile skill `name`'s sharing now; none for a built-in or plugin skill, which goes
    /// wherever a step names it.
    pub fn sharing(&self, name: &str) -> Result<Option<Sharing>> {
        if self.own(name).is_none() {
            return Ok(None);
        }
        Ok(Some(scope::skill_sharing(self.scopes()?.get(name))))
    }

    /// Gives profile skill `name` the scope `scope`, as its owner says; returns its sharing
    /// now. Only the profile's own skills have scopes.
    pub fn set_scope(&self, name: &str, scope: Scope) -> Result<Sharing> {
        if self.own(name).is_none() {
            bail!(
                "'{name}' isn't a skill of your own: only your own skills have a scope; built-in \
                 and plugin skills go with every step that names them"
            );
        }
        ScopeStore::update(&self.scope_path(), |store| {
            let record = store.records.entry(name.to_owned()).or_default();
            record.scope = Some(scope);
            Ok(scope::skill_sharing(Some(record)))
        })
    }

    fn own(&self, name: &str) -> Option<String> {
        validate_name(name).ok()?;
        std::fs::read_to_string(self.dir.join(format!("{name}.md"))).ok()
    }

    fn built_in(name: &str) -> Option<&'static str> {
        BUILT_IN.iter().find(|(n, _)| *n == name).map(|(_, t)| *t)
    }

    /// The plugin skill `name` refers to: `<plugin>.<skill>`, or a short name no
    /// built-in or profile skill has.
    fn plugin(&self, name: &str) -> Option<&PluginSkillRef> {
        self.plugins
            .iter()
            .find(|s| format!("{}.{}", s.plugin, s.name) == name)
            .or_else(|| self.plugins.iter().find(|s| s.name == name))
    }

    /// The skill's full text (front matter included): the profile's own, else the built-in,
    /// else an enabled plugin's. A name none of them has fails, naming the sources checked.
    pub fn text(&self, name: &str) -> Result<String> {
        self.found(name)?.ok_or_else(|| missing(name, ""))
    }

    /// [`Skills::text`], or None when no built-in, profile or plugin skill has `name`.
    fn found(&self, name: &str) -> Result<Option<String>> {
        if let Some(text) = self.own(name) {
            return Ok(Some(text));
        }
        if let Some(text) = Self::built_in(name) {
            return Ok(Some(text.to_owned()));
        }
        let Some(skill) = self.plugin(name) else {
            return Ok(None);
        };
        let meta = std::fs::metadata(&skill.path).with_context(|| {
            format!(
                "skill '{name}' of plugin '{}' is missing; update the plugin",
                skill.plugin
            )
        })?;
        if meta.len() > MAX_SKILL_BYTES {
            bail!("skill '{name}' of plugin '{}' is over 64 KB", skill.plugin);
        }
        std::fs::read_to_string(&skill.path)
            .with_context(|| format!("reading skill '{name}' of plugin '{}'", skill.plugin))
            .map(Some)
    }

    /// The skills the clone of the repository linked as `folder` keeps in
    /// `.proofkin/skills/` (see [`crate::repository_skills::load`]), read as the plan
    /// drafter reads its plan conventions ([`crate::plan::conventions::Linked::load`]).
    fn folder_skills(&self, folder: Option<&str>) -> FolderSkills {
        use crate::repository_skills::DIR;
        let Some(folder) = folder else {
            return FolderSkills::default();
        };
        let none = |checked: String| FolderSkills {
            names: Vec::new(),
            checked,
        };
        let store = match &self.linked_repos {
            Some(path) => match crate::github::RepoStore::load(path) {
                Ok(store) => store,
                Err(e) => {
                    return none(format!(
                        ", and the repository skills ({DIR}/) of folder '{folder}' weren't \
                         checked: the linked repositories can't be read: {e:#}"
                    ));
                }
            },
            None => crate::github::RepoStore::default(),
        };
        let Some(repo) = store.repos.iter().find(|r| r.name == folder) else {
            return none(format!(
                ", and no repository is linked as folder '{folder}', so there are no \
                 repository skills ({DIR}/) to check"
            ));
        };
        let loaded = crate::repository_skills::load(&repo.path);
        let mut checked = format!(
            ", and the clone of {}, the repository linked as folder '{folder}', has none in \
             {DIR}/",
            repo.slug
        );
        if !loaded.left_out.is_empty() {
            checked += &format!(" (left out there: {})", loaded.left_out.join("; "));
        }
        FolderSkills {
            names: loaded.skills.into_iter().map(|s| s.name).collect(),
            checked,
        }
    }

    pub fn list(&self) -> Vec<SkillInfo> {
        let mut skills: Vec<SkillInfo> = BUILT_IN
            .iter()
            .map(|(name, text)| SkillInfo {
                name: (*name).to_owned(),
                description: parse(text).0,
                source: "built-in",
                plugin: None,
            })
            .collect();
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|_| path.extension().is_some_and(|e| e == "md"))
                    .filter(|n| validate_name(n).is_ok())
                else {
                    continue;
                };
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                skills.retain(|s| s.name != name);
                skills.push(SkillInfo {
                    name: name.to_owned(),
                    description: parse(&text).0,
                    source: "profile",
                    plugin: None,
                });
            }
        }
        for skill in &self.plugins {
            let short_taken = skills.iter().any(|s| s.name == skill.name);
            skills.push(SkillInfo {
                name: if short_taken {
                    format!("{}.{}", skill.plugin, skill.name)
                } else {
                    skill.name.clone()
                },
                description: skill.description.clone(),
                source: "plugin",
                plugin: Some(skill.plugin.clone()),
            });
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        skills
    }

    /// Adds or replaces a profile skill.
    pub fn add(&self, name: &str, text: &str) -> Result<()> {
        validate_name(name).context("invalid skill name")?;
        if text.trim().is_empty() {
            bail!("the skill is empty");
        }
        if text.len() as u64 > MAX_SKILL_BYTES {
            bail!("the skill is over 64 KB; skills go into prompts, keep them short");
        }
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join(format!("{name}.md")), text)?;
        Ok(())
    }

    /// Removes a profile skill (built-ins can't be removed, only replaced; a
    /// plugin's go with their plugin).
    pub fn remove(&self, name: &str) -> Result<bool> {
        validate_name(name).context("invalid skill name")?;
        match std::fs::remove_file(self.dir.join(format!("{name}.md"))) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(skill) = self.plugin(name) {
                    bail!(
                        "skill '{name}' comes with plugin '{}': turn the plugin off or remove it",
                        skill.plugin
                    );
                }
                if Self::built_in(name).is_some() {
                    bail!("'{name}' is built in: it can be replaced (skill add) but not removed");
                }
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The instructions for a prompt: each skill's body under a heading.
    pub fn instructions(&self, names: &[String]) -> Result<String> {
        self.instructions_in(names, None)
    }

    /// [`Skills::instructions`] for a step in `folder` (see [`Skills::sections_in`]).
    pub fn instructions_in(&self, names: &[String], folder: Option<&str>) -> Result<String> {
        Ok(self.sections_in(names, folder)?.0)
    }

    /// [`Skills::instructions`], with where each skill is in them for the worker.
    pub fn sections(&self, names: &[String]) -> Result<(String, Vec<SkillSection>)> {
        self.sections_in(names, None)
    }

    /// [`Skills::sections`] for a step in `folder`. A name that no built-in, profile or plugin
    /// skill has, but the repository linked as `folder` keeps (see
    /// [`Skills::with_linked_repos`]), gets no text or section: the worker that runs the step
    /// puts the repository's skill in its prompt (see [`crate::repository_skills`]). A name
    /// no source has fails, naming each source checked.
    pub fn sections_in(
        &self,
        names: &[String],
        folder: Option<&str>,
    ) -> Result<(String, Vec<SkillSection>)> {
        let found = self.gather(names, folder, None)?;
        Ok((found.text, found.sections))
    }

    /// [`Skills::sections_in`] for a plan step's prompt: a private profile skill is left out,
    /// and each profile skill is named with its scope and where its section is, so the step's
    /// send leaves it out of the prompt of a peer outside its scope (see
    /// [`crate::knowledge::scope`]). Sharing that can't be read is an error.
    pub fn step_sections(&self, names: &[String], folder: Option<&str>) -> Result<StepSkills> {
        let scopes = self.scopes()?;
        self.gather(names, folder, Some(&scopes))
    }

    /// The sections of the skills `names`, for a step in `folder`; with `scopes`, its profile
    /// skills named as parts, the private ones left out.
    fn gather(
        &self,
        names: &[String],
        folder: Option<&str>,
        scopes: Option<&ScopeStore>,
    ) -> Result<StepSkills> {
        let mut found = StepSkills::default();
        // The folder's repository skills, read once a name needs them.
        let mut in_folder: Option<FolderSkills> = None;
        for name in names {
            // Only the owner's own skills may override a repository's.
            let own = self.own(name);
            let full = match &own {
                Some(own) => own.clone(),
                None => match self.found(name)? {
                    Some(full) => full,
                    None => {
                        let repository =
                            in_folder.get_or_insert_with(|| self.folder_skills(folder));
                        if !repository.names.contains(name) {
                            return Err(missing(name, &repository.checked));
                        }
                        continue;
                    }
                },
            };
            let body = parse(&full).1.trim();
            let section = format!("\n### Skill: {name}\n{body}\n");
            if let (Some(_), Some(scopes)) = (&own, scopes) {
                let sharing = scope::skill_sharing(scopes.get(name));
                let mut part = Part::of(Kind::Skill, name, sharing.scope, body);
                let private = part.scope == Scope::Private;
                if !private {
                    part.at = Some(Span {
                        start: found.text.len(),
                        len: section.len(),
                    });
                }
                found.parts.push(part);
                if private {
                    continue;
                }
            }
            found.text += &section;
            found.sections.push(SkillSection {
                name: name.clone(),
                len: body.len(),
                sha256: crate::evidence::sha256_hex(body.as_bytes()),
                overrides_repository: own.as_deref().is_some_and(overrides_repository),
            });
        }
        Ok(found)
    }

    /// A file that goes into prompts, at most 64 KB.
    fn read_prompt_file(path: &Path, what: &str) -> Result<String> {
        let meta = std::fs::metadata(path).with_context(|| format!("{what} is missing"))?;
        if meta.len() > MAX_SKILL_BYTES {
            bail!("{what} is over 64 KB; it goes into prompts, keep it short");
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {what}"))?;
        Ok(text.trim_start_matches('\u{feff}').to_owned())
    }

    fn own_agent(&self, name: &str) -> Option<PathBuf> {
        validate_name(name).ok()?;
        Some(self.agents_dir.join(format!("{name}.md"))).filter(|p| p.is_file())
    }

    /// The plugin agent `name` refers to: `<plugin>.<agent>`, or a short name no
    /// profile agent has.
    fn plugin_agent(&self, name: &str) -> Option<&PluginAgentRef> {
        self.plugin_agents
            .iter()
            .find(|a| format!("{}.{}", a.plugin, a.name) == name)
            .or_else(|| {
                (self.own_agent(name).is_none())
                    .then(|| self.plugin_agents.iter().find(|a| a.name == name))
                    .flatten()
            })
    }

    /// The agent `name` refers to (named so): the profile's own, else the factory's active
    /// release of it, else a plugin's; `name@version` is that release of a factory agent. A
    /// plugin agent's skills are its plugin's skills when it has one by that name. A retired
    /// factory agent is refused, with its replacement.
    pub fn agent(&self, name: &str) -> Result<AgentDef> {
        if let Some((base, version)) = name.split_once('@') {
            return self.factory_agent(base, Some(version))?.ok_or_else(|| {
                anyhow::anyhow!("there is no factory agent '{base}' (see proofkin factory list)")
            });
        }
        if let Some(path) = self.own_agent(name) {
            let mut def = parse_agent(
                &Self::read_prompt_file(&path, &format!("agent '{name}'"))?,
                name,
            )?;
            def.name = name.to_owned();
            return Ok(def);
        }
        if let Some(def) = self.factory_agent(name, None)? {
            return Ok(def);
        }
        let Some(a) = self.plugin_agent(name) else {
            bail!("there is no agent '{name}' (see proofkin agent list)");
        };
        let what = format!("agent '{name}' of plugin '{}'", a.plugin);
        let text = Self::read_prompt_file(&a.path, &what).context("update the plugin")?;
        let mut def = parse_agent(&text, &a.name)?;
        def.name = name.to_owned();
        def.skills = def
            .skills
            .into_iter()
            .map(|s| {
                if self
                    .plugins
                    .iter()
                    .any(|p| p.plugin == a.plugin && p.name == s)
                {
                    format!("{}.{s}", a.plugin)
                } else {
                    s
                }
            })
            .collect();
        def.source = "plugin";
        def.plugin = Some(a.plugin.clone());
        Ok(def)
    }

    /// Factory agent `name`'s release `version` (its active one by default), verified: its
    /// agent file's instructions with its skills', the MCP servers it asks for and the model
    /// it was released on. `None`: the factory has no such agent, or it has no active
    /// release. A retired agent, an unknown version and a release that doesn't verify are
    /// errors.
    fn factory_agent(&self, name: &str, version: Option<&str>) -> Result<Option<AgentDef>> {
        use crate::factory::release;
        let Some(store) = &self.factory else {
            return Ok(None);
        };
        if validate_name(name).is_err() {
            return Ok(None);
        }
        let Some(state) = store.state(name)? else {
            return Ok(None);
        };
        let note = crate::factory::lifecycle::plan_note(&state);
        if let Some((true, why)) = &note {
            bail!("{why}");
        }
        let version = match (version, &state.active_version) {
            (Some(v), _) => v.to_owned(),
            (None, Some(v)) => v.clone(),
            (None, None) => return Ok(None),
        };
        let found = release::load(store, name, &version)?;
        if found.state != release::ReleaseState::Released {
            bail!(
                "release {version} of {name} is {}: plans use released releases",
                found.state
            );
        }
        let build = release::build_of(store, name, &version)?;
        let model = found
            .manifest
            .model
            .chosen
            .model
            .clone()
            .filter(|m| crate::models::check_name(m).is_ok());
        Ok(Some(AgentDef {
            name: name.to_owned(),
            description: found.manifest.purpose.clone(),
            skills: Vec::new(),
            mcp: found
                .manifest
                .capabilities
                .mcp
                .iter()
                .map(|m| m.server.clone())
                .collect(),
            instructions: release::body(&build)?,
            model,
            source: "factory",
            plugin: None,
            version: Some(version),
            deprecated: note.map(|(_, why)| why),
            notes: Vec::new(),
        }))
    }

    /// The factory's agents plans can use: each one's active release.
    fn factory_agents(&self) -> Vec<AgentDef> {
        let Some(store) = &self.factory else {
            return Vec::new();
        };
        store
            .names()
            .unwrap_or_default()
            .iter()
            .filter_map(|name| self.factory_agent(name, None).ok().flatten())
            .collect()
    }

    /// Every agent: the profile's own, the factory's, then plugins' (by short name
    /// when no other agent has it). One that can't be read is left out.
    pub fn agents(&self) -> Vec<AgentDef> {
        self.list_agents(true)
    }

    /// The profile's and plugins' agents, without loading unrelated factory releases.
    pub(crate) fn non_factory_agents(&self) -> Vec<AgentDef> {
        self.list_agents(false)
    }

    fn list_agents(&self, include_factory: bool) -> Vec<AgentDef> {
        let mut names: Vec<String> = std::fs::read_dir(&self.agents_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                path.extension().is_some_and(|x| x == "md").then_some(())?;
                path.file_stem()?.to_str().map(str::to_owned)
            })
            .filter(|n| validate_name(n).is_ok())
            .collect();
        names.sort();
        let mut agents: Vec<AgentDef> = names.iter().filter_map(|n| self.agent(n).ok()).collect();
        if include_factory {
            for def in self.factory_agents() {
                if !agents.iter().any(|x| x.name == def.name) {
                    agents.push(def);
                }
            }
        }
        for a in &self.plugin_agents {
            // Even when omitted from the list, a factory agent can take a plugin's short name.
            let taken = agents.iter().any(|x| x.name == a.name)
                || (!include_factory
                    && self.factory_agent(&a.name, None).is_ok_and(|d| d.is_some()));
            let reference = if taken {
                format!("{}.{}", a.plugin, a.name)
            } else {
                a.name.clone()
            };
            if let Ok(def) = self.agent(&reference) {
                agents.push(def);
            }
        }
        if !include_factory {
            agents.retain(|a| a.source != "factory");
        }
        agents
    }

    /// Adds or replaces a profile agent; the skills it follows must exist.
    pub fn add_agent(&self, name: &str, text: &str) -> Result<AgentDef> {
        validate_name(name).context("invalid agent name")?;
        if text.len() as u64 > MAX_SKILL_BYTES {
            bail!("the agent is over 64 KB; it goes into prompts, keep it short");
        }
        let def = parse_agent(text, name)?;
        for skill in &def.skills {
            self.text(skill)
                .with_context(|| format!("agent '{name}' follows skill '{skill}'"))?;
        }
        std::fs::create_dir_all(&self.agents_dir)?;
        std::fs::write(self.agents_dir.join(format!("{name}.md")), text)?;
        self.agent(name)
    }

    /// Removes a profile agent (a plugin's go with their plugin).
    pub fn remove_agent(&self, name: &str) -> Result<bool> {
        validate_name(name).context("invalid agent name")?;
        match std::fs::remove_file(self.agents_dir.join(format!("{name}.md"))) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(a) = self.plugin_agent(name) {
                    bail!(
                        "agent '{name}' comes with plugin '{}': turn the plugin off or remove it",
                        a.plugin
                    );
                }
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The profile's own skills read as `any` until their owner gives one a scope (#1551), and
    /// only they take one: built-in and plugin skills go wherever a step names them. A private
    /// skill stays out of a step's sections, and the step's other profile skills are named with
    /// their scopes and where they are.
    #[test]
    fn existing_skills_read_as_any_and_a_private_one_stays_out_of_a_steps_sections() {
        use crate::knowledge::scope::Why;
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        skills.add("house-style", "Use tabs.").unwrap();
        skills.add("pricing", "Quote our margins.").unwrap();
        let sharing = skills.sharing("house-style").unwrap().unwrap();
        assert_eq!((sharing.scope, sharing.why), (Scope::Any, Why::Default));
        assert_eq!(skills.sharing("code-review").unwrap(), None, "built in");
        assert!(skills.set_scope("code-review", Scope::Own).is_err());
        let private = skills.set_scope("pricing", Scope::Private).unwrap();
        assert_eq!((private.scope, private.why), (Scope::Private, Why::Chosen));

        let names: Vec<String> = ["house-style", "pricing", "code-review"]
            .map(str::to_owned)
            .to_vec();
        let found = skills.step_sections(&names, None).unwrap();
        assert!(!found.text.contains("margins"), "{}", found.text);
        let sent: Vec<&str> = found.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(sent, ["house-style", "code-review"]);
        let parts: Vec<(&str, &Scope, bool)> = found
            .parts
            .iter()
            .map(|p| (p.name.as_str(), &p.scope, p.at.is_some()))
            .collect();
        assert_eq!(
            parts,
            [
                ("house-style", &Scope::Any, true),
                ("pricing", &Scope::Private, false)
            ]
        );
        let at = found.parts[0].at.unwrap();
        assert_eq!(
            &found.text[at.start..at.start + at.len],
            "\n### Skill: house-style\nUse tabs.\n"
        );
    }

    #[test]
    fn built_in_skills_are_listed_and_profile_skills_replace_them() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let all = skills.list();
        assert_eq!(all.len(), BUILT_IN.len());
        assert!(
            all.iter()
                .all(|s| !s.description.is_empty() && s.source == "built-in")
        );
        let review = skills.instructions(&["security-review".into()]).unwrap();
        assert!(review.starts_with("\n### Skill: security-review\n# Security review"));
        assert!(!review.contains("description:"), "front matter is left out");

        skills
            .add(
                "security-review",
                "---\nname: security-review\ndescription: Ours\n---\nUse our checklist.",
            )
            .unwrap();
        skills.add("house-style", "Write British English.").unwrap();
        let mine = skills.list();
        let ours = mine.iter().find(|s| s.name == "security-review").unwrap();
        assert_eq!(
            (ours.description.as_str(), ours.source),
            ("Ours", "profile")
        );
        assert!(mine.iter().any(|s| s.name == "house-style"));
        let text = skills
            .instructions(&["security-review".into(), "house-style".into()])
            .unwrap();
        assert!(text.contains("Use our checklist.") && text.contains("Write British English."));
        assert!(skills.instructions(&["nope".into()]).is_err());
        assert!(skills.add("../x", "y").is_err());
        assert!(skills.remove("security-review").unwrap());
        assert!(
            skills
                .text("security-review")
                .unwrap()
                .contains("Security review"),
            "built-in again"
        );
    }

    #[test]
    fn the_diagnose_skill_is_built_in_and_says_to_read_first_and_never_weaken_a_test() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let listed = skills.list();
        let diagnose = listed.iter().find(|s| s.name == "diagnose").unwrap();
        assert_eq!(diagnose.source, "built-in");
        assert!(diagnose.description.starts_with("Diagnosing"));
        let text = skills.instructions(&["diagnose".into()]).unwrap();
        assert!(text.starts_with("\n### Skill: diagnose\n# Diagnose"));
        for rule in [
            "## 1. Read before you act",
            "`<peer> stopped before it finished the task`",
            "take it over with a resume by hand",
            "cancels the boss's retry",
            "another connected peer that shares the",
            "Review every commit the boss adds",
            "`git diff <merge>^2 <merge>`",
            "## 5. Never weaken a test",
        ] {
            assert!(text.contains(rule), "{rule}");
        }
    }

    /// Where a skill's Markdown links go, outside code: fenced blocks and inline code are
    /// examples, not links.
    fn link_targets(text: &str) -> Vec<String> {
        let mut fenced = false;
        let mut targets = Vec::new();
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced {
                continue;
            }
            for prose in line.split('`').step_by(2) {
                let mut rest = prose;
                while let Some(at) = rest.find("](") {
                    let after = &rest[at + 2..];
                    let end = after.find(')').unwrap_or(after.len());
                    targets.push(after[..end].trim().to_owned());
                    rest = &after[end..];
                }
            }
        }
        targets
    }

    /// The skills a skill names as `name` skill, outside fenced blocks.
    fn skills_named(text: &str) -> Vec<String> {
        let mut fenced = false;
        let mut named = Vec::new();
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            let pieces: Vec<&str> = line.split('`').collect();
            for (code, after) in pieces.iter().zip(&pieces[1..]).skip(1).step_by(2) {
                if !fenced && after.starts_with(" skill") && !after.starts_with(" skills") {
                    named.push((*code).to_owned());
                }
            }
        }
        named
    }

    #[test]
    fn every_skill_file_has_its_name_and_description_and_links_only_to_what_exists() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = root.join("skills");
        let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "md"))
            .map(|path| {
                let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
                (name, std::fs::read_to_string(&path).unwrap())
            })
            .collect();
        files.sort();
        // Each file is a built-in skill, but the lead's instructions (see crate::develop).
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        let mut built_in: Vec<&str> = BUILT_IN.iter().map(|(name, _)| *name).collect();
        built_in.push("lead");
        built_in.sort_unstable();
        assert_eq!(names, built_in);

        let repo = "https://github.com/mcbelton/proofkin/";
        let mut links = 0;
        for (name, text) in &files {
            if let Some((_, built)) = BUILT_IN.iter().find(|(n, _)| n == name) {
                assert_eq!(built, text, "{name}: built in from its file");
            }
            let (fields, body) = front_matter(text);
            assert_eq!(fields["name"], [name.as_str()], "{name}: its name");
            let description = &fields["description"];
            assert!(
                description.len() == 1 && !description[0].is_empty(),
                "{name}: its description"
            );
            assert_eq!(parse(text).0, description[0], "{name}: listed as written");
            let keys: Vec<&String> = fields.keys().collect();
            assert_eq!(keys, ["description", "name"], "{name}: its front matter");
            assert!(
                body.starts_with("# "),
                "{name}: a title after its front matter"
            );

            for target in link_targets(body) {
                links += 1;
                let file = target.split('#').next().unwrap_or_default();
                if file.is_empty() {
                    assert!(target.len() > 1, "{name}: an empty link");
                    continue;
                }
                let path = if let Some(file) = file.strip_prefix(repo) {
                    if file.starts_with("issues/") || file.starts_with("pull/") {
                        continue;
                    }
                    let Some(file) = file.strip_prefix("blob/main/") else {
                        panic!("{name} links to {target}: not a file on main");
                    };
                    root.join(file)
                } else {
                    assert!(!file.starts_with("http://"), "{name} links to {target}");
                    if file.starts_with("https://") {
                        continue;
                    }
                    dir.join(file)
                };
                assert!(path.exists(), "{name} links to {target}: not found");
            }
            for skill in skills_named(body) {
                assert!(
                    BUILT_IN.iter().any(|(n, _)| *n == skill),
                    "{name} names the skill {skill}: not built in"
                );
            }
        }
        assert!(links >= 3, "{links} links");
    }

    /// The skills updated from practice (diagnose, code-review, the lead's) and the new ones
    /// (split-move, release-batch) load, each saying when it applies and what it checks, and
    /// are offered where they apply: in the skills a plan is drafted with, as the peer
    /// review's skill, and in the lead's instructions.
    #[test]
    fn the_skills_from_practice_load_and_are_offered_where_they_apply() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path().join("skills"));
        let listed = skills.list();
        let offered = crate::team::skills_text(&listed);
        let applies = ["**When it applies**", "**What it checks**"];
        let cases: [(&str, &str, &[&str]); 4] = [
            (
                "diagnose",
                "# Diagnose",
                &[
                    "### Stalls: each signal and its safe fix",
                    "| CI that never started (",
                    "**Run CI again** on the card (`POST /api/pr/run-ci`)",
                    "| A step waiting on its own `proofkin` status (",
                    "**Retry** (`POST /api/pr/retry`) works the status out again",
                    "| A ship step waiting on paused peers |",
                    "Treat a paused peer as unavailable",
                    "| A plan waiting on an issue that stayed open after its work was done |",
                    "Never close an issue whose work isn't done just to start a plan.",
                ],
            ),
            (
                "code-review",
                "# Review a change",
                &[
                    "Open an inline thread only for a real finding",
                    "Never duplicate what a running round is doing.",
                    "Judge each comment against the code and the tests before you fix",
                    "Never resolve a person's thread without a fix or evidence.",
                ],
            ),
            (
                "split-move",
                "# Split a large file as a plain move",
                &[
                    "## Verify it by script",
                    "- **The same tests, by name.**",
                    "- **Path-only edits outside the split.**",
                    "- **Parts that concatenate byte-identical to the original.**",
                ],
            ),
            (
                "release-batch",
                "# Release a batch",
                &[
                    "The `release-notes` skill writes its notes",
                    "2. **Version gates.**",
                    "3. **Bump.**",
                    "4. **Tag.**",
                    "5. **Verify the assets.**",
                    "6. **Deploy the boss.**",
                    "7. **Upgrade the workers.**",
                ],
            ),
        ];
        for (name, title, says) in cases {
            let skill = listed.iter().find(|s| s.name == name).unwrap();
            assert_eq!(skill.source, "built-in", "{name}");
            let line = format!("- {name}: {}\n", skill.description);
            assert!(offered.contains(&line), "{name} is offered: {offered}");
            let text = skills.instructions(&[name.to_owned()]).unwrap();
            assert!(
                text.starts_with(&format!("\n### Skill: {name}\n{title}")),
                "{text}"
            );
            for said in applies.iter().chain(says) {
                assert!(text.contains(said), "{name}: {said}");
            }
        }
        assert_eq!(crate::pulls::peer_review::DEFAULT_SKILL, "code-review");

        let lead = crate::develop::instructions();
        for said in applies.into_iter().chain([
            "- **Proofkin drafts the plans and merges the pull requests.**",
            "- **A person's review thread is never resolved without a fix or evidence.**",
            "- **Release waits promptly.**",
            "- **Don't overload a machine.**",
            "- **Paused peers are unavailable.**",
            "Open threads only",
            "The `release-batch` skill says what each step checks.",
        ]) {
            assert!(lead.contains(said), "the lead: {said}");
        }
        // The skills the lead gives steps are built in.
        for name in [
            "implement-change",
            "code-review",
            "diagnose",
            "split-move",
            "release-batch",
            "release-notes",
        ] {
            assert!(
                lead.contains(&format!("`{name}`")),
                "the lead offers {name}"
            );
            assert!(
                listed
                    .iter()
                    .any(|s| s.name == name && s.source == "built-in")
            );
        }
    }

    #[test]
    fn plugin_skills_are_found_by_name_or_as_plugin_dot_skill_and_skill_files_import() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("team");
        for (folder, text) in [
            (
                "release",
                "---\nname: changelog\ndescription: Notes\n---\nWrite notes.",
            ),
            (
                "review",
                "---\nname: code-review\ndescription: Theirs\n---\nTheir review.",
            ),
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("SKILL.md"), text).unwrap();
        }
        let skill = |name: &str, folder: &str| {
            (
                "team".to_owned(),
                crate::plugins::PluginSkill {
                    name: name.into(),
                    description: String::new(),
                    path: format!("{folder}/SKILL.md"),
                },
                root.join(folder).join("SKILL.md"),
            )
        };
        let skills = Skills::new(dir.path().join("skills")).with_plugins(vec![
            skill("changelog", "release"),
            skill("code-review", "review"),
        ]);
        let use_ = |name: &str| skills.instructions(&[name.to_owned()]).unwrap();
        assert!(
            use_("changelog").contains("Write notes."),
            "by name when no other skill has it"
        );
        assert!(
            use_("team.code-review").contains("Their review."),
            "always as plugin.skill"
        );
        assert!(
            !use_("code-review").contains("Their review."),
            "the built-in keeps its name"
        );
        let listed = skills.list();
        assert!(
            listed
                .iter()
                .any(|s| s.name == "changelog" && s.plugin.as_deref() == Some("team"))
        );
        assert!(
            listed
                .iter()
                .any(|s| s.name == "team.code-review" && s.source == "plugin")
        );
        let err = skills.remove("changelog").unwrap_err().to_string();
        assert!(err.contains("comes with plugin 'team'"), "{err}");

        // Importing: a SKILL.md, the folder holding one, or a Markdown file.
        let (name, text) = read_skill_file(&root.join("release")).unwrap();
        assert_eq!(
            (name.as_str(), text.contains("Write notes.")),
            ("changelog", true)
        );
        std::fs::write(dir.path().join("house-style.md"), "Write plainly.").unwrap();
        assert_eq!(
            read_skill_file(&dir.path().join("house-style.md"))
                .unwrap()
                .0,
            "house-style"
        );
        std::fs::write(dir.path().join("big.md"), "x".repeat(70 * 1024)).unwrap();
        assert!(
            read_skill_file(&dir.path().join("big.md")).is_err(),
            "over 64 KB"
        );
        assert!(read_skill_file(&dir.path().join("nothing-here")).is_err());
        assert_eq!(
            front_matter_name("---\nname: \"x-y\"\n---\nz"),
            Some("x-y".into())
        );
    }

    #[test]
    fn agent_files_name_their_skills_and_mcp_servers_in_any_list_form() {
        let (fields, body) = front_matter(
            "---\nname: reviewer\ndescription: Reviews things, carefully\nskills: [a, \"b\"]\ntools: Read, Grep\nmcp-servers:\n  semgrep:\n    type: local\n    command: semgrep\n  github:\n    url: x\nskill:\n- c\n- d\n---\n- a list in the body stays\n",
        );
        assert_eq!(fields["description"], ["Reviews things, carefully"]);
        assert_eq!(fields["skills"], ["a", "b"]);
        assert_eq!(fields["skill"], ["c", "d"]);
        assert_eq!(fields["tools"], ["Read", "Grep"]);
        assert_eq!(fields["mcp-servers"], ["semgrep", "github"]);
        assert_eq!(body, "- a list in the body stays\n");

        let def = parse_agent(
            "---\ndescription: d\nskills: [a, b]\nmcp: [semgrep]\nmodel: sonnet\n---\nBe careful.",
            "fallback",
        )
        .unwrap();
        assert_eq!(
            (def.name.as_str(), def.skills.as_slice(), def.mcp.as_slice()),
            (
                "fallback",
                &["a".to_owned(), "b".to_owned()][..],
                &["semgrep".to_owned()][..]
            )
        );
        assert_eq!(def.instructions, "Be careful.");
        // Its model is kept, for steps with it that name none.
        assert_eq!(def.model.as_deref(), Some("sonnet"));
        assert!(def.notes.is_empty(), "{:?}", def.notes);
        let inherit = parse_agent("---\nmodel: inherit\n---\nHi", "x").unwrap();
        assert_eq!(inherit.model, None);
        let odd = parse_agent("---\nmodel: \"two words\"\n---\nHi", "x").unwrap();
        assert_eq!(odd.model, None);
        assert!(
            odd.notes[0].contains("isn't a model name"),
            "{:?}",
            odd.notes
        );
        assert!(
            parse_agent("---\nname: x\n---\n", "x").is_err(),
            "no instructions"
        );
        assert!(parse_agent("---\nskills: [../up]\n---\nHi", "x").is_err());
    }

    #[test]
    fn agents_come_from_the_profile_and_plugins_with_their_plugins_skills() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        std::fs::create_dir_all(plugin.join("skills/security-review")).unwrap();
        std::fs::create_dir_all(plugin.join("agents")).unwrap();
        std::fs::write(
            plugin.join("skills/security-review/SKILL.md"),
            "---\nname: security-review\ndescription: Ours\n---\nUse the plugin's checklist.",
        )
        .unwrap();
        let agent_file = plugin.join("agents/sec.md");
        std::fs::write(
            &agent_file,
            "---\nname: sec\ndescription: Security reviewer\nskills: [security-review, code-review]\nmcp-servers: [semgrep]\n---\nAct as a security engineer.",
        )
        .unwrap();
        let skill = crate::plugins::PluginSkill {
            name: "security-review".into(),
            description: "Ours".into(),
            path: "skills/security-review/SKILL.md".into(),
        };
        let skills = Skills::new(dir.path().join("profile/skills"))
            .with_plugins(vec![(
                "acme".into(),
                skill,
                plugin.join("skills/security-review/SKILL.md"),
            )])
            .with_plugin_agents(vec![("acme".into(), "sec".into(), agent_file)]);

        // A plugin agent: its plugin's own skill, not the built-in of that name.
        let sec = skills.agent("sec").unwrap();
        assert_eq!(sec.skills, ["acme.security-review", "code-review"]);
        assert_eq!(
            (sec.source, sec.plugin.as_deref()),
            ("plugin", Some("acme"))
        );
        assert!(
            skills
                .instructions(&sec.skills)
                .unwrap()
                .contains("Use the plugin's checklist.")
        );
        assert_eq!(skills.agent("acme.sec").unwrap().name, "acme.sec");

        // The profile's own agent of that name comes first; the plugin's stays reachable.
        assert!(
            skills
                .add_agent("sec", "---\nskills: [nope]\n---\nHi")
                .is_err(),
            "unknown skill"
        );
        let mine = skills
            .add_agent(
                "sec",
                "---\ndescription: Mine\nskills: [code-review]\n---\nBe brief.",
            )
            .unwrap();
        assert_eq!(
            (mine.source, mine.instructions.as_str()),
            ("profile", "Be brief.")
        );
        let names: Vec<(String, &str)> = skills
            .agents()
            .into_iter()
            .map(|a| (a.name, a.source))
            .collect();
        assert_eq!(
            names,
            [
                ("sec".to_owned(), "profile"),
                ("acme.sec".to_owned(), "plugin")
            ]
        );
        assert!(
            skills
                .remove_agent("acme.sec")
                .unwrap_err()
                .to_string()
                .contains("comes with plugin 'acme'")
        );
        assert!(skills.remove_agent("sec").unwrap());
        assert_eq!(skills.agent("sec").unwrap().source, "plugin");
        assert!(skills.agent("ghost").is_err());
    }
}
