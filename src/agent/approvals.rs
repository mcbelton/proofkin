use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::EndpointId;
use tokio::sync::{oneshot, watch};

use super::delegation::{CancelOnDrop, reply_result};
use super::peer_upgrade::{Restarting, UPGRADING, Work, WorkKind};
use super::{Agent, Delivered, Event, Inner, PeerGone, PendingTask, SendCheck, peer_control};
use crate::audit::{AuditEntry, AuditLog};
use crate::evidence::{Evidence, EvidenceKind, sha256_hex};
use crate::llm::{Executor, LlmTask};
use crate::owner_keeps::{SetBy, Settings, Who, who_signs_off};
use crate::protocol::{Message, Origin};

/// What an answer to this agent's own request is told once a restart holds the agent idle:
/// the request comes back with it, to be answered then (#1800).
pub const RESTARTING_ANSWER: &str = "This agent is restarting in a moment to finish its upgrade. \
     Answer again once it's back: it asks you again then.";

/// How long an answer to this agent's own request holds it busy once the work that waits for
/// it has it, such as a plan run, which takes it in at once with its own hold (#1800).
const ANSWER_HAND_ON: Duration = Duration::from_secs(5);

/// An approval request waiting for this agent's user.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ApprovalInfo {
    pub id: u64,
    pub from: String,
    pub title: String,
    pub text: String,
    /// When it came, in Unix milliseconds: the web UI's Needs you strip says since when it
    /// waits (#2619).
    pub asked_ms: u64,
    /// It comes with something to preview: "prototype" or "review pack" (see
    /// [`Agent::approval_preview`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<&'static str>,
    /// The owner's own plan sign-off can show the work it was asked to approve.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub plan_signoff: bool,
    /// It may also be answered by asking for changes (see [`Answer::Changes`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub changes: bool,
    /// Why the boss left a delegated sign-off for the owner to answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegation_error: Option<String>,
    /// A peer asks this agent to approve this pull request with its GitHub account (#1128):
    /// approving posts the APPROVE review; declining needs no note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
    /// A plan step waits for it to take a topic or skill of the owner's to a peer outside its
    /// sharing scope (#1551): approving shares it this once, rejecting runs the step without
    /// it (see [`Agent::answer_knowledge`] for more answers).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<super::KnowledgeAsk>,
}

/// A local sign-off's snapshot of the earlier work it covers, in plan order.
pub(crate) type ApprovalSteps = Arc<[(String, crate::plan::StepState)]>;

/// How often a sign-off that a setting keeps with its owner reads whether it still does (#4620).
const KEPT_REREAD: std::time::Duration = std::time::Duration::from_secs(2);

/// How a person answers an approval request (see [`Agent::answer`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Approve,
    Reject,
    /// Not yet: the work is done again with their note, then they are asked again. Only
    /// for a request that offers it ([`ApprovalInfo::changes`]).
    Changes,
}

enum Delegate<'a> {
    Model(&'a crate::signoff::Review, &'a crate::signoff::Verdict),
    ReleaseBump(&'a AuditLog, &'a AuditEntry),
}

/// How the signed answer to an approval request that asks for changes starts; the
/// approver's name and note follow (see [`Agent::answer`]).
pub const CHANGES_ASKED: &str = "Changes asked for by ";

/// An approval request: what the approver sees, and how they may answer it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalAsk {
    pub title: String,
    pub text: String,
    /// What they can look at before answering, by path in the project: the UX prototype,
    /// review decks and design documents (see [`crate::preview`]).
    pub preview: BTreeMap<String, String>,
    /// They may also ask for changes (see [`Answer::Changes`]).
    pub changes: bool,
}

/// Has a digital worker's owner sign off each Microsoft 365 change of their task (see
/// [`crate::workiq::gateway::ChangeApprover`]): a signed approval request to the owner's
/// agent, as an `approve @peer` step's is, that counts only as the owner's signed approval of
/// exactly its text.
struct OwnerSignOff {
    agent: Agent,
    owner: EndpointId,
}

