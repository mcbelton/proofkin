//! Pull request approvals between peers (#1128): the approvals peers ask of this agent,
//! answered under its owner's approve mode, and those it asks of peers. See
//! [`crate::pulls::peer_approve`].

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Result, anyhow};
use iroh::EndpointId;
use tokio::sync::oneshot;

use super::{Agent, Answer, ApprovalInfo, Event, Inner, MAX_APPROVAL_TEXT, MAX_OPEN_APPROVALS};
use crate::audit::PeerApprovalRecord;
use crate::protocol::Message;
use crate::pulls::peer_approve::{
    ApproveAnswer, ApproveAsk, ApproveMode, ApproveOutcome, ApprovePolicy, Approving, Condition,
    Decline, approval_body, hour_ago,
};
use crate::pulls::peer_review::{ResolvedOffer, now_ms};

/// An approval asked of `peer`, waiting for its answer.
pub(super) struct ApproveWait {
    pub peer: EndpointId,
    pub reply: oneshot::Sender<ApproveAnswer>,
}

/// How this agent's owner answered an approval request waiting in their Approvals.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum OwnerAnswer {
    Approve,
    /// Declined, with their note (it may be empty).
    Decline(String),
    /// They turned approving off for the requester and repository.
    Revoked,
}

/// An approval a peer asked of this agent that waits for its owner (mode `ask`).
pub(super) struct PendingPull {
    pub info: ApprovalInfo,
    pub requester: String,
    pub host: String,
    /// `owner/repo`.
    pub repo: String,
    pub reply: oneshot::Sender<OwnerAnswer>,
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn left(ask: &ApproveAsk) -> Duration {
    Duration::from_millis(ask.deadline_ms.saturating_sub(now_ms()))
}

/// Declined before anything is checked: the requester or its request isn't one this agent
/// approves.
fn refused(why: impl Into<String>) -> ApproveAnswer {
    ApproveAnswer::declined_at(ApproveMode::Off, &Decline::new(Condition::Requester, why))
}

impl Inner {
    /// How this agent approves `host`/`slug`'s pull requests for `requester` now: None when it
    /// doesn't (or isn't signed in to GitHub). While its profile or enterprise forbids
    /// automatic approvals (#1209), `auto` asks its owner instead, and what forbids them comes
    /// along.
    fn approve_policy(
        &self,
        requester: &str,
        host: &str,
        slug: &str,
    ) -> Option<(ResolvedOffer, ApprovePolicy, Option<String>)> {
        let reviewer = self.reviewer.as_ref()?;
        let (account_host, _) = reviewer.account()?;
        let repos = self.linked_repos();
        let (offer, mut policy) = self.shares.lock().unwrap().approve_offer(
            requester,
            host,
            slug,
            &repos,
            &account_host,
        )?;
        let forbidden_by = match policy.mode {
            ApproveMode::Auto => reviewer.auto_approvals().forbidden_by,
            ApproveMode::Ask | ApproveMode::Off => None,
        };
        if forbidden_by.is_some() {
            policy.mode = ApproveMode::Ask;
            policy.comment_only = false;
        }
        Some((offer, policy, forbidden_by))
    }

    fn approves(&self, requester: &str, host: &str, slug: &str, mode: ApproveMode) -> bool {
        self.approve_policy(requester, host, slug)
            .is_some_and(|(_, policy, _)| policy.mode == mode)
    }

    /// Its approvals for `requester` in `host`'s `slug` in the last hour (with comment-only,
    /// its comments).
    fn recent_approvals(&self, requester: &str, host: &str, slug: &str) -> usize {
        let since = hour_ago();
        let repo = format!("{host}/{slug}");
        let mut at = self.approved_at.lock().unwrap();
        at.retain(|(_, _, ms)| *ms >= since);
        at.iter()
            .filter(|(r, s, _)| same(r, requester) && same(s, &repo))
            .count()
    }

