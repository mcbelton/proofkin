//! Pull request reviews between peers (#1127): what this agent tells each peer it reviews
//! for it, the reviews peers ask of it, and those it asks of peers. See
//! [`crate::pulls::peer_review`].

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use iroh::EndpointId;
use tokio::sync::oneshot;

use super::{Agent, Event, Inner};
use crate::audit::PeerReviewRecord;
use crate::github::Repo;
use crate::protocol::Message;
use crate::pulls::peer_approve::ApproveMode;
use crate::pulls::peer_review::{
    REVIEW_WAIT, ReviewAnswer, ReviewAsk, ReviewOutcome, ReviewerInfo, now_ms,
};

/// A review asked of `peer`, waiting for its answer.
pub(super) struct ReviewWait {
    pub peer: EndpointId,
    pub reply: oneshot::Sender<ReviewAnswer>,
}

/// What a review this agent runs for a peer reviews: the peer that asks, the pull request
/// (`host/owner/repo` in lower case, and its number) and its head.
pub(super) type ReviewKey = (EndpointId, String, u64, String);

/// A review this agent runs, or posted, for a peer (see [`Inner::review_for`]).
pub(super) enum Reviewed {
    /// Running: the asks for the same review that wait for its answer too.
    Running(Vec<oneshot::Sender<ReviewAnswer>>),
    /// Posted, when, with its answer.
    Posted(tokio::time::Instant, ReviewAnswer),
}

/// A review [`Inner::review_for`] runs, until it ends: then the asks that wait for it get its
/// answer, and one it posted is kept. Dropped before it ends, it is forgotten.
struct Running<'a> {
    inner: &'a Inner,
    key: Option<ReviewKey>,
}

impl Running<'_> {
    fn end(mut self, answer: &ReviewAnswer) {
        let Some(key) = self.key.take() else {
            return;
        };
        let mut reviewed = self.inner.reviewed.lock().unwrap();
        if let Some(Reviewed::Running(waiting)) = reviewed.remove(&key) {
            for wait in waiting {
                let _ = wait.send(answer.clone());
            }
        }
        let posted = matches!(
            answer.outcome,
            ReviewOutcome::Commented
                | ReviewOutcome::ChangesRequested
                | ReviewOutcome::CopilotRequested
        );
        if posted {
            reviewed.insert(
                key,
                Reviewed::Posted(tokio::time::Instant::now(), answer.clone()),
            );
        }
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.inner.reviewed.lock().unwrap().remove(&key);
        }
    }
}

/// What a peer announces it reviews, without what isn't plain, bounded words.
pub(super) fn clean_reviews(reviews: Vec<ReviewerInfo>) -> Vec<ReviewerInfo> {
    reviews
        .into_iter()
        .filter(ReviewerInfo::well_formed)
        .take(100)
        .collect()
}

