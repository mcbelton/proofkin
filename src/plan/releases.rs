//! The factory agent release a plan step pinned with `agent=name@version` runs as (#3048).
//!
//! The plan check previews it and the run resolves it the same way
//! ([`crate::skills::Skills::agent_release`]). Before the step's task is sent, the run checks
//! again that the release is still released, verifies, isn't retired, is the one the run
//! started with, that the member doesn't run another release of its own, and that the folder
//! the step runs in there still gives what the release needs: if not, the step
//! fails, naming the release, and never runs on another one. The task carries the release,
//! and its member's signed evidence records it ([`crate::evidence::Evidence::release`]).

use serde::{Deserialize, Serialize};

use super::Step;
use crate::agent::{Delivered, PeerInfo};
use crate::factory::release::{ImportedFrom, Release};
use crate::skills::Skills;

/// A factory agent's release, as a plan step pinned to it runs it: its name, version and
/// where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRelease {
    pub name: String,
    pub version: String,
    /// The release's manifest hash: exactly that release.
    pub manifest_sha256: String,
    /// Who released it, and their identity key.
    pub signer: String,
    pub signer_id: String,
    /// For an imported agent: the publisher's release it is exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<ImportedFrom>,
}

/// The longest text a worker records of a release's fields.
const MAX_FIELD: usize = 140;

impl AgentRelease {
    /// What `release` is, as a step that runs it records it.
    pub fn of(release: &Release) -> Self {
        Self {
            name: release.manifest.agent.clone(),
            version: release.manifest.version.clone(),
            manifest_sha256: release.manifest_sha256.clone(),
            signer: release.manifest.signer.clone(),
            signer_id: release.manifest.signer_id.clone(),
            imported: release.manifest.origin.imported.clone(),
        }
    }

    /// How plans and evidence name it: `fin-analyst@1.2.0`.
    pub fn label(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }

    /// Where it came from, in a line: its manifest, who released it, and its publisher.
    pub fn provenance(&self) -> String {
        let short = |hash: &str| hash.chars().take(12).collect::<String>();
        let mut text = format!(
            "manifest {}, released by {}",
            short(&self.manifest_sha256),
            self.signer
        );
        if let Some(from) = &self.imported {
            text += &format!(
                ", imported from {} (manifest {})",
                from.publisher,
                short(&from.manifest_sha256)
            );
        }
        text
    }

    /// Whether a worker may record it as it came: short single-line fields, and the label
    /// `agent` its task acts as.
    pub fn well_formed(&self, agent: Option<&str>) -> bool {
        let ok =
            |s: &str| !s.is_empty() && s.len() <= MAX_FIELD && !s.chars().any(char::is_control);
        let imported = self.imported.as_ref().is_none_or(|from| {
            ok(&from.publisher) && ok(&from.publisher_id) && ok(&from.manifest_sha256)
        });
        [
            &self.name,
            &self.version,
            &self.manifest_sha256,
            &self.signer,
            &self.signer_id,
        ]
        .iter()
        .all(|s| ok(s))
            && imported
            && agent == Some(self.label().as_str())
    }
}

/// The factory release `step` is pinned to (`agent=name@version`, or the release
/// [`super::Plan::prepare`] resolved its agent to), if any.
pub fn pinned(step: &Step) -> Option<&str> {
    step.agent
        .as_deref()
        .filter(|agent| agent.contains('@') && !step.is_workiq())
}

/// The release `step` runs as: the one the plan check shows and the run sends. `None`: it
/// is pinned to none. Fails, naming why, when the release can't be used.
pub fn resolve(skills: &Skills, step: &Step) -> anyhow::Result<Option<AgentRelease>> {
    match pinned(step) {
        Some(label) => skills.agent_release(label),
        None => Ok(None),
    }
}

/// Why `peer` can't run `step`'s pinned release: it is a deployed agent that runs only a
/// release of its own, and that is another one.
pub(super) fn deployed_refusal(step: &Step, peer: &PeerInfo) -> Option<String> {
    let label = pinned(step)?;
    let deployed = peer.agent.as_deref()?;
    (deployed != label).then(|| {
        format!(
            "{} runs only its deployed release {deployed}, not agent release {label}",
            peer.name
        )
    })
}