    /// Counts an approval for `requester` in `host`'s `slug` toward the hourly limit.
    fn count_approval(&self, requester: &str, host: &str, slug: &str) {
        self.approved_at.lock().unwrap().push((
            requester.to_owned(),
            format!("{host}/{slug}"),
            now_ms(),
        ));
    }

    /// Answers `peer`'s request to approve `ask`'s pull request: the answer to send back.
    /// The feed and the audit log record it.
    pub(super) async fn approve_for(
        self: Arc<Self>,
        peer: EndpointId,
        ask: ApproveAsk,
    ) -> ApproveAnswer {
        let name = self.peer_name(&peer);
        let requester = name.clone().unwrap_or_else(|| peer.fmt_short().to_string());
        let answer = self.approve_checked(name, peer, &ask).await;
        let record = PeerApprovalRecord {
            ts_ms: 0,
            peer_approval: answer.outcome,
            requester,
            pull: ask.url.clone(),
            mode: answer.mode,
            head: Some(ask.head.clone()),
            url: answer.url.clone(),
            login: answer.login.clone(),
            condition: answer.condition,
            reason: answer.reason.clone(),
            commented: answer.commented,
        };
        let mut text = record.describe();
        if let Some(url) = &answer.url {
            text.push_str(&format!(" ({url})"));
        }
        if let Some(audit) = &self.audit {
            audit.record_peer_approval(record);
        }
        let warn = answer.outcome != ApproveOutcome::Approved && !answer.commented;
        let _ = self.events.send(Event::PeerReview { warn, text });
        answer
    }

    async fn approve_checked(
        &self,
        name: Option<String>,
        peer: EndpointId,
        ask: &ApproveAsk,
    ) -> ApproveAnswer {
        let Some(reviewer) = self.reviewer.clone() else {
            return refused("this agent doesn't approve pull requests");
        };
        let Some(name) = name else {
            return refused("you aren't on this agent's allowlist");
        };
        if let Some(why) = self.account_hold(&peer) {
            return refused(why);
        }
        if let Some(why) = ask.malformed() {
            return refused(why);
        }
        let Some((_, login)) = reviewer.account() else {
            return refused("this agent isn't signed in to GitHub");
        };
        let Some((mut offer, policy, forbidden_by)) =
            self.approve_policy(&name, &ask.host, &ask.repo)
        else {
            return refused(format!(
                "this agent doesn't approve {}'s pull requests for {name}",
                ask.repo
            ));
        };
        offer.requester = Some(peer);
        let hub = match reviewer.hub(&ask.host) {
            Ok(hub) => hub,
            Err(error) => return ApproveAnswer::failed(policy.mode, format!("{error:#}")),
        };
        let requester_id = peer.to_string();
        let approving = Approving {
            hub: hub.as_ref(),
            reviewer: reviewer.as_ref(),
            offer: &offer,
            policy: &policy,
            requester: &name,
            requester_id: &requester_id,
            login: &login,
            recent: self.recent_approvals(&name, &ask.host, &ask.repo),
        };
        let _ = self.events.send(Event::PeerReview {
            warn: false,
            text: format!(
                "Checking {} for {name}: this agent {}",
                ask.url,
                policy.mode.describe()
            ),
        });
        let answer = match policy.mode {
            ApproveMode::Auto => {
                let still_on = || self.approves(&name, &ask.host, &ask.repo, ApproveMode::Auto);
                tokio::time::timeout(left(ask), approving.auto(ask, &self.name, still_on))
                    .await
                    .unwrap_or_else(|_| {
                        ApproveAnswer::failed(
                            ApproveMode::Auto,
                            "checking it didn't finish before the request's deadline",
                        )
                    })
            }
            ApproveMode::Ask => {
                let forbidden_by = forbidden_by.as_deref();
                self.ask_owner(&approving, &name, ask, forbidden_by).await
            }
            ApproveMode::Off => refused("this agent doesn't approve pull requests"),
        };
        if answer.outcome == ApproveOutcome::Approved || answer.commented {
            self.count_approval(&name, &ask.host, &ask.repo);
        }
        answer
    }

