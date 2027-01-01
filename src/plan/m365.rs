//! Microsoft 365 content in a run: the labels what a step is sent holds, Work IQ searches and
//! answers, and the changes a step makes.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;

use super::routing::{fresh_recipients, within};
use super::{Plan, RunContext, Step, StepState, Target, WorkLog, WorkRecord, ancestors};
use crate::agent::{Agent, Delivered, PeerInfo};
use crate::evidence::Evidence;
use crate::knowledge::{labels_of_mark, union_labels};
use crate::protocol::{Phase, Progress};
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::changes::{self, Change, Outcome};
use crate::workiq::content::{Audience, DEFAULT_CAP, answer_section, retrieval_section};
use crate::workiq::context::retrieve_with_fallback;

#[cfg(doc)]
use super::Rework;

/// Why `step`'s Microsoft 365 content may not be sent to `name` (`id`) now, if it may not:
/// the plan check's test again, against the allowlist as it is at this moment, for the
/// labels [`sent_labels`] says the content has (`also`: those of the step's own earlier work
/// it is sent again, see [`Rework`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn m365_refusal(
    agent: &Agent,
    ctx: &RunContext,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    step: &Step,
    also: &[String],
    name: &str,
    id: &EndpointId,
) -> Option<String> {
    let labels = sent_labels(ctx, plan, states, step, also)?;
    fresh_recipients(agent, ctx).refusal_for_labels(step, &labels, name, id)
}

/// The Microsoft 365 labels of what `step`'s task holds when it is sent now, if it holds any
/// such content: those it is marked with (a mark without labels is `unlabeled`), those the
/// results of the steps it waits for hold as their peers' signed evidence says (a worker's
/// labeled knowledge), and `also`. A step that gets content from `workiq=` steps (its own,
/// or those it waits for) has the labels those found in this run instead of its own mark's
/// (empty while none are known: then a grant is all its peer needs).
pub(super) fn sent_labels(
    ctx: &RunContext,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    step: &Step,
    also: &[String],
) -> Option<Vec<String>> {
    let earlier = ancestors(plan, &step.id);
    let mut delivered: Vec<String> = also.to_vec();
    for before in &earlier {
        if let Some(labels) = states.get(before).and_then(result_labels) {
            delivered = union_labels(&delivered, &labels);
        }
    }
    let via_workiq = step.brings_m365()
        || plan
            .steps
            .iter()
            .any(|s| s.brings_m365() && earlier.contains(&s.id));
    if !via_workiq {
        let own = step.m365.as_deref().map(labels_of_mark);
        if own.is_none() && delivered.is_empty() {
            return None;
        }
        return Some(union_labels(&own.unwrap_or_default(), &delivered));
    }
    let found = ctx.work_log.records();
    let mut labels = union_labels(step.m365.as_deref().unwrap_or_default(), &delivered);
    for before in &earlier {
        if let Some(record) = found.get(before) {
            labels = union_labels(&labels, &record.labels);
        }
    }
    Some(labels)
}

/// The Microsoft 365 labels a step's result holds, as its peer's signed evidence says: those
/// of the work context it was sent and that its requester marked it with, and of the
/// knowledge its worker's own memory put in its task (see [`crate::factory::memory`]). A
/// failed step's output counts too. None if it names none.
pub fn result_labels(state: &StepState) -> Option<Vec<String>> {
    let (StepState::Done {
        evidence: Some(evidence),
        ..
    }
    | StepState::Failed {
        evidence: Some(evidence),
        ..
    }) = state
    else {
        return None;
    };
    let labels = evidence_labels(evidence);
    (!labels.is_empty()).then_some(labels)
}

pub(super) fn evidence_labels(evidence: &Evidence) -> Vec<String> {
    evidence.context.iter().fold(Vec::new(), |labels, part| {
        union_labels(&labels, &part.labels)
    })
}

/// `plan` with each finished step marked with the labels its result holds (see
/// [`result_labels`]), so the steps after it and what it saves as knowledge are marked too.
pub fn with_result_labels(plan: &Plan, states: &BTreeMap<String, StepState>) -> Plan {
    let mut plan = plan.clone();
    for step in &mut plan.steps {
        if let Some(labels) = states.get(&step.id).and_then(result_labels) {
            let own = step.m365.as_deref().map(labels_of_mark).unwrap_or_default();
            step.m365 = Some(union_labels(&own, &labels));
        }
    }
    plan
}