#[async_trait::async_trait]
impl crate::workiq::gateway::ChangeApprover for OwnerSignOff {
    async fn approve(
        &self,
        title: &str,
        text: &str,
        wait: Duration,
    ) -> crate::workiq::gateway::Approval {
        use crate::workiq::gateway::Approval;
        // An approver signs what it shows: a longer text would be cut, and its sign-off
        // wouldn't be of this change.
        if text.chars().count() > MAX_APPROVAL_TEXT {
            return Approval::Failed(format!(
                "the change is too long to show for a sign-off (over {MAX_APPROVAL_TEXT} \
                 characters)"
            ));
        }
        let ask = ApprovalAsk {
            title: title.to_owned(),
            text: text.to_owned(),
            // They may also ask for it to be done otherwise: the model gets their note.
            changes: true,
            ..Default::default()
        };
        let id = self.agent.new_task_id();
        let asked = self.agent.request_approval_as(Some(self.owner), id, &ask);
        // Not answered in time: dropping the request withdraws it on the owner's agent.
        let delivered = match crate::awake::timeout(wait, asked).await {
            None => return Approval::TimedOut,
            Some(Err(e)) => {
                return Approval::Failed(format!("the sign-off couldn't be asked for: {e:#}"));
            }
            Some(Ok(delivered)) => delivered,
        };
        let Some(evidence) = &delivered.evidence else {
            return Approval::Failed(format!(
                "the sign-off couldn't be asked for: {}",
                delivered.output
            ));
        };
        let signed = delivered.verified
            && evidence.kind == EvidenceKind::Approval
            && evidence.signer_id == self.owner.to_string()
            && evidence.prompt_sha256 == sha256_hex(text.as_bytes());
        if !signed {
            return Approval::Failed("the answer isn't the owner's sign-off of this change".into());
        }
        match evidence.approved {
            Some(true) => Approval::Approved,
            _ => Approval::Declined(
                delivered
                    .output
                    .split_once(": ")
                    .map(|(_, note)| note.trim().to_owned())
                    .unwrap_or_default(),
            ),
        }
    }

    fn notice_failed(&self, title: &str, error: &str) {
        self.agent.notice_failed(title, error);
    }
}

pub(super) struct IncomingApproval {
    pub(super) info: ApprovalInfo,
    pub(super) requester: EndpointId,
    pub(super) task_id: u64,
    preview: crate::preview::Sources,
    steps: Option<ApprovalSteps>,
}

/// Most open approval requests one peer may have with this agent.
pub(super) const MAX_OPEN_APPROVALS: usize = 20;
/// The most of a request's text an approver is shown and signs, in characters.
pub(super) const MAX_APPROVAL_TEXT: usize = 20_000;

impl Agent {
    /// Reads the setting and subscribes from that same version, so an enable that
    /// races with opening a sign-off can't be missed.
    pub(crate) fn reload_delegate_setting(
        &self,
        profile: &crate::profile::Profile,
    ) -> Result<(crate::profile::Profile, watch::Receiver<bool>)> {
        let setting = self.inner.delegate_signoffs.lock().unwrap();
        let fresh = profile.reload()?;
        if setting.send_if_modified(|enabled| {
            let changed = *enabled != fresh.config.delegate_signoffs;
            *enabled = fresh.config.delegate_signoffs;
            changed
        }) {
            let _ = self.inner.events.send(Event::DelegateSettingChanged);
        }
        Ok((fresh, setting.subscribe()))
    }

    /// Asks a team member (a connected peer, or with `None` this agent's own user) to
    /// approve something, and waits for the signed answer (`ok` = approved).
    pub async fn request_approval(
        &self,
        peer: Option<EndpointId>,
        title: &str,
        text: &str,
    ) -> Result<Delivered> {
        self.request_approval_with(peer, title, text, BTreeMap::new())
            .await
    }