    /// Checks `ask` and puts it in the owner's Approvals with what code found, then approves
    /// or declines as they answer. `forbidden_by`: what forbids the automatic approval its
    /// owner set (#1209), said in the request.
    async fn ask_owner(
        &self,
        approving: &Approving<'_>,
        name: &str,
        ask: &ApproveAsk,
        forbidden_by: Option<&str>,
    ) -> ApproveAnswer {
        let mode = ApproveMode::Ask;
        let Ok(checked) = tokio::time::timeout(left(ask), approving.check(ask, false)).await else {
            return ApproveAnswer::failed(
                mode,
                "checking it didn't finish before the request's deadline",
            );
        };
        // The owner is asked about the head the request names, or not at all.
        if let Some(Err(why)) = checked.facts.get(Condition::Requester) {
            return ApproveAnswer::declined_at(
                mode,
                &Decline::new(Condition::Requester, why.clone()),
            );
        }
        let head: String = ask.head.chars().take(12).collect();
        let mut text = forbidden_by.map_or_else(String::new, |by| {
            format!(
                "Automatic approvals are forbidden by {by}: this request asks you instead of \
                 approving automatically.\n\n"
            )
        });
        text.push_str(&format!(
            "{name} asks this agent to approve {} ({}) on head {head} with its GitHub account \
             {}. What code checked on that head:\n\n",
            ask.url, ask.what, approving.login
        ));
        for line in checked.facts.report() {
            text.push_str(&line);
            text.push('\n');
        }
        text.push_str(
            "\nApprove posts an APPROVE review of this head; Decline tells the boss to ask \
             someone else.",
        );
        let title = format!("Approve {}#{} for {name}?", ask.repo, ask.number);
        let (reply, answer) = oneshot::channel();
        let id = {
            let mut pending = self.pull_approvals.lock().unwrap();
            let open = pending
                .values()
                .filter(|p| same(&p.requester, name))
                .count();
            if open >= MAX_OPEN_APPROVALS {
                return ApproveAnswer::declined(
                    mode,
                    "too many of its approval requests wait for this agent's owner",
                );
            }
            let id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
            pending.insert(
                id,
                PendingPull {
                    info: ApprovalInfo {
                        id,
                        from: name.to_owned(),
                        title: title.clone(),
                        text: text.chars().take(MAX_APPROVAL_TEXT).collect(),
                        asked_ms: crate::check_history::now_ms(),
                        preview: None,
                        plan_signoff: false,
                        changes: false,
                        delegation_error: None,
                        pull_request: Some(ask.url.clone()),
                        knowledge: None,
                    },
                    requester: name.to_owned(),
                    host: ask.host.clone(),
                    repo: ask.repo.clone(),
                    reply,
                },
            );
            id
        };
        let _ = self.events.send(Event::ApprovalRequested {
            id,
            from: name.to_owned(),
            title,
        });
        let answered = tokio::time::timeout(left(ask), answer).await;
        if self.pull_approvals.lock().unwrap().remove(&id).is_some() {
            let _ = self.events.send(Event::ApprovalClosed { id });
        }
        match answered {
            Ok(Ok(OwnerAnswer::Approve)) => {
                if !self.approves(name, &ask.host, &ask.repo, mode) {
                    return ApproveAnswer::declined(mode, "its owner turned approving off");
                }
                let review = checked.review.as_ref();
                let body = approval_body(&self.name, name, ask, &checked.facts, review);
                approving.post(mode, ask, &body, review, false).await
            }
            Ok(Ok(OwnerAnswer::Decline(note))) if note.is_empty() => {
                ApproveAnswer::declined(mode, "its owner declined")
            }
            Ok(Ok(OwnerAnswer::Decline(note))) => {
                ApproveAnswer::declined(mode, format!("its owner declined: {note}"))
            }
            Ok(Ok(OwnerAnswer::Revoked) | Err(_)) => {
                ApproveAnswer::declined(mode, "its owner turned approving off")
            }
            Err(_) => ApproveAnswer::declined(
                mode,
                "its owner didn't answer before the request's deadline",
            ),
        }
    }

