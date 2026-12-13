//! Steps that apply the work of several earlier steps (`apply=a,b`, #2309): a fan-in starts
//! only once all of them are done, from the first one's work, and its worker merges the others'
//! onto it in the order `apply=` names them. Work they share from an earlier step is merged
//! once: each goes with the part of it already there, so only what it adds is merged.

use std::collections::BTreeMap;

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
pub(super) fn applied_work(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    base_patch: impl Fn(&str) -> Option<String>,
) -> Result<(Option<String>, Option<FanIn>), String> {
    let patch_of = |work: &str| match work.strip_prefix("base=") {
        Some(base) => base_patch(base),
        None => match states.get(work) {
            Some(StepState::Done { patch, .. }) => patch.clone(),
            _ => None,
        },
    };
    let Some((first, others)) = step.apply.split_first() else {
        return Ok((None, None));
    };
    let patch = patch_of(first).ok_or_else(|| first.clone())?;
    let mut there = work_in(plan, first);
    let mut merges = Vec::new();
    for other in others {
        if there.contains(other) {
            continue;
        }
        let theirs = patch_of(other).ok_or_else(|| other.clone())?;
        let made = work_in(plan, other);
        // Of the earlier work in it that is there already, that of the step with the most.
        let mut shared: Option<(usize, String)> = None;
        for earlier in made.iter().skip(1).filter(|w| there.contains(w)) {
            let size = work_in(plan, earlier).len();
            if shared.as_ref().is_some_and(|(most, _)| *most >= size) {
                continue;
            }
            if let Some(patch) = patch_of(earlier) {
                shared = Some((size, patch));
            }
        }
        merges.push(StepWork {
            step: other.clone(),
            patch: theirs,
            shared: shared.map(|(_, patch)| patch),
        });
        for work in made {
            if !there.contains(&work) {
                there.push(work);
            }
        }
    }
    let fan_in = (!merges.is_empty()).then(|| FanIn {
        first: first.clone(),
        merges,
    });
    Ok((Some(patch), fan_in))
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
        let (patch, fan_in) = applied_work(&plan, step("join"), &states, base).unwrap();
        assert_eq!(patch.as_deref(), Some("A+C"));
        let fan_in = fan_in.unwrap();
        assert_eq!(fan_in.first, "c");
        assert_eq!(
            fan_in.merges,
            [work("d", "D", None), work("b", "A+B", Some("A"))]
        );
        // b's work has a's: nothing is left to merge.
        assert_eq!(
            applied_work(&plan, step("again"), &states, base),
            Ok((Some("A+B".into()), None))
        );
        let (patch, fan_in) = applied_work(&plan, step("g"), &states, base).unwrap();
        assert_eq!(patch.as_deref(), Some("X+E"));
        assert_eq!(fan_in.unwrap().merges, [work("f", "X+F", Some("X"))]);
        // One step, as before: its patch alone.
        assert_eq!(
            applied_work(&plan, step("b"), &states, base),
            Ok((Some("A".into()), None))
        );
        assert_eq!(
            applied_work(&plan, step("a"), &states, base),
            Ok((None, None))
        );
        let mut empty = states.clone();
        empty.extend([done("d", None)]);
        assert_eq!(
            applied_work(&plan, step("join"), &empty, base),
            Err("d".to_owned())
        );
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