/// Searches Work IQ for `step` (which goes to `peer`) and returns the prompt section for
/// what `peer` may receive. The labels kept, the sources and the section are logged in `ctx`.
pub(super) async fn search_work(
    agent: &Agent,
    ctx: &RunContext,
    step: &Step,
    peer: &PeerInfo,
    on_update: &mut impl FnMut(&str, &StepState),
) -> Result<crate::workiq::content::Section> {
    let Some(work) = &ctx.work_context else {
        bail!("Work IQ isn't set up for this run");
    };
    let Some((strategy, capabilities)) = step.workiq_request() else {
        return Ok(Default::default());
    };
    let audience = fresh_recipients(agent, ctx)
        .audience_of(&peer.id)
        .with_context(|| format!("{} has no Microsoft 365 grant", peer.name))?;
    let purpose = Purpose::Step {
        run: ctx.run_id.clone().unwrap_or_default(),
        step: step.id.clone(),
    };
    let call = match &audience {
        Audience::Local => CallContext::local(purpose),
        Audience::Peer { labels } => CallContext::peer(&peer.name, labels.clone(), purpose),
    };
    let query = step.workiq_query();
    let mut record = WorkRecord::default();
    let result = within(
        step.timeout,
        retrieve_with_fallback(
            work.as_ref(),
            &call,
            &query,
            strategy,
            &capabilities,
            |note| {
                record.grounding_fallback = true;
                on_update(
                    &step.id,
                    &StepState::Running {
                        peer: peer.name.clone(),
                        progress: Some(Progress::new(Phase::Running, note)),
                    },
                );
            },
        ),
    )
    .await;
    let section = result.and_then(|result| {
        let section = retrieval_section(&result, &audience, DEFAULT_CAP)?;
        record.sources = section.sources.clone();
        record.labels = section.labels.clone();
        record.kept = section.kept;
        record.withheld = section.withheld.total();
        record.request_ids = result.ids.to_string();
        if let Some(reported) = &section.reported_results {
            let hint =
                "Work IQ searches with the step's first sentence; start the step with what to find";
            let note =
                format!("Work IQ returned no results, though it reported: {reported}. {hint}");
            on_update(
                &step.id,
                &StepState::Running {
                    peer: peer.name.clone(),
                    progress: Some(Progress::new(Phase::Running, note.as_str())),
                },
            );
            record.no_results_note = Some(note);
        }
        if !section.text.is_empty() {
            record.sha256 = crate::evidence::sha256_hex(section.text.as_bytes());
        }
        record.text = section.text.clone();
        Ok(section)
    });
    if section.is_ok() || record.grounding_fallback {
        ctx.work_log.put(&step.id, record);
    }
    section
}

/// Asks Work IQ for `step`, a `@workiq` step, as the owner's own agent: `question` is the
/// step's words with the results of the steps before it, and the answer with its cited sources
/// is the step's output. What the citations carry is logged in `ctx` for the run record.
pub(super) fn ask_workiq(
    ctx: &RunContext,
    step: &Step,
    question: String,
) -> impl Future<Output = Result<Delivered>> + Send + 'static {
    let work = ctx.work_context.clone();
    let log = ctx.work_log.clone();
    let purpose = Purpose::Step {
        run: ctx.run_id.clone().unwrap_or_default(),
        step: step.id.clone(),
    };
    let (id, agent_id) = (step.id.clone(), step.agent.clone());
    async move {
        let Some(work) = work else {
            bail!("Work IQ isn't set up for this run");
        };
        let call = CallContext::local(purpose);
        let result = work.ask(&call, &question, agent_id.as_deref()).await?;
        let section = answer_section(&result, &Audience::Local, DEFAULT_CAP)?;
        log.put(
            &id,
            WorkRecord {
                sources: section.sources.clone(),
                labels: section.labels.clone(),
                kept: section.kept,
                withheld: section.withheld.total(),
                request_ids: result.ids.to_string(),
                ..WorkRecord::default()
            },
        );
        Ok(Delivered {
            ok: true,
            output: section.text,
            evidence: None,
            patch: None,
            verified: false,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            quota_refused: false,
            timing: Vec::new(),
            answer: None,
        })
    }
}

/// The Microsoft 365 changes sign-off `signoff` shows (docs/work-iq.md, section 7): for each
/// step before it whose changes a step after it makes, those changes and their SHA-256, as
/// its result proposes them.
pub(super) fn change_previews(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    signoff: &Step,
) -> Vec<String> {
    let earlier = ancestors(plan, &signoff.id);
    let mut shown = Vec::new();
    for maker in &plan.steps {
        let Some(proposer) = maker.applies_changes() else {
            continue;
        };
        if !earlier.contains(proposer) || !ancestors(plan, &maker.id).contains(&signoff.id) {
            continue;
        }
        let StepState::Done { output, .. } = &states[proposer] else {
            continue;
        };
        shown.push(match changes::proposed(output) {
            Ok(list) => changes::preview(proposer, &maker.id, &list.unwrap_or_default()),
            Err(e) => format!(
                "### Microsoft 365 changes step {proposer} proposes\n\nThey can't be read, so step {} makes none: {e:#}\n",
                maker.id
            ),
        });
    }
    shown
}

