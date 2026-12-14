//! Steps that apply the work of several earlier steps (`apply=a,b`, #2309): a fan-in starts
//! only once all of them are done, from the first one's work, and its worker merges the others'
//! onto it in the order `apply=` names them. Work they share from an earlier step is merged
//! once: each goes with the part of it already there, so only what it adds is merged.

use std::collections::{BTreeMap, HashMap};

use super::{Plan, Step, StepState};
use crate::llm::{FanIn, StepWork};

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

/// The work `step` starts from, as `states` has it: the patch of the first step it applies,
/// and for a fan-in, the others' work its worker merges onto it, in order (see [`FanIn`]).
/// Each of those goes with the work it shares with what is merged before it, the most of it
/// one earlier step made (an earlier step's both build on, or an earlier run's both start
/// from, which `base_patch` gives, by `RUN:STEP`), so that only what it adds is merged; one
/// whose work is there already isn't merged again. Fails with the name of a step it applies
/// that left no patch.
///
/// Work counts as shared, or there already, only in the version that is there: `built_on`
/// has what each step this run sent started from (see [`BuiltOn`]), so that one built on a
/// version of a step's work that was done again since (a sign-off's rework, say) is merged
/// whole, and what changed between them reaches the worker as conflicts rather than being
/// undone. A step without a record is taken to have started from what the plan says, as its
/// work now is. Also gives what `step` starts from, for `built_on`.
pub(super) fn applied_work(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    base_patch: impl Fn(&str) -> Option<String>,
    built_on: &HashMap<String, BuiltOn>,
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
        let Some(recorded) = built_on.get(id) else {
            return work_in(plan, id)
                .into_iter()
                .filter_map(|work| patch_of(&work).map(|patch| (work, version(&patch))))
                .collect();
        };
        let mut has = recorded.clone();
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

/// The work a step's patch was made on (see [`applied_work`]): each step's, or earlier run's
/// (`base=RUN:STEP`), by the [`version`] of its patch then.
pub(super) type BuiltOn = BTreeMap<String, u64>;

/// Which version of a step's work `patch` is.
fn version(patch: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    patch.hash(&mut hasher);
    hasher.finish()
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
        };
        (id.to_owned(), state)
    }

    fn work(step: &str, patch: &str, shared: Option<&str>) -> StepWork {
        StepWork {
            step: step.into(),
            patch: patch.into(),
            shared: shared.map(Into::into),
        }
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
        let states: BTreeMap<String, StepState> = [
            done("a", Some("A")),
            done("b", Some("A+B")),
            done("c", Some("A+C")),
            done("d", Some("D")),
            done("e", Some("X+E")),
            done("f", Some("X+F")),
        ]
        .into_iter()
        .collect();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let base = |base: &str| (base == "r1:x").then(|| "X".to_owned());
        // No step has a record: each started from what the plan says.
        let applied = |id: &str, states: &BTreeMap<String, StepState>| {
            applied_work(&plan, step(id), states, base, &HashMap::new())
                .map(|(patch, fan_in, _)| (patch, fan_in))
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

    /// Issue #2309: after a sign-off's rework, a step done in parallel keeps work built on
    /// the step's earlier version. A fan-in merges it whole, rather than as what it adds to the
    /// version there now, which would undo the rework without a conflict; and the reworked step
    /// it applies after it isn't taken as there already. Work built on the version there is
    /// still shared.
    #[test]
    fn a_fan_in_shares_only_the_version_of_earlier_work_its_steps_were_built_on() {
        let plan = Plan::parse(
            "core @w1:app Write the export\n\
             docs after core @w1:app apply=core Document its API\n\
             tests after core @w1:app apply=core Test it\n\
             ok after core approve @me Is the export right?\n\
             join after core,docs,ok @w1:app apply=core,docs Join them\n\
             back after core,docs,ok @w1:app apply=docs,core Join them the other way\n\
             both after docs,tests @w1:app apply=docs,tests Join the two",
        )
        .unwrap();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let no_base = |_: &str| None;
        let mut states: BTreeMap<String, StepState> = [done("core", Some("V1"))].into();
        let mut built_on = HashMap::new();
        for id in ["core", "docs", "tests"] {
            let (_, _, from) = applied_work(&plan, step(id), &states, no_base, &built_on).unwrap();
            built_on.insert(id.to_owned(), from);
        }
        states.extend([done("docs", Some("V1+D")), done("tests", Some("V1+T"))]);
        let (_, fan_in, _) =
            applied_work(&plan, step("both"), &states, no_base, &built_on).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);
        // The approver asks for changes: core is done again; docs keeps its work.
        states.extend([done("core", Some("V2"))]);
        let (patch, fan_in, _) =
            applied_work(&plan, step("join"), &states, no_base, &built_on).unwrap();
        assert_eq!(patch.as_deref(), Some("V2"));
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", None)]);
        let (patch, fan_in, _) =
            applied_work(&plan, step("back"), &states, no_base, &built_on).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D"));
        assert_eq!(fan_in.unwrap().merges, [work("core", "V2", None)]);
        // Without a record, as before: what the plan says.
        let (_, fan_in, _) =
            applied_work(&plan, step("join"), &states, no_base, &HashMap::new()).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", Some("V2"))]);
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
}
