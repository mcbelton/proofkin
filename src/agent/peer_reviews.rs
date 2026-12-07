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
    /// answer to send back. The feed and the audit log record it.
    pub(super) async fn review_for(
        self: Arc<Self>,
        peer: EndpointId,
        ask: ReviewAsk,
    ) -> ReviewAnswer {
        let name = self.peer_name(&peer);
        let requester = name.clone().unwrap_or_else(|| peer.fmt_short().to_string());
        let checked = match self.account_hold(&peer) {
            Some(why) => Err(why),
            None => self.review_checked(name, &ask).await,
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
        let offer = self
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
        let offers: Vec<(EndpointId, String, Vec<ReviewerInfo>)> = self
            .inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, handle)| !handle.reviews.is_empty())
            .map(|(id, handle)| (*id, handle.name.clone(), handle.reviews.clone()))
            .collect();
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
}