    /// Like [`Agent::request_approval`], with what the approver can preview before
    /// answering: the UX prototype, review decks and design documents, by path in the
    /// project (see [`crate::preview`]).
    pub async fn request_approval_with(
        &self,
        peer: Option<EndpointId>,
        title: &str,
        text: &str,
        preview: BTreeMap<String, String>,
    ) -> Result<Delivered> {
        let task_id = self.inner.new_task_id();
        let ask = ApprovalAsk {
            title: title.to_owned(),
            text: text.to_owned(),
            preview,
            changes: false,
        };
        self.request_approval_as(peer, task_id, &ask).await
    }

    /// Asks for approval `ask` as request `task_id` (see [`Agent::new_task_id`]): a plan
    /// run keeps it, to wait for the same request again after a restart (the approver
    /// keeps one request per id, so it isn't asked twice).
    pub async fn request_approval_as(
        &self,
        peer: Option<EndpointId>,
        task_id: u64,
        ask: &ApprovalAsk,
    ) -> Result<Delivered> {
        self.ask_approval(peer, task_id, ask, false, None, None, None)
            .await
    }

    /// Waits again for approval request `task_id`, which a plan run of this agent sent
    /// before it restarted (see [`crate::plan::Resume`]): it is asked again, of an
    /// approver not connected yet when it connects; it fails if the approver isn't back
    /// within the task grace.
    pub async fn rejoin_approval(
        &self,
        peer: Option<EndpointId>,
        task_id: u64,
        ask: &ApprovalAsk,
    ) -> Result<Delivered> {
        self.ask_approval(peer, task_id, ask, true, None, None, None)
            .await
    }