/// What a run checks again before it sends `step` to `peer`: the release it is pinned to,
/// resolved now with `skills` (none for a run with no profile behind it), must still be
/// usable, be `planned` (the one the run started with), `peer` must not run another, and the
/// folder the step runs in on `peer` must still give what the release needs, as a
/// recommendation of it requires ([`super::agent_picks`]).
/// The release to send, or why the step fails: never another release.
pub(super) fn recheck(
    skills: Option<&Skills>,
    step: &Step,
    peer: &PeerInfo,
    planned: Option<&AgentRelease>,
) -> Result<Option<AgentRelease>, String> {
    let Some(label) = pinned(step) else {
        return Ok(None);
    };
    let unavailable = |why: String| {
        format!(
            "agent release {label} is not available to {}: {why}. The step doesn't run on \
             another release: pin one that is available, or make {label} available again",
            peer.name
        )
    };
    if let Some(why) = deployed_refusal(step, peer) {
        return Err(unavailable(why));
    }
    let Some(skills) = skills else {
        return Ok(planned.cloned());
    };
    let (now, needs) = match skills.agent_release_needs(label) {
        Ok(Some(found)) => found,
        Ok(None) => return Err(unavailable("it names no release".to_owned())),
        Err(e) => return Err(unavailable(format!("{e:#}"))),
    };
    if let Some(planned) = planned
        && *planned != now
    {
        return Err(unavailable(format!(
            "it changed since the run started (then {}; now {})",
            planned.provenance(),
            now.provenance()
        )));
    }
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    match super::agent_picks::folder_on(step, peer) {
        Some(found) if super::agent_picks::gives(&needs, &found).is_some() => Ok(Some(now)),
        Some(_) => Err(unavailable(format!(
            "its folder '{folder}' there doesn't give what it needs ({})",
            crate::factory::release::capabilities_text(&needs)
        ))),
        None => Err(unavailable(format!(
            "{} shares no folder '{folder}' with you",
            peer.name
        ))),
    }
}

