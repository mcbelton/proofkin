//! A new repository on a connected worker that isn't a digital worker of its owner's: the
//! owner's agent makes it on GitHub, then asks the worker, which lets it control it, to
//! link it as a folder for it (see [`crate::repo_new::create_on_peer`]). This agent links
//! one when a peer asks, and asks peers to.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;
use tokio::sync::oneshot;

use super::{Agent, Event, Inner};
use crate::protocol::Message;
use crate::repo_new::{LinkAnswer, LinkAsk, Linked};

/// How long a worker may take to say whether it could link a repository.
const CHECK_WAIT: Duration = Duration::from_secs(30);
/// How long a worker may take to clone and link one.
const LINK_WAIT: Duration = Duration::from_secs(600);

/// A link asked of `peer`, waiting for its answer.
pub(super) struct LinkWait {
    pub peer: EndpointId,
    pub reply: oneshot::Sender<LinkAnswer>,
}

impl Inner {
    /// Links `ask` for `peer`, if it may control this agent: the answer to send back. The
    /// feed says what it linked, or why it didn't.
    pub(super) async fn link_for(self: Arc<Self>, peer: EndpointId, ask: LinkAsk) -> LinkAnswer {
        let name = self
            .peer_name(&peer)
            .unwrap_or_else(|| peer.fmt_short().to_string());
        let answer = match self.clone().link_checked(peer, &ask).await {
            Ok(linked) => LinkAnswer {
                linked,
                error: None,
            },
            Err(why) => LinkAnswer::refused(crate::redact::redact(&why).0),
        };
        if ask.check && answer.error.is_none() {
            return answer;
        }
        let (warn, text) = match (&answer.linked, &answer.error) {
            (Some(linked), _) => (
                false,
                format!(
                    "Linked {} as folder {} for {name}, which made it",
                    ask.slug, linked.folder
                ),
            ),
            (None, why) => (
                true,
                format!(
                    "Didn't link {} for {name}: {}",
                    ask.slug,
                    why.as_deref().unwrap_or("no reason given")
                ),
            ),
        };
        let _ = self.events.send(Event::PeerControl { warn, text });
        answer
    }

    async fn link_checked(
        self: Arc<Self>,
        peer: EndpointId,
        ask: &LinkAsk,
    ) -> Result<Option<Linked>, String> {
        let profile = self
            .repo_link_profile
            .clone()
            .ok_or_else(|| format!("{} doesn't link repositories for peers", self.name))?;
        if !self.allows_peer_control(&peer) {
            return Err(format!(
                "{} links a new repository only for a peer it lets control it",
                self.name
            ));
        }
        if self.trust.lock().unwrap().is_held(&peer) {
            return Err(format!(
                "{} holds your grants until you prove your GitHub account again",
                self.name
            ));
        }
        let failed = |e: anyhow::Error| format!("{e:#}");
        // Another person's peer only as far as its GitHub account may read the repository.
        let repo_access = self.repo_access.as_deref();
        if ask.check {
            crate::repo_new::check_link(&profile, repo_access, &peer, ask)
                .await
                .map_err(failed)?;
            return Ok(None);
        }
        let (linked, _) = crate::repo_new::link_for_peer(&profile, repo_access, &peer, ask)
            .await
            .map_err(failed)?;
        // The requester's entry as saved, then the folders, which tell it of its new one.
        {
            let _edit = self.trust_edits.lock().unwrap();
            match profile.trust() {
                Ok(saved) => self.trust.lock().unwrap().adopt(&saved, &peer),
                Err(e) => eprintln!("could not reload the allowlist: {e:#}"),
            }
        }
        Agent { inner: self }.publish_shares(&profile);
        Ok(Some(linked))
    }
}