    /// Asks for approval `ask`, or waits for it again (`rejoin`). `resend` is asked before the
    /// request goes to its approver, now and each time it is sent again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn ask_approval(
        &self,
        peer: Option<EndpointId>,
        task_id: u64,
        ask: &ApprovalAsk,
        rejoin: bool,
        steps: Option<ApprovalSteps>,
        review: Option<crate::signoff::Review>,
        resend: Option<SendCheck>,
    ) -> Result<Delivered> {
        ensure!(!self.standby(), "{}", peer_control::STANDBY);
        self.inner.reserve_task_id(task_id);
        if let Some(peer) = peer
            && let Some(why) = self.refused_send(peer, task_id, resend.as_ref())
        {
            bail!(why);
        }
        let (reply, rx) = oneshot::channel();
        let me = self.id();
        let target = peer.unwrap_or(me);
        let request = (target != me).then(|| Message::ApprovalRequest {
            task_id,
            title: ask.title.clone(),
            text: ask.text.clone(),
            preview: ask.preview.clone(),
            prototype: BTreeMap::new(),
            changes: ask.changes,
        });
        self.inner.pending.lock().unwrap().insert(
            task_id,
            PendingTask {
                peer: target,
                work: None,
                reply,
                request: request.clone(),
                resend,
                progress: None,
                rejoining: false,
                queued: false,
                outages: Default::default(),
                pull: Default::default(),
            },
        );
        let local = if target == me {
            let id = self.inner.add_approval(
                me,
                self.inner.name.clone(),
                task_id,
                ask.clone(),
                steps.clone(),
            );
            if id.is_none() {
                self.inner.pending.lock().unwrap().remove(&task_id);
                bail!("there are already {MAX_OPEN_APPROVALS} open approval requests");
            }
            id
        } else {
            let sent = self
                .inner
                .peers
                .lock()
                .unwrap()
                .get(&target)
                .map(|h| request.clone().is_some_and(|r| h.tx.send(r).is_ok()));
            if rejoin {
                // Not connected yet: it goes out when the approver connects.
                self.inner.give_up_unless_back(target, task_id, false);
            } else if sent != Some(true) {
                self.inner.pending.lock().unwrap().remove(&task_id);
                return Err(PeerGone(format!("not connected to {}", target.fmt_short())).into());
            }
            None
        };
        let reply = self.await_reply(target, task_id, rx);
        if let (Some(id), Some(steps), Some(review)) = (local, steps, review) {
            if let Some(bump) = &review.release_bump {
                tokio::pin!(reply);
                let result = loop {
                    if let Some(answer) = self
                        .while_kept_for_owner(id, &review, &steps, reply.as_mut())
                        .await
                    {
                        return answer;
                    }
                    if review.interrupted {
                        break Err(anyhow!("the sign-off was superseded before the restart"));
                    }
                    let checked = bump.check(self, &steps, &review.profile).await;
                    // The check may have fetched from the host: the settings as saved now decide.
                    if checked.is_err() || self.kept_for_owner(&review, &steps).is_none() {
                        break checked;
                    }
                };
                let log = AuditLog::new(review.profile.audit_path());
                let entry = bump.audit(self, task_id, ask, &review.origin, &steps, &result);
                let decision = match result {
                    Ok(note) => {
                        self.answer_as(
                            id,
                            Answer::Approve,
                            &note,
                            Some(Delegate::ReleaseBump(&log, &entry)),
                        )
                        .await
                    }
                    Err(error) => log
                        .try_append(&entry)
                        .context("could not audit the release bump refusal")
                        .and(Err(error)),
                };
                if let Err(error) = decision {
                    self.approval_review_failed(id, &review, &error);
                }
                // A refused bump waits for its owner even if model delegation is on.
                return reply.await;
            }
            self.await_plan_approval(id, &review, ask, &steps, reply)
                .await
        } else {
            reply.await
        }
    }

    async fn await_plan_approval(
        &self,
        id: u64,
        review: &crate::signoff::Review,
        ask: &ApprovalAsk,
        steps: &ApprovalSteps,
        reply: impl Future<Output = Result<Delivered>>,
    ) -> Result<Delivered> {
        tokio::pin!(reply);
        let mut setting = self.inner.delegate_signoffs.lock().unwrap().subscribe();
        let mut just_asked = true;
        loop {
            let first = std::mem::take(&mut just_asked);
            let was_kept = self.kept_for_owner(review, steps).is_some();
            if let Some(answer) = self
                .while_kept_for_owner(id, review, steps, reply.as_mut())
                .await
            {
                return answer;
            }
            match self.reload_delegate_setting(&review.profile) {
                Ok((profile, observed)) => {
                    setting = observed;
                    if profile.config.delegate_signoffs {
                        tokio::select! {
                            biased;
                            result = &mut reply => return result,
                            result = self.review_approval(id, review, ask, steps, profile) => {
                                match result {
                                    Ok(()) => return reply.await,
                                    Err(error) => {
                                        self.approval_review_failed(id, review, &error);
                                        // Reviewed again once a setting made meanwhile is gone.
                                        if self.kept_for_owner(review, steps).is_some() {
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    } else if was_kept {
                        self.set_approval_review_reason(
                            id,
                            Some("delegated sign-offs are off".to_owned()),
                        );
                    } else if first {
                        self.set_approval_review_reason(
                            id,
                            Some("delegated sign-offs were off when this was asked".to_owned()),
                        );
                    }
                }
                Err(error) => self.approval_review_failed(id, review, &error),
            }
            // An answer ends this wait; withdrawing the request drops both futures.
            tokio::select! {
                biased;
                result = &mut reply => return result,
                changed = setting.changed() => {
                    if changed.is_err() {
                        return reply.await;
                    }
                }
            }
        }
    }

    async fn review_approval(
        &self,
        id: u64,
        review: &crate::signoff::Review,
        ask: &ApprovalAsk,
        steps: &ApprovalSteps,
        profile: crate::profile::Profile,
    ) -> Result<()> {
        if !self.set_approval_review_reason(id, None) {
            // The owner took the request before the review could start.
            return Ok(());
        }
        let input = review.prepare(ask, steps)?;
        let verdict = review
            .verdict(profile, self.review_executor(), input, ask.changes)
            .await?;
        let (fresh, _) = self.reload_delegate_setting(&review.profile)?;
        if !fresh.config.delegate_signoffs {
            bail!("delegated sign-offs were turned off during the review");
        }
        if let Some(why) = self.kept_for_owner(review, steps) {
            bail!(why);
        }
        self.answer_as(
            id,
            verdict.answer,
            &verdict.note,
            Some(Delegate::Model(review, &verdict)),
        )
        .await
    }

    /// Why the sign-off stays with its owner by the settings as saved now (#4620): its
    /// project's or a repository's, or one that can't be read. None when nothing keeps it, or
    /// only the boss's own setting, which the owner can turn on while it waits. `steps` is the
    /// finished work the sign-off covers: the run's other finished steps count too, each in the
    /// repository it ran in.
    fn kept_for_owner(
        &self,
        review: &crate::signoff::Review,
        steps: &ApprovalSteps,
    ) -> Option<String> {
        let (profile, plan) = (&review.profile, &review.plan);
        let squads = crate::plan::SquadStore::load(&profile.squads_path()).ok();
        let finished = review.finished.lock().unwrap().clone();
        let done: Vec<_> = steps.iter().chain(finished.iter()).cloned().collect();
        let settings = Settings::of_sign_offs(profile, plan, &done, &self.peers(), squads.as_ref());
        let decision = who_signs_off(&settings, plan, &review.step);
        let only_off = decision.from == SetBy::Boss
            && profile
                .reload()
                .is_ok_and(|boss| !boss.config.delegate_signoffs);
        (decision.who == Who::Owner && !only_off).then_some(decision.why)
    }

    /// Shows why approval `id` stays with its owner (see [`Self::kept_for_owner`]) for as long
    /// as it does, rereading the settings and the connected peers every [`KEPT_REREAD`]. Its
    /// `reply` if that comes first, none once nothing keeps it.
    async fn while_kept_for_owner(
        &self,
        id: u64,
        review: &crate::signoff::Review,
        steps: &ApprovalSteps,
        mut reply: std::pin::Pin<&mut impl Future<Output = Result<Delivered>>>,
    ) -> Option<Result<Delivered>> {
        while let Some(why) = self.kept_for_owner(review, steps) {
            self.set_approval_review_reason(id, Some(why));
            tokio::select! {
                biased;
                answer = &mut reply => return Some(answer),
                () = tokio::time::sleep(KEPT_REREAD) => {}
            }
        }
        None
    }

    pub(crate) fn review_executor(&self) -> Option<&dyn Executor> {
        self.inner.executor.as_deref()
    }

    fn approval_review_failed(
        &self,
        id: u64,
        review: &crate::signoff::Review,
        error: &anyhow::Error,
    ) {
        let task_id = self
            .inner
            .approvals
            .lock()
            .unwrap()
            .get(&id)
            .map(|approval| approval.task_id);
        let Some(task_id) = task_id else {
            return;
        };
        let reason = review
            .record_failure(error, self.name(), &self.id(), task_id)
            .unwrap_or_else(|| {
                let reason = crate::redact::redact(&format!("{error:#}")).0;
                crate::plan::cut_text(&crate::runs::one_line(&reason), 300)
            });
        self.set_approval_review_reason(id, Some(reason));
    }

    fn set_approval_review_reason(&self, id: u64, reason: Option<String>) -> bool {
        let mut approvals = self.inner.approvals.lock().unwrap();
        let Some(approval) = approvals.get_mut(&id) else {
            return false;
        };
        if approval.info.delegation_error != reason {
            approval.info.delegation_error = reason.clone();
            let _ = self
                .inner
                .events
                .send(Event::ApprovalReviewChanged { id, reason });
        }
        true
    }

    /// Approval requests waiting for this agent's user.
    pub fn approvals(&self) -> Vec<ApprovalInfo> {
        let mut approvals: Vec<ApprovalInfo> = self
            .inner
            .approvals
            .lock()
            .unwrap()
            .values()
            .map(|a| a.info.clone())
            .collect();
        approvals.extend(
            self.inner
                .pull_approvals
                .lock()
                .unwrap()
                .values()
                .map(|p| p.info.clone()),
        );
        approvals.extend(self.knowledge_approval_infos());
        approvals.sort_by_key(|a| a.id);
        approvals
    }

    /// Says in the activity ([`Event::NoticeFailed`]) that the notice of the sign-off titled
    /// `title` couldn't be sent, and why.
    pub fn notice_failed(&self, title: &str, error: &str) {
        let _ = self.inner.events.send(Event::NoticeFailed {
            title: title.to_owned(),
            error: error.to_owned(),
        });
    }

    /// The preview site of what came with open approval request `id`, if anything.
    pub fn approval_preview(&self, id: u64) -> Option<crate::preview::Files> {
        let sources = self
            .inner
            .approvals
            .lock()
            .unwrap()
            .get(&id)
            .map(|a| a.preview.clone())?;
        crate::preview::label(&sources).map(|_| crate::preview::site(&sources))
    }

    /// The earlier work shown only for an open, local plan sign-off.
    pub(crate) fn approval_steps(&self, id: u64) -> Option<ApprovalSteps> {
        self.inner
            .approvals
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|a| a.steps.clone())
    }

    /// Approves or rejects request `id`; the answer is signed with this agent's key.
    pub async fn answer_approval(&self, id: u64, approved: bool, note: &str) -> Result<()> {
        let answer = if approved {
            Answer::Approve
        } else {
            Answer::Reject
        };
        self.answer(id, answer, note).await
    }

    /// Answers approval request `id` (see [`Answer`]); the answer is signed with this
    /// agent's key. Asking for changes needs a note saying what to change, and a request
    /// that offers it.
    pub async fn answer(&self, id: u64, answer: Answer, note: &str) -> Result<()> {
        self.answer_as(id, answer, note, None).await
    }

    async fn answer_as(
        &self,
        id: u64,
        answer: Answer,
        note: &str,
        delegated: Option<Delegate<'_>>,
    ) -> Result<()> {
        let note = note.trim();
        if let Some(answered) = self.answer_pull_approval(id, answer, note, delegated.is_some()) {
            return answered;
        }
        if let Some(answered) = self.answer_knowledge_approval(id, answer, delegated.is_some()) {
            return answered;
        }
        let (request, hold) = {
            let mut approvals = self.inner.approvals.lock().unwrap();
            let request = approvals
                .get(&id)
                .ok_or_else(|| anyhow!("there is no open approval request {id}"))?;
            if delegated.is_some()
                && (request.requester != self.id()
                    || request.steps.is_none()
                    || answer == Answer::Reject)
            {
                bail!("the boss can't answer this sign-off for the owner");
            }
            if answer == Answer::Changes {
                if !request.info.changes {
                    bail!("request {id} can only be approved or rejected");
                }
                if note.is_empty() {
                    bail!("say what to change");
                }
            }
            // An answer to this agent's own request, such as its plan run's sign-off, holds it
            // busy until the run has it: a restart doesn't lose it (#1800). Once a restart
            // holds the agent idle, it is refused, and the request stays open.
            let hold = if request.requester == self.id() {
                self.answer_hold()?
            } else {
                None
            };
            if let Some(Delegate::ReleaseBump(log, entry)) = &delegated {
                log.try_append(*entry)
                    .context("could not audit the release bump approval")?;
            }
            (
                approvals.remove(&id).expect("the request is still open"),
                hold,
            )
        };
        let _ = self.inner.events.send(Event::ApprovalClosed { id });
        let approved = answer == Answer::Approve;
        let by = if delegated.is_some() {
            crate::signoff::DELEGATE
        } else {
            &self.inner.name
        };
        let output = format!(
            "{}{}{}",
            match answer {
                Answer::Approve => "Approved by ",
                Answer::Reject => "Rejected by ",
                Answer::Changes => CHANGES_ASKED,
            },
            by,
            if note.is_empty() {
                String::new()
            } else {
                format!(": {note}")
            }
        );
        let mut evidence = Evidence::new(
            EvidenceKind::Approval,
            &self.inner.name,
            self.id(),
            request.requester,
            request.task_id,
        );
        evidence.prompt_sha256 = sha256_hex(request.info.text.as_bytes());
        evidence.approved = Some(approved);
        evidence.delegated = delegated.is_some();
        let model = if let Some(Delegate::Model(review, verdict)) = delegated {
            evidence.provider = Some(verdict.task.provider);
            evidence.model = Some(verdict.model.clone());
            verdict.record(review, self.name(), &self.id(), request.task_id);
            let _ = self.inner.events.send(Event::ApprovalDelegated {
                title: request.info.title,
                provider: verdict.task.provider,
                model: verdict.model.clone(),
                output: output.clone(),
            });
            Some(verdict.model.clone())
        } else {
            None
        };
        let evidence = evidence.sign(&output, self.inner.endpoint.secret_key());
        if request.requester == self.id() {
            self.inner.complete_pending(
                &request.requester,
                request.task_id,
                Ok(Delivered {
                    ok: approved,
                    output,
                    evidence: Some(evidence),
                    patch: None,
                    verified: true,
                    refused: false,
                    stopped: None,
                    model,
                    usage: None,
                    round: None,
                    model_refused: None,
                    quota_refused: false,
                    timing: Vec::new(),
                    answer: None,
                }),
            );
            // The run that waits for it takes it in at once, with a hold of its own: until it
            // has, this one keeps a restart off.
            if let Some(hold) = hold {
                tokio::spawn(async move {
                    tokio::time::sleep(ANSWER_HAND_ON).await;
                    drop(hold);
                });
            }
        } else {
            let msg = Message::TaskResult {
                task_id: request.task_id,
                ok: approved,
                output,
                evidence: Some(Box::new(evidence)),
                patch: None,
                patch_too_large: false,
                patch_undone: false,
                patch_may_lack: false,
                refused: false,
                stopped: None,
                model: None,
                usage: None,
                round: None,
                model_refused: None,
                failed_sign_ins: None,
                quota: None,
                timing: None,
                answer: None,
            };
            // Kept for its requester to ask for again, back from a restart that lost the
            // answer or kept it from coming (#1800).
            self.inner
                .keep_answer(request.requester, request.task_id, &msg);
            self.inner.deliver(request.requester, msg).await;
        }
        Ok(())
    }

    /// Holds this agent busy while an answer to its own request goes to the work that waits
    /// for it (see [`ANSWER_HAND_ON`]). While a restart or an upgrade's install holds it idle,
    /// the answer would be lost: it is refused (#1800). Held idle only for a moment, such as
    /// while it goes offline, it goes without a hold: nothing restarts.
    fn answer_hold(&self) -> Result<Option<Work>> {
        if let Some(hold) = self.inner.upgrades.try_work(Some(WorkKind::RunSection)) {
            return Ok(Some(hold));
        }
        if self.restarting() || self.restart_waits() {
            return Err(anyhow::Error::new(Restarting).context(RESTARTING_ANSWER));
        }
        ensure!(!self.inner.upgrades.installing(), "{UPGRADING}");
        Ok(None)
    }
}

impl Inner {
    /// Queues approval request `ask` for this agent's user; no id if `requester` has too
    /// many open requests. A preview over the limits, or of files that aren't
    /// previewable, is left out.
    pub(super) fn add_approval(
        &self,
        requester: EndpointId,
        from: String,
        task_id: u64,
        ask: ApprovalAsk,
        steps: Option<ApprovalSteps>,
    ) -> Option<u64> {
        let ApprovalAsk {
            title,
            text,
            preview,
            changes,
        } = ask;
        let id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        let size: usize = preview.iter().map(|(k, v)| k.len() + v.len()).sum();
        let preview: crate::preview::Sources =
            if size <= crate::preview::MAX_BYTES && preview.len() <= crate::preview::MAX_FILES {
                preview
                    .into_iter()
                    .filter(|(path, _)| crate::preview::previewable(path))
                    .map(|(path, text)| (path, text.into_bytes()))
                    .collect()
            } else {
                crate::preview::Sources::new()
            };
        {
            let mut approvals = self.approvals.lock().unwrap();
            if self.controls.is_standby() {
                return None;
            }
            // A re-sent request (after a connection was replaced) is already queued.
            if let Some(existing) = approvals
                .values()
                .find(|a| a.requester == requester && a.task_id == task_id)
            {
                return Some(existing.info.id);
            }
            if approvals
                .values()
                .filter(|a| a.requester == requester)
                .count()
                >= MAX_OPEN_APPROVALS
            {
                return None;
            }
            approvals.insert(
                id,
                IncomingApproval {
                    info: ApprovalInfo {
                        id,
                        from: from.clone(),
                        title: title.chars().take(200).collect(),
                        text: text.chars().take(MAX_APPROVAL_TEXT).collect(),
                        asked_ms: crate::check_history::now_ms(),
                        preview: crate::preview::label(&preview),
                        plan_signoff: steps.is_some(),
                        changes,
                        delegation_error: None,
                        pull_request: None,
                        knowledge: None,
                    },
                    requester,
                    task_id,
                    preview,
                    steps,
                },
            );
        }
        let _ = self.events.send(Event::ApprovalRequested {
            id,
            from,
            title: title.chars().take(200).collect(),
        });
        Some(id)
    }

    /// Keeps `answer`, this agent's answer to `requester`'s approval request `task_id`, for
    /// [`Inner::kept_answer`]: as long as a plan step's result is kept for its requester (see
    /// [`super::AgentConfig::step_retention`]).
    pub(super) fn keep_answer(&self, requester: EndpointId, task_id: u64, answer: &Message) {
        let mut answered = self.answered.lock().unwrap();
        answered.retain(|_, (at, _)| at.elapsed() < self.step_retention);
        answered.insert(
            (requester, task_id),
            (tokio::time::Instant::now(), answer.clone()),
        );
    }

    /// The answer this agent gave to `requester`'s approval request `task_id`, if it is kept:
    /// what it says to the request sent again, rather than asking its user again (#1800).
    pub(super) fn kept_answer(&self, requester: &EndpointId, task_id: u64) -> Option<Message> {
        let answered = self.answered.lock().unwrap();
        let (at, answer) = answered.get(&(*requester, task_id))?;
        (at.elapsed() < self.step_retention).then(|| answer.clone())
    }

    /// Drops `requester`'s approval request for its `task_id` (withdrawn).
    pub(super) fn withdraw_approval(&self, requester: &EndpointId, task_id: u64) {
        let ids: Vec<u64> = {
            let mut approvals = self.approvals.lock().unwrap();
            let ids: Vec<u64> = approvals
                .iter()
                .filter(|(_, a)| &a.requester == requester && a.task_id == task_id)
                .map(|(id, _)| *id)
                .collect();
            for id in &ids {
                approvals.remove(id);
            }
            ids
        };
        for id in ids {
            let _ = self.events.send(Event::ApprovalClosed { id });
        }
    }

    /// Who signs off the Microsoft 365 changes of `owner`'s task `task`: `owner`, asked by this
    /// digital worker (see [`OwnerSignOff`]).
    pub(super) fn owner_sign_off(
        self: &Arc<Self>,
        owner: &EndpointId,
        origin: Option<&Origin>,
        task: &LlmTask,
    ) -> crate::workiq::gateway::ChangeSignOff {
        let agent = Agent {
            inner: self.clone(),
        };
        crate::workiq::gateway::ChangeSignOff {
            approver: Arc::new(OwnerSignOff {
                agent,
                owner: *owner,
            }),
            worker: self.name.clone(),
            task: origin.and_then(|o| o.task),
            prompt: task.prompt.clone(),
        }
    }

    /// Asks this agent's own user to approve `ask` and waits for the signed answer (`ok` =
    /// approved). Dropping the wait withdraws the request.
    pub(super) async fn ask_own_user(self: &Arc<Self>, ask: ApprovalAsk) -> Result<Delivered> {
        let task_id = self.new_task_id();
        let me = self.endpoint.id();
        let (reply, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            task_id,
            PendingTask {
                peer: me,
                work: None,
                reply,
                request: None,
                resend: None,
                progress: None,
                rejoining: false,
                queued: false,
                outages: Default::default(),
                pull: Default::default(),
            },
        );
        self.add_approval(me, self.name.clone(), task_id, ask, None);
        let mut guard = CancelOnDrop {
            inner: self.clone(),
            peer: me,
            task_id,
            armed: true,
            timed_out: Arc::default(),
        };
        let result = rx.await;
        guard.armed = false;
        reply_result(result)
    }
}