/// The Microsoft 365 changes step `proposer` proposed that `step` (`@workiq apply=proposer`)
/// makes, with their SHA-256, if you signed off exactly those: a sign-off `approve @me`
/// between them that you (`me`) approved, whose signed answer is for a request (`asked`, by
/// sign-off) that showed this list's SHA-256.
pub(super) fn signed_changes(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    asked: &HashMap<String, String>,
    me: &EndpointId,
    step: &Step,
    proposer: &str,
) -> std::result::Result<(Vec<Change>, String), String> {
    let StepState::Done { output, .. } = &states[proposer] else {
        return Err(format!("step {proposer} isn't done"));
    };
    let list = changes::proposed(output)
        .map_err(|e| {
            format!(
                "the Microsoft 365 changes step {proposer} proposed can't be read, so none was made: {e:#}"
            )
        })?
        .unwrap_or_default();
    let digest = changes::digest(&list);
    let before = ancestors(plan, &step.id);
    let mut lost = false;
    for signoff in plan.steps.iter().filter(|s| {
        s.approve
            && s.target == Target::Peer("me".into())
            && before.contains(&s.id)
            && ancestors(plan, &s.id).contains(proposer)
    }) {
        let StepState::Done {
            evidence: Some(evidence),
            verified: true,
            ..
        } = &states[&signoff.id]
        else {
            continue;
        };
        if evidence.kind != crate::evidence::EvidenceKind::Approval
            || evidence.approved != Some(true)
            || evidence.delegated
            || evidence.signer_id != me.to_string()
        {
            continue;
        }
        let Some(text) = asked.get(&signoff.id) else {
            lost = true;
            continue;
        };
        if crate::evidence::sha256_hex(text.as_bytes()) == evidence.prompt_sha256
            && changes::shown_in(text, proposer, &digest)
        {
            return Ok((list, digest));
        }
    }
    Err(if lost {
        format!(
            "you signed off the Microsoft 365 changes step {proposer} proposed before this agent restarted, and that request isn't kept: none was made; run the plan again to sign them off again"
        )
    } else {
        format!(
            "no sign-off of yours approved the Microsoft 365 changes step {proposer} proposed as they are now (SHA-256 {digest}): none was made"
        )
    })
}

/// Makes the Microsoft 365 changes step `proposer` proposed and you signed off (`list`, whose
/// SHA-256 is `digest`) for `step`, a `@workiq apply=` step: each once, in order, through the
/// run's audited Work IQ client, stopping at the first that fails or whose outcome is
/// unknown. Its result says how each ended; it fails unless all were made.
pub(super) fn apply_changes(
    ctx: &RunContext,
    step: &Step,
    proposer: &str,
    list: Vec<Change>,
    digest: String,
) -> impl Future<Output = Result<Delivered>> + Send + 'static {
    let work = ctx.work_context.clone();
    let purpose = Purpose::Step {
        run: ctx.run_id.clone().unwrap_or_default(),
        step: step.id.clone(),
    };
    let proposer = proposer.to_owned();
    async move {
        let mut outcomes = Vec::new();
        if !list.is_empty() {
            let Some(work) = work else {
                bail!("Work IQ isn't set up for this run");
            };
            let call = CallContext::local(purpose);
            for change in &list {
                let outcome = match work.change(&call, &change.tool, change.arguments()).await {
                    Ok(result) => Outcome::of(&change.tool, &result),
                    Err(e) => Outcome::of_error(&e),
                };
                let made = outcome.made();
                outcomes.push(outcome);
                if !made {
                    break;
                }
            }
        }
        let ok = outcomes.len() == list.len() && outcomes.iter().all(Outcome::made);
        Ok(Delivered {
            ok,
            output: changes::report(&proposer, &digest, &list, &outcomes),
            evidence: None,
            patch: None,
            verified: false,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            quota_refused: false,
            timing: Vec::new(),
            answer: None,
        })
    }
}

/// Why `delivered`, the result of `step`, fails: the Microsoft 365 changes it proposes, for a
/// later step to make, break a rule (see [`changes::proposed`]).
pub(super) fn proposal_problem(plan: &Plan, step: &Step, delivered: &Delivered) -> Option<String> {
    let made_later = plan
        .steps
        .iter()
        .any(|s| s.applies_changes() == Some(step.id.as_str()));
    if !delivered.ok || !made_later {
        return None;
    }
    changes::proposed(&delivered.output).err().map(|e| {
        format!(
            "the Microsoft 365 changes it proposes can't be made: {e:#}\n\n{}",
            delivered.output
        )
    })
}