    /// Declines the approval requests waiting for the owner that it no longer approves by
    /// asking them (its owner turned approving, or reviewing, off).
    pub(super) fn decline_revoked(&self) {
        let waiting: Vec<(u64, String, String, String)> = self
            .pull_approvals
            .lock()
            .unwrap()
            .iter()
            .map(|(id, p)| (*id, p.requester.clone(), p.host.clone(), p.repo.clone()))
            .collect();
        for (id, requester, host, repo) in waiting {
            if self.approves(&requester, &host, &repo, ApproveMode::Ask) {
                continue;
            }
            let Some(pending) = self.pull_approvals.lock().unwrap().remove(&id) else {
                continue;
            };
            let _ = pending.reply.send(OwnerAnswer::Revoked);
            let _ = self.events.send(Event::ApprovalClosed { id });
        }
    }
}

impl Agent {
    /// Turns this agent's `auto` approve settings into `ask` while `profile` (its own, read
    /// afresh) or its enterprise forbids automatic approvals (#1209), each change with a feed
    /// item: what changed.
    pub fn forbid_auto_approvals(&self, profile: &crate::profile::Profile) -> Result<Vec<String>> {
        let Some(by) = profile.auto_approvals().forbidden_by else {
            return Ok(Vec::new());
        };
        if profile.shares()?.forbid_auto().is_empty() {
            return Ok(Vec::new());
        }
        let (changed, _) = profile.update_shares(|shares| Ok(shares.forbid_auto()))?;
        self.publish_shares(profile);
        for change in &changed {
            let _ = self.inner.events.send(Event::PeerReview {
                warn: true,
                text: format!("Automatic approvals are forbidden by {by}: {change}"),
            });
        }
        Ok(changed)
    }

    /// Asks `peer` to approve a pull request's head with its own GitHub account, waiting up
    /// to `timeout` for its answer.
    pub async fn request_pull_approval(
        &self,
        peer: EndpointId,
        ask: ApproveAsk,
        timeout: Duration,
    ) -> Result<ApproveAnswer> {
        let tx = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .map(|h| h.tx.clone())
            .ok_or_else(|| anyhow!("{} isn't connected", peer.fmt_short()))?;
        let request_id = self.new_task_id();
        let (reply, answer) = oneshot::channel();
        self.inner
            .approve_waits
            .lock()
            .unwrap()
            .insert(request_id, ApproveWait { peer, reply });
        let sent = tx.send(Message::ApproveRequest {
            request_id,
            ask: Box::new(ask),
        });
        let answered = match sent {
            Ok(()) => tokio::time::timeout(timeout, answer).await.ok(),
            Err(_) => None,
        };
        self.inner.approve_waits.lock().unwrap().remove(&request_id);
        match answered {
            Some(Ok(answer)) => Ok(answer),
            _ => Err(anyhow!(
                "no answer came from {} in {} min",
                peer.fmt_short(),
                timeout.as_secs() / 60
            )),
        }
    }

    /// Whether approval request `id` is a peer's request to approve a pull request.
    pub fn is_pull_approval(&self, id: u64) -> bool {
        self.inner.pull_approvals.lock().unwrap().contains_key(&id)
    }

