//! The models peers' providers refused when sessions of this agent's tasks started there
//! (#1963): kept by peer until the peer runs the model again, for placement to skip the peer
//! for a while (see [`crate::model_refusals`]) and its Peers pane to warn of it.

use std::time::Duration;

use iroh::EndpointId;

use super::{Agent, Event, Inner};
use crate::model_refusals::{ModelRefused, Refusal};
use crate::protocol::Message;

impl Inner {
    /// Keeps `refused`, which `peer` said of a task of this agent's, as of now, and asks the
    /// peer to list its models again: a list that offers the model is stale. Returns what it
    /// keeps.
    pub(super) fn model_refused(&self, peer: EndpointId, refused: ModelRefused) -> Refusal {
        let wait = *self.model_refusal_wait.lock().unwrap();
        let refusal = Refusal::new(refused, crate::runs::unix_now(), wait);
        {
            let mut kept = self.model_refusals.lock().unwrap();
            let list = kept.entry(peer).or_default();
            list.retain(|kept| {
                kept.provider != refusal.provider
                    || !kept.model.eq_ignore_ascii_case(&refusal.model)
            });
            list.push(refusal.clone());
        }
        if let Some(handle) = self.peers.lock().unwrap().get(&peer) {
            let _ = handle.tx.send(Message::ModelsRequest {
                provider: refusal.provider,
            });
        }
        let _ = self.events.send(Event::PeerModels { id: peer });
        refusal
    }

    /// `peer` ran `model` for this agent (as a task's result names it, several
    /// comma-separated): its refusals of it are over.
    pub(super) fn model_ran(&self, peer: EndpointId, model: &str) {
        let mut kept = self.model_refusals.lock().unwrap();
        let Some(list) = kept.get_mut(&peer) else {
            return;
        };
        let before = list.len();
        list.retain(|refusal| !refusal.ran(model));
        if list.len() == before {
            return;
        }
        if list.is_empty() {
            kept.remove(&peer);
        }
        drop(kept);
        let _ = self.events.send(Event::PeerModels { id: peer });
    }
}

impl Agent {
    /// How long this agent's plans' placement skips a peer for a model its provider refused
    /// (#1963).
    pub fn model_refusal_wait(&self) -> Duration {
        *self.inner.model_refusal_wait.lock().unwrap()
    }

    /// Has placement skip a peer for `wait` after its provider refused a model, from now on,
    /// for refusals kept already too.
    pub fn set_model_refusal_wait(&self, wait: Duration) {
        *self.inner.model_refusal_wait.lock().unwrap() = wait;
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;
    use crate::agent::tests::local_peer;
    use crate::llm::Provider;

    /// Issue #1963: a peer's refusal of a model is kept, once per model (the latest, skipped
    /// for the boss's wait from when it came), until the peer runs that model again; running
    /// another model leaves it.
    #[tokio::test]
    async fn a_refusal_is_kept_until_its_peer_runs_the_model_again() {
        let mut config = local_peer("boss");
        config.model_refusal_wait = Duration::from_secs(600);
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let peer = SecretKey::generate().public();
        let refused = |model: &str| ModelRefused {
            provider: Provider::Copilot,
            model: model.into(),
            default: false,
            said: format!("Model \"{model}\" is not available."),
        };
        let kept = || -> Vec<(String, u64)> {
            boss.inner.model_refusals.lock().unwrap()[&peer]
                .iter()
                .map(|refusal| (refusal.model.clone(), refusal.until - refusal.at))
                .collect()
        };
        boss.inner.model_refused(peer, refused("claude-opus-5.5"));
        boss.inner.model_refused(peer, refused("Claude-Opus-5.5"));
        boss.inner.model_refused(peer, refused("gpt-5.5"));
        assert_eq!(
            kept(),
            [
                ("Claude-Opus-5.5".to_owned(), 600),
                ("gpt-5.5".to_owned(), 600)
            ],
            "once per model, the latest"
        );
        boss.inner.model_ran(peer, "claude-sonnet-5.5");
        assert_eq!(kept().len(), 2, "another model ran");
        boss.inner
            .model_ran(peer, "claude-opus-5.5 (high reasoning), claude-haiku-4.5");
        assert_eq!(kept(), [("gpt-5.5".to_owned(), 600)]);
        boss.inner.model_ran(peer, "gpt-5.5");
        assert!(
            !boss
                .inner
                .model_refusals
                .lock()
                .unwrap()
                .contains_key(&peer)
        );
    }
}