/// A branch name as a base: no spaces, quotes or control characters.
fn branch_ok(base: &str) -> bool {
    !base.is_empty()
        && base.len() <= 200
        && base
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

impl Inner {
    pub(super) fn linked_repos(&self) -> Vec<Repo> {
        self.repos_path
            .as_deref()
            .map(crate::github::RepoStore::load)
            .transpose()
            .unwrap_or_else(|err| {
                eprintln!("could not read the repository links for reviews: {err:#}");
                None
            })
            .unwrap_or_default()
            .repos
    }

    pub(super) fn peer_name(&self, peer: &EndpointId) -> Option<String> {
        self.trust.lock().unwrap().get(peer).map(|p| p.name.clone())
    }

    /// The repositories whose pull requests this agent reviews for `peer`, as it tells it.
    pub(super) fn reviews_for(&self, peer: &EndpointId) -> Vec<ReviewerInfo> {
        let Some(reviewer) = &self.reviewer else {
            return Vec::new();
        };
        if self.account_hold(peer).is_some() {
            return Vec::new();
        }
        let Some(name) = self.peer_name(peer) else {
            return Vec::new();
        };
        let offered = self
            .shares
            .lock()
            .unwrap()
            .reviews
            .iter()
            .any(|o| o.allows(&name));
        if !offered {
            return Vec::new();
        }
        let account = reviewer.account();
        let repos = self.linked_repos();
        let account = account.as_ref().map(|(h, l)| (h.as_str(), l.as_str()));
        let mut infos = self
            .shares
            .lock()
            .unwrap()
            .reviews_for(&name, &repos, account);
        // While automatic approvals are forbidden (#1209), `auto` asks its owner: say so.
        let auto = |info: &ReviewerInfo| info.approve_mode() == ApproveMode::Auto;
        if infos.iter().any(auto) && reviewer.auto_approvals().is_forbidden() {
            for info in infos.iter_mut().filter(|info| auto(info)) {
                info.approve = Some(ApproveMode::Ask.as_str().to_owned());
                info.comment_only = false;
            }
        }
        infos
    }

    /// Reviews `ask`'s pull request for `peer`, if this agent's owner opted in for it: the
    /// answer to send back. The feed and the audit log record it. The same head asked for again
    /// by `peer`, as by a boss back from a restart that lost the answer (#1800), gets the
    /// review this agent runs or posted for it, not a second one: while it is kept, as long as
    /// a plan step's result (see [`super::AgentConfig::step_retention`]). One that failed or
    /// was refused is tried again.
    pub(super) async fn review_for(
        self: Arc<Self>,
        peer: EndpointId,
        ask: ReviewAsk,
    ) -> ReviewAnswer {
        let Some(head) = ask.head.clone() else {
            return self.clone().review_now(peer, ask).await;
        };
        let pull = format!("{}/{}", ask.host, ask.repo).to_ascii_lowercase();
        let key = (peer, pull, ask.number, head);
        let joined = {
            let mut reviewed = self.reviewed.lock().unwrap();
            reviewed.retain(|_, review| match review {
                Reviewed::Running(_) => true,
                Reviewed::Posted(at, _) => at.elapsed() < self.step_retention,
            });
            match reviewed.get_mut(&key) {
                Some(Reviewed::Posted(_, answer)) => return answer.clone(),
                Some(Reviewed::Running(waiting)) => {
                    let (reply, answer) = oneshot::channel();
                    waiting.push(reply);
                    Some(answer)
                }
                None => {
                    reviewed.insert(key.clone(), Reviewed::Running(Vec::new()));
                    None
                }
            }
        };
        if let Some(answer) = joined {
            return answer.await.unwrap_or_else(|_| {
                ReviewAnswer::refused("the review it joined stopped before it ended")
            });
        }
        let running = Running {
            inner: &self,
            key: Some(key),
        };
        let answer = self.clone().review_now(peer, ask).await;
        running.end(&answer);
        answer
    }

    /// [`Inner::review_for`], a new review.
    async fn review_now(self: Arc<Self>, peer: EndpointId, ask: ReviewAsk) -> ReviewAnswer {
        let name = self.peer_name(&peer);
        let requester = name.clone().unwrap_or_else(|| peer.fmt_short().to_string());
        let checked = match self.account_hold(&peer) {
            Some(why) => Err(why),
            None => self.review_checked(name, peer, &ask).await,
        };
        let answer = match checked {
            Ok(answer) => answer,
            Err(why) => ReviewAnswer::refused(why),
        };
        let engine = answer.engine.clone();
        if let Some(audit) = &self.audit {
            audit.record_peer_review(PeerReviewRecord {
                ts_ms: 0,
                peer_review: answer.outcome,
                requester: requester.clone(),
                pull: ask.url.clone(),
                review_url: answer.url.clone(),
                engine: engine.clone(),
                model: answer.model.clone(),
                findings: answer.findings,
                error: answer.error.clone(),
            });
        }
        let link = answer.url.as_deref().unwrap_or(&ask.url);
        let text = match answer.outcome {
            ReviewOutcome::Commented | ReviewOutcome::ChangesRequested => format!(
                "Reviewed {} for {requester}: {}, {} comment{} ({link})",
                ask.url,
                answer.outcome.describe(),
                answer.findings,
                if answer.findings == 1 { "" } else { "s" }
            ),
            ReviewOutcome::CopilotRequested => {
                format!("Asked Copilot code review of {} for {requester}", ask.url)
            }
            ReviewOutcome::Refused | ReviewOutcome::Failed => format!(
                "Didn't review {} for {requester}: {}",
                ask.url,
                answer.error.as_deref().unwrap_or("no reason given")
            ),
        };
        let warn = matches!(
            answer.outcome,
            ReviewOutcome::Refused | ReviewOutcome::Failed
        );
        let _ = self.events.send(Event::PeerReview { warn, text });
        answer
    }

    async fn review_checked(
        &self,
        name: Option<String>,
        peer: EndpointId,
        ask: &ReviewAsk,
    ) -> Result<ReviewAnswer, String> {
        let reviewer = self
            .reviewer
            .clone()
            .ok_or("this agent doesn't review pull requests")?;
        let name = name.ok_or("you aren't on this agent's allowlist")?;
        let expected = format!("https://{}/{}/pull/{}", ask.host, ask.repo, ask.number);
        if !crate::github::valid_repo_slug(&ask.repo)
            || !ask.url.eq_ignore_ascii_case(&expected)
            || !branch_ok(&ask.base)
        {
            return Err("the review request isn't for a GitHub pull request".into());
        }
        let (host, _) = reviewer
            .account()
            .ok_or("this agent isn't signed in to GitHub")?;
        let repos = self.linked_repos();
        let mut offer = self
            .shares
            .lock()
            .unwrap()
            .review_offer(&name, &ask.host, &ask.repo, &repos, &host)
            .ok_or_else(|| {
                format!(
                    "this agent doesn't review {}'s pull requests for {name}",
                    ask.repo
                )
            })?;
        offer.requester = Some(peer);
        let _ = self.events.send(Event::PeerReview {
            warn: false,
            text: format!(
                "Reviewing {} for {name} ({})",
                ask.url,
                offer.offer.engine.label()
            ),
        });
        let left = Duration::from_millis(ask.deadline_ms.saturating_sub(now_ms()));
        let answer = tokio::time::timeout(left.min(REVIEW_WAIT), reviewer.review(&offer, ask))
            .await
            .unwrap_or_else(|_| {
                ReviewAnswer::failed(
                    &offer.offer.engine,
                    offer.offer.model.clone(),
                    "the review didn't finish before its deadline",
                )
            });
        Ok(answer)
    }
}

impl Agent {
    /// Asks `peer` to review a pull request with its own GitHub account, waiting up to
    /// `timeout` for its answer.
    pub async fn request_review(
        &self,
        peer: EndpointId,
        ask: ReviewAsk,
        timeout: Duration,
    ) -> Result<ReviewAnswer> {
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
            .review_waits
            .lock()
            .unwrap()
            .insert(request_id, ReviewWait { peer, reply });
        let sent = tx.send(Message::ReviewRequest {
            request_id,
            ask: Box::new(ask),
        });
        let answered = match sent {
            Ok(()) => tokio::time::timeout(timeout, answer).await.ok(),
            Err(_) => None,
        };
        self.inner.review_waits.lock().unwrap().remove(&request_id);
        match answered {
            Some(Ok(answer)) => Ok(answer),
            _ => Err(anyhow!(
                "no review came from {} in {} min",
                peer.fmt_short(),
                timeout.as_secs() / 60
            )),
        }
    }

    /// The connected peers that review pull requests for this agent: id, name and what each
    /// reviews. A peer paused until it proves its GitHub account again reviews nothing, and
    /// where this agent checks peers' accounts, a peer reviews and approves only as the account
    /// it proved (#1204): GitHub is asked for its review by that account only.
    pub fn review_peers(&self) -> Vec<(EndpointId, String, Vec<ReviewerInfo>)> {
        let offers = self.review_offers();
        let proven_only = self.inner.account_lookup().is_some();
        let trust = self.inner.trust.lock().unwrap();
        offers
            .into_iter()
            .filter(|(id, _, _)| !trust.is_held(id))
            .filter_map(|(id, name, infos)| {
                let infos: Vec<ReviewerInfo> = infos
                    .into_iter()
                    .filter(|info| !proven_only || trust.reviews_as(&id, &info.host, &info.login))
                    .collect();
                (!infos.is_empty()).then_some((id, name, infos))
            })
            .collect()
    }

    /// What each connected peer says it reviews for this agent, also one that hasn't proven its
    /// account or is paused: only to say why no peer is asked (#4424), as an agent without an
    /// account on a host can't check its peers' there. Whom to ask is [`Agent::review_peers`].
    pub fn review_offers(&self) -> Vec<(EndpointId, String, Vec<ReviewerInfo>)> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, handle)| !handle.reviews.is_empty())
            .map(|(id, handle)| (*id, handle.name.clone(), handle.reviews.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use iroh::SecretKey;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::agent::{AgentConfig, Network};
    use crate::llm::Access;
    use crate::pulls::peer_review::{PeerReviewer, ResolvedOffer};
    use crate::shares::ShareStore;
    use crate::trust::TrustedPeer;

    /// Ada's reviews with her GitHub account, each posted once its gate opens; how many she
    /// started, and who asked for the last.
    struct Gated {
        gate: Semaphore,
        started: Mutex<usize>,
        requester: Mutex<Option<EndpointId>>,
    }

    #[async_trait]
    impl PeerReviewer for Gated {
        fn account(&self) -> Option<(String, String)> {
            Some(("github.com".into(), "ada-bot".into()))
        }

        async fn review(&self, offer: &ResolvedOffer, ask: &ReviewAsk) -> ReviewAnswer {
            *self.requester.lock().unwrap() = offer.requester;
            *self.started.lock().unwrap() += 1;
            self.gate.acquire().await.unwrap().forget();
            ReviewAnswer {
                outcome: ReviewOutcome::Commented,
                url: Some(format!("{}#pullrequestreview-{}", ask.url, ask.round)),
                findings: 2,
                head: ask.head.clone(),
                login: Some("ada-bot".into()),
                ..ReviewAnswer::default()
            }
        }
    }

    /// Boss's ask to review acme/app#7 at `head`, in round `round`.
    fn ask(head: &str, round: u32) -> ReviewAsk {
        ReviewAsk {
            url: "https://github.com/acme/app/pull/7".into(),
            host: "github.com".into(),
            repo: "acme/app".into(),
            number: 7,
            base: "main".into(),
            head: Some(head.into()),
            paths: Vec::new(),
            owners: Vec::new(),
            evidence: None,
            deadline_ms: now_ms() + 600_000,
            round,
        }
    }

    /// Issue #1800: a boss back from a restart asks its peers again for the reviews it asked
    /// before, whose answers the restart lost. The same head asked again gets the review that
    /// runs, or that was posted, not a second review on GitHub; a new head gets its own.
    #[tokio::test]
    async fn a_review_asked_again_for_the_same_head_gets_the_one_running_or_posted_not_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let boss = SecretKey::generate().public();
        let mut config = AgentConfig::new("ada", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust.allow(TrustedPeer {
            name: "boss".into(),
            id: boss,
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
        });
        let mut shares = ShareStore::with_data(dir.path().join("data"));
        shares
            .set_reviews("acme/app", true, &["boss".to_owned()], None, None)
            .unwrap();
        config.shares = shares;
        let reviewer = Arc::new(Gated {
            gate: Semaphore::new(0),
            started: Mutex::new(0),
            requester: Mutex::new(None),
        });
        config.reviewer = Some(reviewer.clone());
        let (ada, _events) = Agent::bind(config).await.unwrap();
        let started = || *reviewer.started.lock().unwrap();
        let review = |ask: ReviewAsk| tokio::spawn(ada.inner.clone().review_for(boss, ask));

        let first = review(ask("abc123", 0));
        tokio::time::timeout(Duration::from_secs(10), async {
            while started() == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("ada reviews");
        assert_eq!(*reviewer.requester.lock().unwrap(), Some(boss));
        // Asked again while it runs, as after the boss's restart: a new request, counting its
        // rounds again.
        let again = review(ask("abc123", 2));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(started(), 1, "the review that runs is joined");
        reviewer.gate.add_permits(1);
        let (first, again) = (first.await.unwrap(), again.await.unwrap());
        assert_eq!(first.outcome, ReviewOutcome::Commented, "{first:?}");
        assert_eq!(again, first);
        // Asked again once posted: the same review.
        let later = review(ask("abc123", 0)).await.unwrap();
        assert_eq!(later, first);
        assert_eq!(started(), 1, "no second review of the same head");

        // A new head is reviewed again.
        reviewer.gate.add_permits(1);
        let moved = review(ask("def456", 1)).await.unwrap();
        assert_eq!(moved.head.as_deref(), Some("def456"));
        assert_eq!(started(), 2);
        ada.shutdown().await;
    }
}