impl Agent {
    /// Connected peers that link a new repository this agent made, when asked (they may
    /// still refuse one that doesn't let this agent control them).
    pub fn repo_link_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| p.repo_links.then_some(*id))
            .collect()
    }

    /// Asks `peer` to link `ask`, or with `ask.check` whether it could: what it linked (none
    /// for a check), or why it didn't.
    pub async fn request_repo_link(
        &self,
        peer: EndpointId,
        ask: LinkAsk,
    ) -> Result<Option<Linked>> {
        let (tx, name) = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .map(|h| (h.tx.clone(), h.name.clone()))
            .ok_or_else(|| anyhow!("{} isn't connected", peer.fmt_short()))?;
        let timeout = if ask.check { CHECK_WAIT } else { LINK_WAIT };
        let folder = ask.folder.clone();
        let request_id = self.new_task_id();
        let (reply, answer) = oneshot::channel();
        self.inner
            .repo_link_waits
            .lock()
            .unwrap()
            .insert(request_id, LinkWait { peer, reply });
        let sent = tx.send(Message::RepoLinkRequest {
            request_id,
            ask: Box::new(ask),
        });
        let answered = match sent {
            Ok(()) => tokio::time::timeout(timeout, answer).await.ok(),
            Err(_) => None,
        };
        self.inner
            .repo_link_waits
            .lock()
            .unwrap()
            .remove(&request_id);
        let answer = match answered {
            Some(Ok(answer)) => answer,
            _ => bail!("{name} didn't answer in {} s", timeout.as_secs()),
        };
        let linked = answer
            .into_result()
            .map_err(|why| anyhow!("{name} refused: {}", plain(&format!("{why:#}"))))?;
        match linked {
            Some(linked) if linked.folder != folder => {
                bail!("{name} linked another folder than '{folder}'")
            }
            Some(mut linked) => {
                linked.branch = plain(&linked.branch);
                linked.checks = (linked.checks.into_iter())
                    .map(|(name, command)| (plain(&name), plain(&command)))
                    .collect();
                Ok(Some(linked))
            }
            None => Ok(None),
        }
    }
}

/// A peer's words without control characters, at most a few lines' worth.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(1000)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{grant, local_peer};
    use crate::profile::Profile;
    use crate::repo_new::Starter;
    use iroh::SecretKey;

    /// A worker links a new repository only for a peer it lets control it: another allowlisted
    /// peer is refused before its profile is read. Its controller's ask goes on to the checks
    /// of [`crate::repo_new::check_link`] (here, that it isn't signed in to GitHub), and nothing
    /// is linked or shared when one fails.
    #[tokio::test]
    async fn a_worker_links_a_new_repository_only_for_a_peer_that_may_control_it() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "office").unwrap();
        let [boss, other] = [(); 2].map(|_| SecretKey::generate().public());
        let mut controller = grant("boss", boss, "data");
        controller.can_control = true;
        let (_, trust) = profile
            .update_trust(|trust| {
                trust.allow(controller);
                trust.allow(grant("other", other, "data"));
                Ok(())
            })
            .unwrap();
        let mut config = local_peer("office");
        config.trust = trust;
        config.repo_link_profile = Some(profile.clone());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let ask = LinkAsk {
            host: "github.com".into(),
            slug: "octo/wishlist".into(),
            folder: "wishlist".into(),
            starter: Starter::Python,
            check: false,
        };

        let answer = agent.inner.clone().link_for(other, ask.clone()).await;
        assert_eq!(
            answer,
            LinkAnswer::refused("office links a new repository only for a peer it lets control it")
        );
        for check in [true, false] {
            let ask = LinkAsk {
                check,
                ..ask.clone()
            };
            let answer = agent.inner.clone().link_for(boss, ask).await;
            let error = answer.error.unwrap();
            assert!(
                error.starts_with(
                    "office isn't signed in to GitHub, so it can't clone octo/wishlist"
                ),
                "{error}"
            );
            assert_eq!(answer.linked, None);
        }
        assert!(profile.shares().unwrap().get("wishlist").is_none());
        let saved = profile.trust().unwrap();
        assert_eq!(saved.get(&boss).unwrap().shares, ["data"]);
        agent.shutdown().await;
    }
}