/// Why `delivered`, the result of `step`'s task sent with release `sent`, isn't its pinned
/// release's work: its member's signed evidence names another agent or release.
pub(super) fn substituted(
    step: &Step,
    sent: Option<&AgentRelease>,
    delivered: &Delivered,
) -> Option<String> {
    let label = pinned(step)?;
    let evidence = delivered.evidence.as_ref()?;
    if let Some(ran) = evidence.agent.as_deref()
        && ran != label
    {
        return Some(format!(
            "it is pinned to agent release {label}, but its member ran it as {ran}: it doesn't \
             count as {label}'s work"
        ));
    }
    match (sent, &evidence.release) {
        (Some(sent), Some(ran)) if sent != ran => Some(format!(
            "it is pinned to agent release {label} ({}), but its member's evidence records {} \
             ({})",
            sent.provenance(),
            ran.label(),
            ran.provenance()
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{Evidence, EvidenceKind};
    use crate::knowledge::KnowledgeBase;
    use crate::plan::{Plan, Recipients, SquadStore, preflight};

    /// A factory with fin-analyst 1.0.0 and 1.0.1 released.
    fn factory() -> (
        crate::factory::release::tests::Fixture,
        tempfile::TempDir,
        Skills,
    ) {
        let f = crate::factory::release::tests::Fixture::new();
        let plain = |v: &mut serde_json::Value| {
            v["approvers"] = serde_json::json!([]);
            v["capabilities"]["mcp"] = serde_json::json!([]);
            v["model"]["needs_mcp"] = serde_json::json!(false);
        };
        let first = f.evaluated(plain, false);
        f.release(&first.id, None).unwrap();
        let second = f.evaluated(
            |v| {
                plain(v);
                v["instructions"] = serde_json::json!("Version two.");
            },
            false,
        );
        f.release(&second.id, None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let skills = owned(&dir, &f.store, &f.owner);
        (f, dir, skills)
    }

    /// Skills of `store` for the owner with identity `key`.
    fn owned(
        dir: &tempfile::TempDir,
        store: &crate::factory::store::FactoryStore,
        key: &iroh::SecretKey,
    ) -> Skills {
        let id = key.public().to_string();
        Skills::new(dir.path().join("skills"))
            .with_factory(store.clone())
            .with_factory_owner(move || Ok(id.clone()))
    }

    fn peer(name: &str, deployed: Option<&str>) -> PeerInfo {
        PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![crate::llm::Provider::Copilot],
            shares: vec![crate::shares::ShareInfo {
                name: crate::shares::DATA_SHARE.into(),
                access: crate::llm::Access::ReadOnly,
                ..Default::default()
            }],
            owner: None,
            role: None,
            agent: deployed.map(str::to_owned),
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

    /// The plan check shows the release a pinned step runs as, and the run resolves and
    /// sends exactly that one: the same name, version and manifest.
    #[test]
    fn the_plan_check_and_the_run_resolve_a_pinned_step_to_the_same_release() {
        let (_f, dir, skills) = factory();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let plan = Plan::parse("a @alice agent=fin-analyst@1.0.0 Analyze q3").unwrap();
        let alice = peer("alice", None);
        let problems = preflight(
            &plan,
            std::slice::from_ref(&alice),
            &SquadStore::default(),
            &kb,
            &skills,
            &Recipients::default(),
        );
        let previewed = resolve(&skills, &plan.steps[0]).unwrap().unwrap();
        assert_eq!(previewed.label(), "fin-analyst@1.0.0");
        let shown: Vec<&str> = problems
            .iter()
            .filter(|p| p.code == Some("agent-release"))
            .map(|p| p.message.as_str())
            .collect();
        assert_eq!(
            shown,
            [format!(
                "it runs agent release fin-analyst@1.0.0 ({})",
                previewed.provenance()
            )],
            "{problems:?}"
        );
        assert!(problems.iter().all(|p| !p.error), "{problems:?}");

        let ready = plan.prepare(&kb, &skills).unwrap();
        assert_eq!(ready.steps[0].agent.as_deref(), Some("fin-analyst@1.0.0"));
        assert!(!ready.steps[0].prompt.contains("Version two"));
        let planned = resolve(&skills, &ready.steps[0]).unwrap();
        let sent = recheck(Some(&skills), &ready.steps[0], &alice, planned.as_ref()).unwrap();
        assert_eq!(sent.as_ref(), Some(&previewed));
        assert_eq!(planned, sent);
    }

    /// A release that is no longer available when its step is sent (retired since, or
    /// its member runs another release of its own) fails the step, naming the release; the
    /// step never runs on another release.
    #[test]
    fn a_pinned_release_no_longer_available_at_run_time_fails_its_step_naming_it() {
        use crate::factory::store::Lifecycle;
        let (f, _dir, skills) = factory();
        let plan = Plan::parse("a @alice agent=fin-analyst@1.0.0 Analyze q3").unwrap();
        let step = &plan.steps[0];
        let planned = resolve(&skills, step).unwrap();

        let deployed = peer("alice", Some("fin-analyst@1.0.1"));
        let why = recheck(Some(&skills), step, &deployed, planned.as_ref()).unwrap_err();
        assert!(
            why.starts_with("agent release fin-analyst@1.0.0 is not available to alice: alice runs only its deployed release fin-analyst@1.0.1")
                && why.contains("doesn't run on another release"),
            "{why}"
        );
        assert!(
            crate::plan::checking::unable(step, &deployed).is_some(),
            "placement skips it"
        );
        let same = peer("alice", Some("fin-analyst@1.0.0"));
        assert!(recheck(Some(&skills), step, &same, planned.as_ref()).is_ok());

        // It changed since the run started: another release under its name and version.
        let mut other = planned.clone().unwrap();
        other.manifest_sha256 = "0".repeat(64);
        let why = recheck(Some(&skills), step, &peer("alice", None), Some(&other)).unwrap_err();
        assert!(
            why.starts_with("agent release fin-analyst@1.0.0 is not available to alice: it changed since the run started"),
            "{why}"
        );

        f.store
            .update_state("fin-analyst", |s| {
                s.state = Lifecycle::Retired;
                Ok(())
            })
            .unwrap();
        let why = recheck(Some(&skills), step, &peer("alice", None), planned.as_ref()).unwrap_err();
        assert!(
            why.starts_with("agent release fin-analyst@1.0.0 is not available to alice: ")
                && why.contains("retired")
                && why.contains("doesn't run on another release"),
            "{why}"
        );
    }

    /// #3046's rules at run time: a step pinned to a release signed by another key than the
    /// owner's, or to an import released on its publisher's report alone, isn't resolved and
    /// fails before it is sent, saying why the release is unavailable.
    #[test]
    fn a_pin_to_a_release_another_key_signed_or_an_import_not_evaluated_here_is_refused() {
        let (f, dir, _skills) = factory();
        let someone = owned(&dir, &f.store, &iroh::SecretKey::generate());
        let (imports, store, dana) = crate::factory::reuse::tests::imported_on_publishers_report();
        let imported = owned(&imports, &store, &dana);
        let unowned = Skills::new(dir.path().join("skills")).with_factory(f.store.clone());
        let plan = Plan::parse("a @alice agent=fin-analyst@1.0.0 Analyze q3").unwrap();
        let step = &plan.steps[0];
        for (skills, why) in [
            (&someone, "not this owner's"),
            (&imported, "rests on alice's report"),
            (&unowned, "the factory's owner isn't known here"),
        ] {
            let refused = resolve(skills, step).unwrap_err();
            assert!(format!("{refused:#}").contains(why), "{refused:#}");
            let unavailable = recheck(Some(skills), step, &peer("alice", None), None).unwrap_err();
            assert!(
                unavailable
                    .starts_with("agent release fin-analyst@1.0.0 is not available to alice: ")
                    && unavailable.contains(why)
                    && unavailable.contains("doesn't run on another release"),
                "{unavailable}"
            );
        }
    }

    /// A result whose signed evidence names another agent or release than the one its step
    /// is pinned to and sent with isn't counted as that release's work.
    #[test]
    fn a_result_from_another_release_does_not_count_as_the_pinned_releases_work() {
        let (_f, _dir, skills) = factory();
        let plan = Plan::parse("a @alice agent=fin-analyst@1.0.0 Analyze q3").unwrap();
        let step = &plan.steps[0];
        let sent = resolve(&skills, step).unwrap().unwrap();
        let key = iroh::SecretKey::generate();
        let delivered = |agent: Option<&str>, release: Option<AgentRelease>| {
            let mut evidence =
                Evidence::new(EvidenceKind::Task, "alice", key.public(), key.public(), 1);
            evidence.agent = agent.map(str::to_owned);
            evidence.release = release;
            Delivered {
                ok: true,
                evidence: Some(evidence),
                ..Delivered::default()
            }
        };
        let ran = delivered(Some("fin-analyst@1.0.0"), Some(sent.clone()));
        assert_eq!(substituted(step, Some(&sent), &ran), None);
        // An older worker records no release: it ran the prompt it was sent.
        let older = delivered(Some("fin-analyst@1.0.0"), None);
        assert_eq!(substituted(step, Some(&sent), &older), None);
        let other = delivered(Some("fin-analyst@1.0.1"), None);
        assert!(
            substituted(step, Some(&sent), &other)
                .is_some_and(|why| why.contains("ran it as fin-analyst@1.0.1"))
        );
        let mut changed = sent.clone();
        changed.manifest_sha256 = "0".repeat(64);
        let recorded = delivered(Some("fin-analyst@1.0.0"), Some(changed));
        assert!(substituted(step, Some(&sent), &recorded).is_some());
    }

    /// A pinned release whose member's folder no longer gives what it needs (an MCP server
    /// it uses removed since, or the folder no longer shared) fails its step before it is
    /// sent, as a recommendation of it there would be refused.
    #[test]
    fn a_pinned_release_whose_folder_no_longer_gives_what_it_needs_fails_its_step() {
        let f = crate::factory::release::tests::Fixture::new();
        let evaluated = f.evaluated(|v| v["approvers"] = serde_json::json!([]), false);
        f.release(&evaluated.id, None).unwrap();
        // Its owner signs off the MCP server it uses.
        f.approve("1.0.0");
        let dir = tempfile::tempdir().unwrap();
        let skills = owned(&dir, &f.store, &f.owner);
        let plan = Plan::parse("a @alice agent=fin-analyst@1.0.0 Analyze q3").unwrap();
        let step = &plan.steps[0];
        let planned = resolve(&skills, step).unwrap();
        let mut alice = peer("alice", None);
        alice.shares[0].mcp = vec!["pdf".into()];
        assert_eq!(
            recheck(Some(&skills), step, &alice, planned.as_ref()).unwrap(),
            planned
        );

        alice.shares[0].mcp.clear();
        let why = recheck(Some(&skills), step, &alice, planned.as_ref()).unwrap_err();
        let data = crate::shares::DATA_SHARE;
        assert!(
            why.starts_with(&format!(
                "agent release fin-analyst@1.0.0 is not available to alice: its folder '{data}' \
                 there doesn't give what it needs (read-only access; MCP servers pdf"
            )) && why.contains("doesn't run on another release"),
            "{why}"
        );
        alice.shares.clear();
        let why = recheck(Some(&skills), step, &alice, planned.as_ref()).unwrap_err();
        assert!(
            why.contains(&format!("alice shares no folder '{data}' with you")),
            "{why}"
        );
    }
}