    /// Answers approval request `id` if it is a peer's request to approve a pull request:
    /// None when it isn't one.
    pub(super) fn answer_pull_approval(
        &self,
        id: u64,
        answer: Answer,
        note: &str,
        delegated: bool,
    ) -> Option<Result<()>> {
        let mut pending = self.inner.pull_approvals.lock().unwrap();
        if !pending.contains_key(&id) {
            return None;
        }
        let reply = match answer {
            _ if delegated => {
                return Some(Err(anyhow!(
                    "the boss can't answer an approval request for the owner"
                )));
            }
            Answer::Approve => OwnerAnswer::Approve,
            Answer::Reject => OwnerAnswer::Decline(note.trim().to_owned()),
            Answer::Changes => {
                return Some(Err(anyhow!(
                    "request {id} can only be approved or declined"
                )));
            }
        };
        let request = pending.remove(&id).expect("the request is still open");
        drop(pending);
        let _ = request.reply.send(reply);
        let _ = self.inner.events.send(Event::ApprovalClosed { id });
        Some(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use iroh::SecretKey;

    use super::*;
    use crate::agent::{AgentConfig, Network};
    use crate::llm::Access;
    use crate::pulls::peer_approve::AutoPolicy;
    use crate::pulls::peer_approve::tests::{FakeHub, FakeReviewer, approve_ask, names};
    use crate::pulls::peer_review::{
        PeerReviewer, ReviewAnswer, ReviewAsk, ReviewHub, ReviewOutcome, ReviewerInfo,
    };
    use crate::shares::ShareStore;
    use crate::trust::TrustedPeer;

    /// The approver's GitHub account and review, with `hub` as GitHub; `forbidden`: what
    /// forbids its automatic approvals, if anything.
    struct Approver {
        hub: Arc<FakeHub>,
        review: FakeReviewer,
        forbidden: Arc<Mutex<Option<String>>>,
    }

    #[async_trait]
    impl PeerReviewer for Approver {
        fn account(&self) -> Option<(String, String)> {
            self.review.account()
        }

        async fn review(&self, offer: &ResolvedOffer, ask: &ReviewAsk) -> ReviewAnswer {
            self.review.review(offer, ask).await
        }

        fn hub(&self, _: &str) -> Result<Arc<dyn ReviewHub>> {
            Ok(self.hub.clone())
        }

        fn auto_approvals(&self) -> AutoPolicy {
            AutoPolicy {
                forbidden_by: self.forbidden.lock().unwrap().clone(),
            }
        }
    }

    fn peer(name: &str, secret: SecretKey) -> AgentConfig {
        let mut config = AgentConfig::new(name, secret);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    }

    fn allow(name: &str, id: EndpointId) -> TrustedPeer {
        TrustedPeer {
            name: name.into(),
            id,
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 10,
            access: Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    /// Ada's opt-in: she reviews acme/app's pull requests for boss and approves `mode`.
    fn opt_in(data: PathBuf, mode: ApproveMode) -> ShareStore {
        let mut store = ShareStore::with_data(data);
        store
            .set_reviews("acme/app", true, &names(&["boss"]), None, None)
            .unwrap();
        let policy = ApprovePolicy {
            mode,
            ..ApprovePolicy::default()
        };
        store
            .set_approve("acme/app", &names(&["boss"]), policy)
            .unwrap();
        store
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    /// An owner who approves by asking sees each approval request in their Approvals with
    /// what code checked; approving posts the APPROVE review with the agent's account, and
    /// turning approving off declines the requests still waiting at once.
    #[tokio::test]
    async fn asked_approvals_wait_for_the_owner_and_turning_approving_off_declines_them() {
        let dir = tempfile::tempdir().unwrap();
        let (ada_key, boss_key) = (SecretKey::generate(), SecretKey::generate());
        let (ada_id, boss_id) = (ada_key.public(), boss_key.public());
        let hub = Arc::new(FakeHub::green());
        let mut ada = peer("ada", ada_key);
        ada.trust.allow(allow("boss", boss_id));
        ada.shares = opt_in(dir.path().join("data"), ApproveMode::Ask);
        ada.reviewer = Some(Arc::new(Approver {
            hub: hub.clone(),
            review: FakeReviewer::new(ReviewOutcome::Commented),
            forbidden: Arc::default(),
        }));
        let mut boss = peer("boss", boss_key.clone());
        boss.trust.allow(allow("ada", ada_id));
        let (ada, _ada_events) = Agent::bind(ada).await.unwrap();
        let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
        boss.connect(ada.addr()).await.unwrap();
        // The boss learns that ada approves acme/app's pull requests by asking her owner.
        until("ada's announcement", || {
            boss.review_peers().iter().any(|(id, _, infos)| {
                *id == ada_id && infos.iter().any(|i| i.approve_mode() == ApproveMode::Ask)
            })
        })
        .await;

        let ask = |boss: &Agent| {
            let (boss, ask) = (boss.clone(), approve_ask(&boss_key));
            tokio::spawn(async move {
                boss.request_pull_approval(ada_id, ask, Duration::from_secs(30))
                    .await
                    .unwrap()
            })
        };
        let waiting = |ada: &Agent| {
            ada.approvals()
                .into_iter()
                .find(|a| a.pull_request.is_some())
        };

        // Approved by the owner.
        let answer = ask(&boss);
        until("the approval request", || waiting(&ada).is_some()).await;
        let request = waiting(&ada).unwrap();
        assert_eq!(request.title, "Approve acme/app#7 for boss?");
        assert!(
            request.asked_ms > 0,
            "it says since when it waits: {request:?}"
        );
        assert!(ada.is_pull_approval(request.id));
        for line in [
            "✓ 1. requester and head",
            "✓ 2. required checks",
            "✓ 7. Proofkin",
        ] {
            assert!(request.text.contains(line), "{line}: {}", request.text);
        }
        ada.answer(request.id, Answer::Approve, "").await.unwrap();
        let answer = answer.await.unwrap();
        assert_eq!(answer.outcome, ApproveOutcome::Approved, "{answer:?}");
        assert_eq!(answer.mode, ApproveMode::Ask);
        assert_eq!(answer.login.as_deref(), Some("ada-bot"));
        let posted = hub.posted();
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0]["event"], "APPROVE");
        assert_eq!(posted[0]["commit_id"], "abc123");
        let body = posted[0]["body"].as_str().unwrap();
        assert!(body.contains("Approved by ada's owner"), "{body}");
        assert!(waiting(&ada).is_none());

        // Declined by the owner, without a note.
        let answer = ask(&boss);
        until("the second request", || waiting(&ada).is_some()).await;
        let id = waiting(&ada).unwrap().id;
        ada.answer(id, Answer::Reject, "").await.unwrap();
        let answer = answer.await.unwrap();
        assert_eq!(answer.outcome, ApproveOutcome::Declined);
        assert_eq!(answer.reason.as_deref(), Some("its owner declined"));

        // Turning approving off declines the request waiting, at once.
        let answer = ask(&boss);
        until("the third request", || waiting(&ada).is_some()).await;
        ada.set_shares(opt_in(dir.path().join("data"), ApproveMode::Off));
        let answer = answer.await.unwrap();
        assert_eq!(answer.outcome, ApproveOutcome::Declined);
        assert_eq!(
            answer.reason.as_deref(),
            Some("its owner turned approving off")
        );
        assert!(ada.approvals().is_empty());
        assert_eq!(hub.posted().len(), 1, "nothing more was approved");

        // Off: declined before anything is checked, naming the first condition.
        let answer = ask(&boss).await.unwrap();
        assert_eq!(answer.outcome, ApproveOutcome::Declined);
        assert_eq!(answer.condition, Some(1));
        let reason = answer.reason.unwrap_or_default();
        assert!(reason.contains("doesn't approve acme/app"), "{reason}");
    }

    /// The hourly limit counts a repository's approvals on its own host: one of the same
    /// `owner/repo` on another host is another repository (#4424).
    #[tokio::test]
    async fn the_hourly_limit_counts_each_hosts_repository_on_its_own() {
        let (ada, _events) = Agent::bind(peer("ada", SecretKey::generate()))
            .await
            .unwrap();
        ada.inner.count_approval("boss", "corp.ghe.com", "acme/app");
        let recent = |host: &str| ada.inner.recent_approvals("Boss", host, "Acme/App");
        assert_eq!(recent("corp.ghe.com"), 1);
        assert_eq!(recent("github.com"), 0);
    }

    /// While its profile or enterprise forbids automatic approvals (#1209), an owner's `auto`
    /// asks them instead, saying what forbids it, and the boss learns that it asks. Allowed
    /// again, with comment-only, the agent posts its decision as a comment, never an approval.
    #[tokio::test]
    async fn forbidden_auto_approvals_ask_the_owner_instead() {
        let dir = tempfile::tempdir().unwrap();
        let (ada_key, boss_key) = (SecretKey::generate(), SecretKey::generate());
        let (ada_id, boss_id) = (ada_key.public(), boss_key.public());
        let hub = Arc::new(FakeHub::green());
        let forbidden = Arc::new(Mutex::new(Some("PROOFKIN_APPROVE_AUTO".to_owned())));
        let mut ada = peer("ada", ada_key);
        ada.trust.allow(allow("boss", boss_id));
        ada.shares = opt_in(dir.path().join("data"), ApproveMode::Auto);
        ada.reviewer = Some(Arc::new(Approver {
            hub: hub.clone(),
            review: FakeReviewer::new(ReviewOutcome::Commented),
            forbidden: forbidden.clone(),
        }));
        let mut boss = peer("boss", boss_key.clone());
        boss.trust.allow(allow("ada", ada_id));
        let (ada, _ada_events) = Agent::bind(ada).await.unwrap();
        let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
        boss.connect(ada.addr()).await.unwrap();
        let announced = |boss: &Agent, check: fn(&ReviewerInfo) -> bool| {
            boss.review_peers()
                .iter()
                .any(|(id, _, infos)| *id == ada_id && infos.iter().any(check))
        };
        // The boss learns that ada asks her owner, not that she approves automatically.
        until("ada's announcement", || {
            announced(&boss, |i| i.approve_mode() == ApproveMode::Ask)
        })
        .await;

        let answer = {
            let (boss, ask) = (boss.clone(), approve_ask(&boss_key));
            tokio::spawn(async move {
                boss.request_pull_approval(ada_id, ask, Duration::from_secs(30))
                    .await
                    .unwrap()
            })
        };
        let waiting = |ada: &Agent| {
            ada.approvals()
                .into_iter()
                .find(|a| a.pull_request.is_some())
        };
        until("the approval request", || waiting(&ada).is_some()).await;
        let request = waiting(&ada).unwrap();
        assert!(
            request.text.starts_with(
                "Automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO: this request asks \
                 you instead of approving automatically."
            ),
            "{}",
            request.text
        );
        assert!(
            hub.posted().is_empty(),
            "nothing is approved without the owner"
        );
        ada.answer(request.id, Answer::Approve, "").await.unwrap();
        let answer = answer.await.unwrap();
        assert_eq!(answer.outcome, ApproveOutcome::Approved, "{answer:?}");
        assert_eq!(answer.mode, ApproveMode::Ask);
        let posted = hub.posted();
        let body = posted[0]["body"].as_str().unwrap();
        assert!(body.contains("Approved by ada's owner"), "{body}");

        // Allowed again, with comment-only: a comment, never an approval.
        *forbidden.lock().unwrap() = None;
        let mut shares = opt_in(dir.path().join("data"), ApproveMode::Auto);
        let commenting = ApprovePolicy {
            mode: ApproveMode::Auto,
            comment_only: true,
            ..ApprovePolicy::default()
        };
        shares
            .set_approve("acme/app", &names(&["boss"]), commenting)
            .unwrap();
        ada.set_shares(shares);
        until("ada's comment-only announcement", || {
            announced(&boss, |i| i.comment_only)
        })
        .await;
        let answer = boss
            .request_pull_approval(ada_id, approve_ask(&boss_key), Duration::from_secs(30))
            .await
            .unwrap();
        assert_eq!(answer.outcome, ApproveOutcome::Declined, "{answer:?}");
        assert!(answer.commented, "{answer:?}");
        let posted = hub.posted();
        assert_eq!(posted.len(), 2);
        assert_eq!(posted[1]["event"], "COMMENT");
        let body = posted[1]["body"].as_str().unwrap();
        assert!(
            body.starts_with("Automated approval by Proofkin for ada-bot: its conditions held."),
            "{body}"
        );
    }
}
