//! Steps that apply the work of several earlier steps (`apply=a,b`, #2309): a fan-in starts
//! only once all of them are done, from the first one's work, and its worker merges the others'
//! onto it in the order `apply=` names them. Work they share from an earlier step is merged
//! once: each goes with the part of it already there, so only what it adds is merged.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{Plan, Resume, Step, StepState};
use crate::llm::{FanIn, JoinRetry, LlmTask, StepWork};

/// How `apply=` is saved (see [`Step::apply`]): one step's name as a string, as before
/// fan-ins, so that older agents read a run's steps as they did; several as a list; none as
/// null. Either reads back.
pub(crate) mod applied {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<S: Serializer>(apply: &[String], to: S) -> Result<S::Ok, S::Error> {
        match apply {
            [] => to.serialize_none(),
            [one] => to.serialize_str(one),
            several => several.serialize(to),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<String>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Applied {
            One(String),
            Several(Vec<String>),
        }
        Ok(match Option::<Applied>::deserialize(from)? {
            None => Vec::new(),
            Some(Applied::One(one)) if one.is_empty() => Vec::new(),
            Some(Applied::One(one)) => vec![one],
            Some(Applied::Several(several)) => several,
        })
    }
}

/// The work in step `id`'s patch: its own, then that of each step it applies, and theirs, in
/// the order `apply=` names them, each once. The earlier run's work a step starts from
/// (`base=RUN:STEP`) is named `base=RUN:STEP`.
fn work_in(plan: &Plan, id: &str) -> Vec<String> {
    fn walk(plan: &Plan, id: &str, found: &mut Vec<String>) {
        if found.iter().any(|f| f == id) {
            return;
        }
        found.push(id.to_owned());
        let Some(step) = plan.steps.iter().find(|s| s.id == id) else {
            return;
        };
        if let Some(base) = &step.base {
            walk(plan, &format!("base={base}"), found);
        }
        for applied in &step.apply {
            walk(plan, applied, found);
        }
    }
    let mut found = Vec::new();
    walk(plan, id, &mut found);
    found
}

/// The files the steps whose work is in step `id`'s patch ([`work_in`]: its own, and the chain
/// of earlier work it holds) name as files they change ([`super::waits::files_changed`]), as
/// each one's task was told: of `.proofkin/`, that patch may change these files, which the plan
/// allowed those steps to (#2795). An earlier run's work it holds (`base=RUN:STEP`) names
/// what `base_named` gives for `RUN:STEP`. Never those of steps whose work it doesn't hold.
pub(super) fn named_in(
    plan: &Plan,
    id: &str,
    base_named: &dyn Fn(&str) -> anyhow::Result<BTreeSet<String>>,
) -> anyhow::Result<Vec<String>> {
    let mut named = BTreeSet::new();
    for work in work_in(plan, id) {
        if let Some(base) = work.strip_prefix("base=") {
            named.extend(base_named(base)?);
        } else if let Some(step) = (plan.steps.iter())
            .find(|s| s.id == work)
            .filter(|s| s.runs_model())
        {
            named.extend(super::waits::files_changed(step.own_text()));
        }
    }
    Ok(named.into_iter().collect())
}

/// Has `task` say what its earlier work may change in `.proofkin/` ([`named_in`]): its patch,
/// the work of `patch_from` (the step it applies, `base=RUN:STEP`, or its own id for its own
/// earlier work), what that one's chain names ([`LlmTask::patch_changes`]); each step a fan-in
/// merges, what its own chain names ([`StepWork::changes`]).
pub(super) fn name_makers(
    plan: &Plan,
    task: &mut LlmTask,
    patch_from: Option<&str>,
    base_named: &dyn Fn(&str) -> anyhow::Result<BTreeSet<String>>,
) -> anyhow::Result<()> {
    task.patch_changes = match patch_from {
        Some(id) if task.patch.is_some() => Some(named_in(plan, id, base_named)?),
        _ => None,
    };
    for work in task.fan_in.iter_mut().flat_map(|f| f.merges.iter_mut()) {
        work.changes = Some(named_in(plan, &work.step, base_named)?);
    }
    Ok(())
}

/// The work `step` starts from, as `states` has it: the patch of the first step it applies,
/// and for a fan-in, the others' work its worker merges onto it, in order (see [`FanIn`]).
/// Each of those goes with the work it shares with what is merged before it, the most of it
/// one earlier step made (an earlier step's both build on, or an earlier run's both start
/// from, which `base_patch` gives, by `RUN:STEP`), so that only what it adds is merged; one
/// whose work is there already isn't merged again. Fails with the name of a step it applies
/// that left no patch.
///
/// Work counts as shared, or there already, only in the version that is there: each done
/// step's state keeps what the work it started from was made on (see [`BuiltOn`]), saved with
/// the run, so that one built on a version of a step's work that was done again since (a
/// sign-off's rework, say) is merged whole, and what changed between them reaches the worker
/// as conflicts rather than being undone, after a restart or a resume too (#2480). A step
/// whose state has no record, as in runs from before it was kept, is taken to have only its
/// own work: it is merged whole, never skipped or merged as what it adds. Also gives what
/// `step` starts from, for its state once it is done.
pub(super) fn applied_work(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    base_patch: impl Fn(&str) -> Option<String>,
) -> Result<(Option<String>, Option<FanIn>, BuiltOn), String> {
    let patch_of = |work: &str| match work.strip_prefix("base=") {
        Some(base) => base_patch(base),
        None => match states.get(work) {
            Some(StepState::Done { patch, .. }) => patch.clone(),
            _ => None,
        },
    };
    // The work in `id`'s patch, each by the version of it that is there.
    let has = |id: &str| -> BuiltOn {
        let mut has = states
            .get(id)
            .and_then(StepState::built_on)
            .cloned()
            .unwrap_or_default();
        if let Some(patch) = patch_of(id) {
            has.insert(id.to_owned(), version(&patch));
        }
        has
    };
    let Some((first, others)) = step.apply.split_first() else {
        let base = step.base.as_ref().map(|base| format!("base={base}"));
        let from = base.iter().flat_map(|base| has(base)).collect();
        return Ok((None, None, from));
    };
    let patch = patch_of(first).ok_or_else(|| first.clone())?;
    let mut there = has(first);
    // The work the plan says is there: that of a step that left no patch is.
    let mut planned = work_in(plan, first);
    // Work there in two versions: neither counts as there.
    let mut mixed = Vec::new();
    let mut merges = Vec::new();
    for other in others {
        let Some(theirs) = patch_of(other) else {
            if planned.contains(other) {
                continue;
            }
            return Err(other.clone());
        };
        if there.get(other) == Some(&version(&theirs)) {
            continue;
        }
        planned.extend(work_in(plan, other));
        let made = has(other);
        // Of the earlier work in it that is there already, in the same version as now, that of
        // the step with the most.
        let mut shared: Option<(usize, String)> = None;
        for earlier in work_in(plan, other).iter().skip(1) {
            let Some(made_on) = made.get(earlier).filter(|v| there.get(earlier) == Some(v)) else {
                continue;
            };
            let size = work_in(plan, earlier).len();
            if shared.as_ref().is_some_and(|(most, _)| *most >= size) {
                continue;
            }
            if let Some(patch) = patch_of(earlier).filter(|p| version(p) == *made_on) {
                shared = Some((size, patch));
            }
        }
        merges.push(StepWork {
            step: other.clone(),
            patch: theirs,
            shared: shared.map(|(_, patch)| patch),
            changes: None,
        });
        for (work, made_on) in made {
            match there.get(&work) {
                Some(v) if *v != made_on => {
                    there.remove(&work);
                    mixed.push(work);
                }
                None if !mixed.contains(&work) => {
                    there.insert(work, made_on);
                }
                _ => {}
            }
        }
    }
    let fan_in = (!merges.is_empty()).then(|| FanIn {
        first: first.clone(),
        merges,
    });
    Ok((Some(patch), fan_in, there))
}

/// How many attempts a fan-in makes when its step names none (#2974): a second, told what
/// failed, for checks that fail on the joined work, such as a struct literal from one side
/// without the field the other added.
const JOIN_ATTEMPTS: u32 = 2;

/// Whether `step` is a fan-in its model runs: one that applies the work of several steps.
fn joins(step: &Step) -> bool {
    step.apply.len() > 1 && step.runs_model()
}

/// The attempts `step`'s task makes: those its `attempts=` names, else a fan-in's
/// [`JOIN_ATTEMPTS`] (#2974). Only an attempt whose checks fail costs another.
pub(super) fn attempts(step: &Step) -> Option<u32> {
    step.attempts
        .or_else(|| joins(step).then_some(JOIN_ATTEMPTS))
}

/// For a fan-in `step` (#2974), the plan's code model its attempts after one whose checks failed
/// run on: the model the first step it applies that names one on the fan-in's own provider names,
/// in `apply=` order, with that step's reasoning effort; if none names one, the worker's default.
/// Never the model the fan-in itself names, which is light for the common case of a merge with
/// nothing to fix, nor another provider's model, which the fan-in's provider can't run.
pub(super) fn join_retry(plan: &Plan, step: &Step) -> Option<JoinRetry> {
    if !joins(step) {
        return None;
    }
    let coded = (step.apply.iter())
        .filter_map(|id| plan.steps.iter().find(|s| s.id == *id))
        .find(|s| s.model.is_some() && s.provider == step.provider);
    Some(JoinRetry {
        model: coded.and_then(|s| s.model.clone()),
        effort: coded.and_then(|s| s.effort.clone()),
    })
}

/// What the work of each step of a run going on after a restart, or resuming a stopped one,
/// started from (see [`applied_work`]), as `resume` keeps it (#2480): a finished step's by its
/// result, one it had sent by what it was sent with, and one done again from its earlier work
/// by what that started from. A step with none of these has no record, and a fan-in merges its
/// work whole.
pub(super) fn kept(resume: &Resume) -> HashMap<String, BuiltOn> {
    let redo =
        (resume.redo.iter()).filter_map(|(id, rework)| Some((id, rework.built_on.as_ref()?)));
    let sent = (resume.sent.iter()).filter_map(|(id, sent)| Some((id, sent.built_on.as_ref()?)));
    let finished = (resume.finished.iter()).filter_map(|(id, state)| Some((id, state.built_on()?)));
    // The latest says it: a step sent again, or done since, started from what that one did.
    redo.chain(sent)
        .chain(finished)
        .map(|(id, from)| (id.clone(), from.clone()))
        .collect()
}

/// The work a step's patch was made on (see [`applied_work`]): each step's, or earlier run's
/// (`base=RUN:STEP`), by the [`version`] of its patch then. Kept in the step's done state and
/// the run's record (see [`StepState::built_on`]).
pub(super) type BuiltOn = BTreeMap<String, String>;

/// Which version of a step's work `patch` is: its SHA-256, the same on every release, as it is
/// kept with the run.
fn version(patch: &str) -> String {
    crate::evidence::sha256_hex(patch.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Step `id`, done, its work `patch`.
    fn done(id: &str, patch: Option<&str>) -> (String, StepState) {
        let state = StepState::Done {
            peer: "w1".into(),
            output: format!("did {id}"),
            evidence: None,
            verified: true,
            patch: patch.map(Into::into),
            model: None,
            note: None,
            pull: None,
            built_on: None,
        };
        (id.to_owned(), state)
    }

    fn work(step: &str, patch: &str, shared: Option<&str>) -> StepWork {
        StepWork {
            step: step.into(),
            patch: patch.into(),
            shared: shared.map(Into::into),
            changes: None,
        }
    }

    /// Step `id` of `plan` sent as `states` are now, then done with its work `patch`: its state
    /// keeps what that work started from was made on, as a run's does.
    fn ran(
        plan: &Plan,
        states: &mut BTreeMap<String, StepState>,
        id: &str,
        patch: &str,
        base: impl Fn(&str) -> Option<String>,
    ) {
        let step = plan.steps.iter().find(|s| s.id == id).unwrap();
        let (_, _, from) = applied_work(plan, step, states, base).unwrap();
        let (id, state) = done(id, Some(patch));
        states.insert(id, state.built_on_with(Some(from)));
    }

    /// A plan whose `core` a sign-off asks to change after `docs` was built on it, and whose
    /// `join` merges `docs` onto it after that.
    const REWORKED: &str = "core @w1:app Write the export\n\
         docs after core @w1:app apply=core Document its API\n\
         tests after core @w1:app apply=core Test it\n\
         ok after core approve @me Is the export right?\n\
         join after core,docs,ok @w1:app apply=core,docs Join them\n\
         back after core,docs,ok @w1:app apply=docs,core Join them the other way\n\
         both after docs,tests @w1:app apply=docs,tests Join the two";

    /// Run `REWORKED` up to its `join`: `core` made `V1`, and `docs` and `tests` built on it.
    fn built() -> (Plan, BTreeMap<String, StepState>) {
        let plan = Plan::parse(REWORKED).unwrap();
        let no_base = |_: &str| None;
        let mut states = BTreeMap::new();
        ran(&plan, &mut states, "core", "V1", no_base);
        ran(&plan, &mut states, "docs", "V1+D", no_base);
        ran(&plan, &mut states, "tests", "V1+T", no_base);
        (plan, states)
    }

    /// As [`built`], then `ok` asked for changes and `core` was done again from its work, as
    /// `V2`.
    fn reworked() -> (Plan, BTreeMap<String, StepState>) {
        let (plan, mut states) = built();
        // Done again from its earlier work, it keeps what that started from.
        let first = states["core"].built_on().cloned();
        let (id, again) = done("core", Some("V2"));
        states.insert(id, again.built_on_with(first));
        let (id, approved) = done("ok", None);
        states.insert(id, approved);
        (plan, states)
    }

    /// Issue #2309: a fan-in starts from the work of the first step it applies and merges the
    /// others' onto it in the order `apply=` names them. The work they share from an earlier
    /// step goes with each, so only what it adds is merged; work there already isn't merged
    /// again; and one that starts from the same earlier run's work as the first shares that.
    /// A step it applies that left no patch is named.
    #[test]
    fn a_fan_in_starts_from_the_first_steps_work_and_merges_the_others_in_order() {
        let plan = Plan::parse(
            "a @w1:app Lay the ground\n\
             b after a @w1:app apply=a Write the core\n\
             c after a @w1:app apply=a Write the tests\n\
             d @w1:app Write the docs\n\
             join after b,c,d @w1:app apply=c,d,b Join them\n\
             again after b,a @w1:app apply=b,a Join what b has already\n\
             e @w1:app base=r1:x Go on from x\n\
             f @w1:app base=r1:x Go on from x too\n\
             g after e,f @w1:app apply=e,f Join e and f",
        )
        .unwrap();
        let base = |base: &str| (base == "r1:x").then(|| "X".to_owned());
        // Each step keeps what the work it started from was made on, as in a run.
        let mut states = BTreeMap::new();
        for (id, patch) in [
            ("a", "A"),
            ("b", "A+B"),
            ("c", "A+C"),
            ("d", "D"),
            ("e", "X+E"),
            ("f", "X+F"),
        ] {
            ran(&plan, &mut states, id, patch, base);
        }
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let applied = |id: &str, states: &BTreeMap<String, StepState>| {
            applied_work(&plan, step(id), states, base).map(|(patch, fan_in, _)| (patch, fan_in))
        };
        let (patch, fan_in) = applied("join", &states).unwrap();
        assert_eq!(patch.as_deref(), Some("A+C"));
        let fan_in = fan_in.unwrap();
        assert_eq!(fan_in.first, "c");
        assert_eq!(
            fan_in.merges,
            [work("d", "D", None), work("b", "A+B", Some("A"))]
        );
        // b's work has a's: nothing is left to merge.
        assert_eq!(applied("again", &states), Ok((Some("A+B".into()), None)));
        let (patch, fan_in) = applied("g", &states).unwrap();
        assert_eq!(patch.as_deref(), Some("X+E"));
        assert_eq!(fan_in.unwrap().merges, [work("f", "X+F", Some("X"))]);
        // One step, as before: its patch alone.
        assert_eq!(applied("b", &states), Ok((Some("A".into()), None)));
        assert_eq!(applied("a", &states), Ok((None, None)));
        let mut empty = states.clone();
        empty.extend([done("d", None)]);
        assert_eq!(applied("join", &empty), Err("d".to_owned()));
    }

    /// Issue #2795: of `.proofkin/`, a step's earlier work may change the files the steps whose
    /// work it holds name: along its chain (the step it applies, and the ones that one applied),
    /// with an earlier run's it starts from; a fan-in's merged step by its own chain; and never
    /// the files the plan's other steps name. An earlier run's that can't be read fails.
    #[test]
    fn earlier_work_may_change_the_files_named_along_its_own_chain_only() {
        let plan = Plan::parse(
            "links @w1:app Change .proofkin/plan-conventions.md.\n\
             review after links @w1:app apply=links Change README.md.\n\
             skills @w1:app base=r1:x Change .proofkin/skills/x.md.\n\
             other @w1:app Change .proofkin/skills/y.md.\n\
             join after review,skills @w1:app apply=review,skills Change docs/trust.md.",
        )
        .unwrap();
        let base = |base: &str| -> anyhow::Result<BTreeSet<String>> {
            assert_eq!(base, "r1:x");
            Ok(BTreeSet::from(["docs/x.md".to_owned()]))
        };
        let named = |id: &str| named_in(&plan, id, &base).unwrap();
        assert_eq!(named("links"), [".proofkin/plan-conventions.md"]);
        // review applies links: its own earlier work holds links' too.
        assert_eq!(
            named("review"),
            [".proofkin/plan-conventions.md", "README.md"]
        );
        // join starts from review's work and merges skills', each by its own chain.
        assert_eq!(named("skills"), [".proofkin/skills/x.md", "docs/x.md"]);
        assert_eq!(
            named("join"),
            [
                ".proofkin/plan-conventions.md",
                ".proofkin/skills/x.md",
                "README.md",
                "docs/trust.md",
                "docs/x.md",
            ]
        );
        let unread = |_: &str| -> anyhow::Result<BTreeSet<String>> { anyhow::bail!("no run r1") };
        assert!(named_in(&plan, "skills", &unread).is_err());
        assert!(named_in(&plan, "review", &unread).is_ok());
    }

    /// Issue #2795: a fan-in's task says, for the patch it starts from, what the chain of the step
    /// it applies first names, and for each step it merges, what that one's chain names; a task
    /// with no earlier work says nothing, so its worker checks against the step's own names.
    #[test]
    fn a_fan_ins_task_names_each_works_files_by_the_steps_that_made_it() {
        let plan = Plan::parse(
            "links @w1:app Change .proofkin/plan-conventions.md.\n\
             skills @w1:app Change .proofkin/skills/x.md.\n\
             join after links,skills @w1:app apply=links,skills Change docs/trust.md.",
        )
        .unwrap();
        let no_base = |_: &str| -> anyhow::Result<BTreeSet<String>> { unreachable!() };
        let mut task = LlmTask::new(crate::llm::Provider::Copilot, "join");
        task.patch = Some("links' work".into());
        task.fan_in = Some(FanIn {
            first: "links".into(),
            merges: vec![work("skills", "skills' work", None)],
        });
        name_makers(&plan, &mut task, Some("links"), &no_base).unwrap();
        let names = |files: &[&str]| Some(files.iter().map(|&f| f.to_owned()).collect());
        assert_eq!(
            task.patch_changes,
            names(&[".proofkin/plan-conventions.md"])
        );
        assert_eq!(
            task.fan_in.unwrap().merges[0].changes,
            names(&[".proofkin/skills/x.md"])
        );

        let mut fresh = LlmTask::new(crate::llm::Provider::Copilot, "join");
        name_makers(&plan, &mut fresh, Some("links"), &no_base).unwrap();
        assert_eq!(fresh.patch_changes, None);
    }

    /// Issue #2309: after a sign-off's rework, a step done in parallel keeps work built on
    /// the step's earlier version. A fan-in merges it whole, rather than as what it adds to the
    /// version there now, which would undo the rework without a conflict; and the reworked step
    /// it applies after it isn't taken as there already. Work built on the version there is
    /// still shared.
    #[test]
    fn a_fan_in_shares_only_the_version_of_earlier_work_its_steps_were_built_on() {
        let (plan, states) = built();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let no_base = |_: &str| None;
        let (_, fan_in, _) = applied_work(&plan, step("both"), &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);
        // The approver asks for changes: core is done again; docs keeps its work.
        let (_, states) = reworked();
        let (patch, fan_in, _) = applied_work(&plan, step("join"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V2"));
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", None)]);
        let (patch, fan_in, _) = applied_work(&plan, step("back"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D"));
        assert_eq!(fan_in.unwrap().merges, [work("core", "V2", None)]);
        // Work both were built on is shared only while it is there in that version.
        let (_, fan_in, _) = applied_work(&plan, step("both"), &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", None)]);
    }

    /// The finished steps of a run of `REWORKED` that ended as `states`, as a resume reads them
    /// back from the saved run.
    fn reloaded(plan: &Plan, states: &BTreeMap<String, StepState>) -> BTreeMap<String, StepState> {
        let runs = tempfile::tempdir().unwrap();
        let mut run = crate::runs::RunRecord::new("boss", "b1", REWORKED, plan, states, 0);
        run.id = "run-1".into();
        run.save(runs.path()).unwrap();
        crate::resume::prepare(runs.path(), "run-1", "b1", &Default::default())
            .unwrap()
            .finished
    }

    /// Issue #2480: what each step was built on is kept with the run, so a boss that restarts,
    /// or a resume that reloads the run from disk, between a sign-off's rework and the fan-in
    /// joins as it would have before: the rework is kept, and work built on the earlier version
    /// is merged whole, where a mismatch shows as conflicts, never subtracted from the new one.
    /// Work built on the version there is still shared after the reload.
    #[test]
    fn a_fan_in_after_the_run_is_reloaded_keeps_a_sign_offs_rework() {
        let step = |plan: &Plan, id: &str| plan.steps.iter().find(|s| s.id == id).cloned();
        let no_base = |_: &str| None;
        let (plan, states) = built();
        let states = reloaded(&plan, &states);
        let both = step(&plan, "both").unwrap();
        let (_, fan_in, _) = applied_work(&plan, &both, &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);

        let (plan, states) = reworked();
        let states = reloaded(&plan, &states);
        assert_eq!(states["core"].built_on(), Some(&BTreeMap::new()));
        let join = step(&plan, "join").unwrap();
        let (patch, fan_in, _) = applied_work(&plan, &join, &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V2"));
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", None)]);
        let back = step(&plan, "back").unwrap();
        let (patch, fan_in, _) = applied_work(&plan, &back, &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D"));
        assert_eq!(fan_in.unwrap().merges, [work("core", "V2", None)]);
    }

    /// Issue #2480: a step saved before what it was built on was kept reads back without it,
    /// and a fan-in merges its work whole: it is neither taken as there already nor subtracted
    /// from the work of another step.
    #[test]
    fn a_step_saved_without_what_it_was_built_on_is_merged_whole() {
        let plan = Plan::parse(REWORKED).unwrap();
        let old = |output: &str, patch: &str| {
            let json =
                format!(r#"{{"status":"done","peer":"w1","output":"{output}","verified":true}}"#);
            let state: StepState = serde_json::from_str(&json).unwrap();
            assert_eq!(state.built_on(), None);
            match state {
                StepState::Done {
                    peer,
                    output,
                    evidence,
                    verified,
                    model,
                    note,
                    pull,
                    built_on,
                    ..
                } => StepState::Done {
                    peer,
                    output,
                    evidence,
                    verified,
                    patch: Some(patch.into()),
                    model,
                    note,
                    pull,
                    built_on,
                },
                other => panic!("not done: {other:?}"),
            }
        };
        let states: BTreeMap<String, StepState> = [
            ("core".to_owned(), old("did core", "V2")),
            ("docs".to_owned(), old("did docs", "V1+D")),
            ("tests".to_owned(), old("did tests", "V1+T")),
        ]
        .into();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let no_base = |_: &str| None;
        let (patch, fan_in, _) = applied_work(&plan, step("join"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V2"));
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", None)]);
        let (patch, fan_in, _) = applied_work(&plan, step("back"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D"));
        assert_eq!(fan_in.unwrap().merges, [work("core", "V2", None)]);
        let (_, fan_in, _) = applied_work(&plan, step("both"), &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", None)]);
    }

    /// Issue #2480: the hash of each earlier patch a step was built on is saved with the run
    /// and with a step sent to a peer, and reads back the same.
    #[test]
    fn what_each_step_was_built_on_round_trips_through_the_saved_record() {
        let (plan, states) = reworked();
        let runs = tempfile::tempdir().unwrap();
        let mut run = crate::runs::RunRecord::new("boss", "b1", REWORKED, &plan, &states, 0);
        run.id = "run-1".into();
        run.save(runs.path()).unwrap();
        let docs = states["docs"].built_on().unwrap();
        assert_eq!(docs, &BTreeMap::from([("core".into(), version("V1"))]));
        let saved = std::fs::read_to_string(runs.path().join("run-1").join("run.json")).unwrap();
        assert!(saved.contains(&version("V1")), "{saved}");
        let loaded = crate::runs::RunRecord::load(runs.path(), "run-1").unwrap();
        let kept: BTreeMap<_, _> = loaded
            .steps
            .iter()
            .filter_map(|s| Some((s.step.id.as_str(), s.state.built_on()?)))
            .collect();
        let made: BTreeMap<_, _> = states
            .iter()
            .filter_map(|(id, state)| Some((id.as_str(), state.built_on()?)))
            .collect();
        assert_eq!(kept, made);
        assert_eq!(
            kept.keys().collect::<Vec<_>>(),
            [&"core", &"docs", &"tests"]
        );
        let sent = crate::plan::SentStep {
            built_on: Some(docs.clone()),
            ..serde_json::from_str(
                r#"{"peer":"me","task_id":1,"kind":"approval","title":"ok","text":"Is it right?"}"#,
            )
            .unwrap()
        };
        let json = serde_json::to_string(&sent).unwrap();
        let back: crate::plan::SentStep = serde_json::from_str(&json).unwrap();
        assert_eq!(back.built_on.as_ref(), Some(docs));
    }

    /// Issue #2480: a boss that restarts goes on with what each step started from, as it kept
    /// it for the restart, for a step it had sent that ends after the restart too; and a resume
    /// that does a step again from its earlier work keeps what that work started from. A fan-in
    /// after either shares the work they were built on as before.
    #[test]
    fn a_step_ending_after_a_restart_or_done_again_by_a_resume_keeps_what_it_was_built_on() {
        let (plan, states) = built();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let no_base = |_: &str| None;
        fn kept_again<T: serde::Serialize + serde::de::DeserializeOwned>(kept: &T) -> T {
            serde_json::from_str(&serde_json::to_string(kept).unwrap()).unwrap()
        }
        // Kept for a restart while `tests` ran: `core` and `docs` had ended. What it was sent
        // with is written and read back.
        let finished: BTreeMap<String, StepState> = ["core", "docs"]
            .into_iter()
            .map(|id| (id.to_owned(), states[id].clone()))
            .collect();
        let sent = crate::plan::SentStep {
            built_on: states["tests"].built_on().cloned(),
            ..serde_json::from_str(
                r#"{"peer":"w1","task_id":1,"kind":"approval","title":"t","text":"Test it"}"#,
            )
            .unwrap()
        };
        let restarted = Resume {
            finished,
            sent: kept_again(&BTreeMap::from([("tests".to_owned(), sent)])),
            ..Resume::default()
        };
        let from = kept(&restarted);
        let mut after = restarted.finished.clone();
        let (id, ended) = done("tests", Some("V1+T"));
        after.insert(id, ended.built_on_with(from.get("tests").cloned()));
        let (_, fan_in, _) = applied_work(&plan, step("both"), &after, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);

        // A resume sends `docs` back: done again from its work, it keeps what that started from.
        let rework = crate::plan::Rework {
            signoff: "both".into(),
            by: "w1".into(),
            note: String::new(),
            patch: Some("V1+D".into()),
            labels: Vec::new(),
            previous_answer: None,
            found: Vec::new(),
            built_on: states["docs"].built_on().cloned(),
        };
        let resumed = Resume {
            finished: ["core", "tests"]
                .into_iter()
                .map(|id| (id.to_owned(), states[id].clone()))
                .collect(),
            redo: kept_again(&BTreeMap::from([("docs".to_owned(), rework)])),
            ..Resume::default()
        };
        let from = kept(&resumed);
        let mut after = resumed.finished.clone();
        let (id, again) = done("docs", Some("V1+D2"));
        after.insert(id, again.built_on_with(from.get("docs").cloned()));
        let (patch, fan_in, _) = applied_work(&plan, step("both"), &after, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D2"));
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);
    }

    /// `apply=` reads as it was saved before fan-ins, a step's name or null, and as a list;
    /// one step is saved as its name, several as a list.
    #[test]
    fn apply_is_saved_as_one_name_or_a_list_and_reads_back_either_way() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Saved {
            #[serde(default, with = "applied")]
            apply: Vec<String>,
        }
        let json = |apply: &[&str]| {
            let saved = Saved {
                apply: apply.iter().map(|s| s.to_string()).collect(),
            };
            serde_json::to_value(&saved).unwrap()
        };
        assert_eq!(json(&[]), serde_json::json!({ "apply": null }));
        assert_eq!(json(&["a"]), serde_json::json!({ "apply": "a" }));
        assert_eq!(
            json(&["a", "b"]),
            serde_json::json!({ "apply": ["a", "b"] })
        );
        let read = |text: &str| serde_json::from_str::<Saved>(text).unwrap().apply;
        assert_eq!(read(r#"{"apply":"a"}"#), ["a"]);
        assert_eq!(read(r#"{"apply":["a","b"]}"#), ["a", "b"]);
        assert!(read(r#"{"apply":null}"#).is_empty());
        assert!(read("{}").is_empty());
    }

    /// Issue #2974: a fan-in's attempts after one whose checks failed run on the model the
    /// first step it applies that names one names, in `apply=` order, with that step's effort,
    /// also when a later one names another; with none naming one, on the worker's default.
    /// Never on the light model the fan-in names, nor on a model of a step that runs on another
    /// provider. A fan-in with no `attempts=` makes 2, one that names them keeps them, and a
    /// step that applies one step's work is as before.
    #[test]
    fn a_joins_retry_runs_on_the_first_applied_steps_model_else_the_peers_default() {
        let plan = Plan::parse(
            "plain @w1:app Lay the ground\n\
             more @w1:app Write more\n\
             code @w1:app model=code-model effort=high Write the core\n\
             other @w1:app model=other-model Write the docs\n\
             codex @w1:app using codex model=codex-model effort=high Write the tests\n\
             join after plain,code,other @w1:app apply=plain,code,other model=light-model \
             effort=low verify=clippy Join them\n\
             back after code,other @w1:app apply=other,code model=light-model verify=clippy \
             attempts=3 Join them the other way\n\
             bare after plain,more @w1:app apply=plain,more model=light-model Join the two\n\
             mixed after codex,other @w1:app apply=codex,other model=light-model Join those\n\
             apart after codex,plain @w1:app apply=codex,plain model=light-model Join these\n\
             one after code @w1:app apply=code verify=clippy Build on it",
        )
        .unwrap();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let retry = |id: &str| join_retry(&plan, step(id));
        let on = |model: Option<&str>, effort: Option<&str>| {
            Some(JoinRetry {
                model: model.map(Into::into),
                effort: effort.map(Into::into),
            })
        };
        assert_eq!(retry("join"), on(Some("code-model"), Some("high")));
        assert_eq!(retry("back"), on(Some("other-model"), None));
        assert_eq!(retry("bare"), on(None, None));
        assert_eq!(retry("mixed"), on(Some("other-model"), None));
        assert_eq!(retry("apart"), on(None, None));
        assert_eq!(retry("one"), None);
        assert_eq!(step("join").model.as_deref(), Some("light-model"));
        let tries = |id: &str| attempts(step(id));
        assert_eq!(tries("join"), Some(2));
        assert_eq!(tries("back"), Some(3));
        assert_eq!(tries("bare"), Some(2));
        assert_eq!(tries("one"), None);
    }
}