/// `plan` with the labels each `workiq=` step's results turned out to have added to its
/// mark, so what a step saves as knowledge is marked with them.
pub fn with_actual_labels(plan: &Plan, log: &WorkLog) -> Plan {
    let found = log.records();
    let mut plan = plan.clone();
    for step in &mut plan.steps {
        if let Some(record) = found.get(&step.id) {
            step.m365 = Some(union_labels(
                step.m365.as_deref().unwrap_or_default(),
                &record.labels,
            ));
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::testing::step_labels;
    use crate::workiq::context::WorkContext;
    use std::sync::Arc;

    #[test]
    fn what_a_result_holds_marks_what_is_sent_after_it_and_a_mark_without_labels_stays() {
        let list = |names: &[&str]| -> Option<Vec<String>> {
            Some(names.iter().map(|n| n.to_string()).collect())
        };
        let key = iroh::SecretKey::generate().public();
        let mut e = Evidence::new(crate::evidence::EvidenceKind::Task, "w", key, key, 1);
        e.context = vec![crate::evidence::ContextUse {
            source: "knowledge".into(),
            sha256: String::new(),
            results: 1,
            labels: list(&["Confidential"]).unwrap(),
        }];
        let done = StepState::Done {
            peer: "w".into(),
            output: "Revenue was 12.".into(),
            evidence: Some(e.clone()),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        // A failed step's output holds what its evidence names too.
        let failed = StepState::Failed {
            peer: Some("w".into()),
            error: "Revenue was 12.".into(),
            evidence: Some(e),
            verified: true,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        };
        assert_eq!(result_labels(&failed), list(&["Confidential"]));
        assert_eq!(result_labels(&StepState::failed(None, "x".into())), None);

        // A step marked without labels holds unlabeled content: it still needs `unlabeled`
        // once its result names other labels, and so does what is sent after it.
        let mut plan = Plan::parse("a @w do\nb after a @w do\nc @w do").unwrap();
        plan.steps[0].m365 = Some(Vec::new());
        plan.steps[1].m365 = Some(Vec::new());
        let states: BTreeMap<String, StepState> = [("a".to_owned(), done)].into();
        let marked = with_result_labels(&plan, &states);
        assert_eq!(
            step_labels(&marked, "a"),
            list(&["unlabeled", "Confidential"])
        );
        let ctx = RunContext::default();
        assert_eq!(
            sent_labels(&ctx, &plan, &states, &plan.steps[1], &[]),
            list(&["unlabeled", "Confidential"])
        );
        // Nothing marked holds no such content, unless its earlier work it is sent again does.
        assert_eq!(sent_labels(&ctx, &plan, &states, &plan.steps[2], &[]), None);
        assert_eq!(
            sent_labels(
                &ctx,
                &plan,
                &states,
                &plan.steps[2],
                &list(&["HR"]).unwrap()
            ),
            list(&["HR"])
        );
    }

    #[tokio::test]
    async fn an_apply_step_fails_on_an_answered_403_and_sends_no_later_changes() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use serde_json::{Value, json};

        use crate::workiq::ToolResult;

        #[derive(Debug, Default)]
        struct FakeWork(AtomicUsize);

        #[async_trait::async_trait]
        impl WorkContext for FakeWork {
            async fn retrieve(
                &self,
                _: &CallContext,
                _: &str,
                _: &str,
                _: &[&str],
            ) -> Result<ToolResult> {
                unreachable!("an apply step only makes changes")
            }

            async fn change(&self, _: &CallContext, _: &str, _: Value) -> Result<ToolResult> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(ToolResult {
                    content: Vec::new(),
                    structured_content: Some(json!({
                        "statusCode": 403,
                        "error": { "code": "ErrorAccessDenied" },
                    })),
                    is_error: false,
                    ids: Default::default(),
                })
            }
        }

        let plan = Plan::parse(
            "draft @workiq Draft the changes\n\
             ok after draft approve @me Make them?\n\
             apply after ok @workiq apply=draft",
        )
        .unwrap();
        let list = ["first", "second"]
            .into_iter()
            .map(|id| Change {
                tool: "delete_entity".into(),
                path: format!("/me/events/{id}"),
                body: None,
                if_match: None,
            })
            .collect::<Vec<_>>();
        let digest = changes::digest(&list);
        let work = Arc::new(FakeWork::default());
        let ctx = RunContext {
            work_context: Some(work.clone()),
            ..RunContext::default()
        };
        let delivered = apply_changes(&ctx, &plan.steps[2], "draft", list, digest)
            .await
            .unwrap();
        assert!(!delivered.ok);
        let text = &delivered.output;
        assert!(
            text.contains("1. Delete /me/events/first: failed:"),
            "{text}"
        );
        assert!(
            text.contains("delete_entity tool answered 403: ErrorAccessDenied"),
            "{text}"
        );
        assert!(text.contains("Not made, after change 1: 2."), "{text}");
        assert_eq!(work.0.load(Ordering::Relaxed), 1);
    }
}
