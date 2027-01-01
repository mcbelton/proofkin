use std::collections::HashSet;
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::OwnedSemaphorePermit;

use super::{
    Agent, Event, HELD_ALERTS, HOLD_ALERTS_FOR, Inner, MAX_PRIVATE_CHAT_BYTES,
    MAX_PRIVATE_CHAT_PEERS, PeerHandle,
};
use crate::chat_context as context;
use crate::protocol::Message;
use crate::trust::TrustStore;

#[cfg(test)]
use tokio::sync::oneshot;

/// Earlier peers reject even label metadata on a question-only task.
const CHAT_QUOTE_SINCE: &str = "0.56.37";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateChat {
    /// Set from the authenticated endpoint, never asserted by a peer's message.
    pub from: EndpointId,
    /// The fixed conversation identity: sorted endpoint ids, including the sender.
    pub members: Vec<EndpointId>,
    pub text: String,
}

impl PrivateChat {
    fn new(from: EndpointId, mut recipients: Vec<EndpointId>, text: String) -> Self {
        recipients.push(from);
        recipients.sort_unstable();
        Self {
            from,
            members: recipients,
            text,
        }
    }
}

fn validate_private_chat(
    sender: EndpointId,
    recipients: &mut [EndpointId],
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        bail!("Write a message before sending.");
    }
    if text.len() > MAX_PRIVATE_CHAT_BYTES {
        bail!("The message must be at most {MAX_PRIVATE_CHAT_BYTES} bytes.");
    }
    if recipients.is_empty() || recipients.len() > MAX_PRIVATE_CHAT_PEERS {
        bail!("Choose between 1 and {MAX_PRIVATE_CHAT_PEERS} recipients for a private chat.");
    }
    recipients.sort_unstable();
    if recipients.binary_search(&sender).is_ok()
        || recipients.windows(2).any(|pair| pair[0] == pair[1])
    {
        bail!("Choose each recipient once, not including yourself.");
    }
    Ok(())
}

impl Agent {
    /// Queues a chat message for every connected, allowlisted peer.
    pub fn broadcast(&self, text: impl Into<String>) -> usize {
        let msg = Message::Chat {
            from: self.inner.name.clone(),
            text: text.into(),
        };
        self.inner.with_chat_allowlist(|allowed| {
            self.inner
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, peer)| allowed(id) && peer.tx.send(msg.clone()).is_ok())
                .count()
        })
    }

    /// Connected, allowlisted peers that advertised private chat support.
    pub fn private_chat_peers(&self) -> HashSet<EndpointId> {
        self.inner.with_chat_allowlist(|allowed| {
            self.inner
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, peer)| {
                    peer.private_chat && !peer.standby() && !peer.tx.is_closed() && allowed(id)
                })
                .map(|(id, _)| *id)
                .collect()
        })
    }

    /// Queues a private message directly to its explicit recipients. Validate the whole
    /// audience before the first enqueue. This is not a delivery receipt and never retries
    /// over another route, broadcasts, or holds messages for peers that connect later.
    pub fn send_private_chat(
        &self,
        mut recipients: Vec<EndpointId>,
        text: String,
    ) -> Result<PrivateChat> {
        if !self.inner.private_chat {
            bail!("Private chat isn't enabled for this agent.");
        }
        validate_private_chat(self.id(), &mut recipients, &text)?;
        self.inner.with_chat_allowlist(|allowed| {
            let peers = self.inner.peers.lock().unwrap();
            let mut targets = Vec::with_capacity(recipients.len());
            for id in &recipients {
                if !allowed(id) {
                    bail!("A selected recipient is not on the allowlist.");
                }
                let Some(peer) = peers.get(id).filter(|peer| !peer.tx.is_closed()) else {
                    bail!("A selected recipient is not connected.");
                };
                if peer.standby() {
                    bail!("{} is offline (standby).", peer.name);
                }
                if !peer.private_chat {
                    bail!("A selected recipient doesn't support private chat.");
                }
                targets.push(peer);
            }
            let message = Message::PrivateChat {
                recipients: recipients.clone(),
                text: text.clone(),
            };
            for peer in targets {
                if peer.tx.send(message.clone()).is_err() {
                    bail!(
                        "A connection closed while sending. Some recipients may have received the message."
                    );
                }
            }
            Ok(PrivateChat::new(self.id(), recipients, text))
        })
    }

    /// Sends an alert, a chat message the team must see, to every connected peer and
    /// holds it for the allowlisted peers that aren't connected: each gets it when it
    /// connects (the last [`HELD_ALERTS`], up to [`HOLD_ALERTS_FOR`] old, while this
    /// agent runs). Returns how many peers it was sent to now.
    pub fn alert(&self, text: impl Into<String>) -> usize {
        if self.standby() {
            return 0;
        }
        let text = text.into();
        let allowlisted: Vec<EndpointId> = self
            .inner
            .trust
            .lock()
            .unwrap()
            .peers
            .iter()
            .map(|p| p.id)
            .collect();
        let msg = Message::Chat {
            from: self.inner.name.clone(),
            text: text.clone(),
        };
        // Held under the peers lock: a peer registering now gets it either way.
        let peers = self.inner.peers.lock().unwrap();
        let sent = peers
            .values()
            .filter(|p| p.tx.send(msg.clone()).is_ok())
            .count();
        let now = Instant::now();
        let mut held = self.inner.held.lock().unwrap();
        for id in allowlisted.into_iter().filter(|id| !peers.contains_key(id)) {
            let queue = held.entry(id).or_default();
            queue.retain(|(at, _)| now.duration_since(*at) < HOLD_ALERTS_FOR);
            queue.push_back((now, text.clone()));
            while queue.len() > HELD_ALERTS {
                queue.pop_front();
            }
        }
        sent
    }

    /// Peers that can answer a chat question without exposing a workspace to its model.
    /// Like chat, this follows the saved allowlist without a restart.
    pub(crate) fn chat_context_peers(&self) -> HashSet<EndpointId> {
        self.inner.with_chat_allowlist(|allowed| {
            self.inner
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, peer)| allowed(id) && live_context(peer))
                .map(|(id, _)| *id)
                .collect()
        })
    }

    /// Peers that offered Work IQ for this agent's questions in their hello.
    pub(crate) fn chat_workiq_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, peer)| peer.chat_workiq.then_some(*id))
            .collect()
    }

    /// Preflight before recall. Delegation repeats this under the live grant at each send.
    pub(crate) fn check_chat_quote(
        &self,
        id: EndpointId,
        labels: &[String],
    ) -> Result<(), &'static str> {
        let trust = self.inner.trust.lock().unwrap();
        let peers = self.inner.peers.lock().unwrap();
        self.inner
            .check_chat_quote(&trust, id, peers.get(&id), labels)
    }

    /// Candidate sources only; previewing does not open a stream to any peer.
    pub(crate) fn chat_context_sources(&self, responder: Option<EndpointId>) -> Vec<EndpointId> {
        self.chat_context_routes(responder, None)
            .map_or_else(Vec::new, |routes| {
                routes.sources.into_iter().map(|(id, _, _)| id).collect()
            })
    }

    /// The responder's route and the sources to ask, among the peers `previewed` (all
    /// when `None`): picked before the limit, so a peer that connected after the preview
    /// can't take the place of one it showed.
    fn chat_context_routes(
        &self,
        responder: Option<EndpointId>,
        previewed: Option<&[EndpointId]>,
    ) -> Option<ContextRoutes> {
        self.inner.with_chat_allowlist(|allowed| {
            let peers = self.inner.peers.lock().unwrap();
            let expected = if let Some(id) = responder {
                let peer = peers.get(&id).filter(|p| allowed(&id) && live_context(p))?;
                Some((id, peer.conn_id))
            } else {
                None
            };
            let mut sources = peers
                .iter()
                .filter(|(id, peer)| allowed(id) && live_context(peer))
                .filter(|(id, _)| previewed.is_none_or(|shown| shown.contains(id)))
                .filter_map(|(id, peer)| Some((*id, peer.conn_id, peer.context_conn.clone()?)))
                .collect::<Vec<_>>();
            sources.sort_unstable_by_key(|(id, _, _)| *id);
            sources.truncate(context::MAX_SOURCES);
            Some(ContextRoutes { expected, sources })
        })
    }

    /// One-shot context only: never sent to the responder, an executor, or a task's store.
    pub(crate) async fn lookup_chat_context(
        &self,
        question: &str,
        responder: Option<EndpointId>,
        previewed: Option<&[EndpointId]>,
    ) -> Vec<(EndpointId, context::Hit)> {
        let Some(query) = context::Query::new(question) else {
            return Vec::new();
        };
        let Some(ContextRoutes { expected, sources }) =
            self.chat_context_routes(responder, previewed)
        else {
            return Vec::new();
        };
        let mut lookups = tokio::task::JoinSet::new();
        for (id, conn_id, conn) in sources {
            let inner = self.inner.clone();
            let query = query.clone();
            lookups.spawn(async move {
                let hits = tokio::time::timeout(context::TIMEOUT, async {
                    let (mut send, mut recv) = conn.open_bi().await?;
                    context::send_frame(&mut send, &responder).await?;
                    let ready: bool = context::read_frame(&mut recv).await?;
                    if !ready || !inner.context_route_is_live((id, conn_id), expected) {
                        return anyhow::Ok(Vec::new());
                    }
                    context::send_frame(&mut send, &query).await?;
                    context::read_frame::<Vec<context::Hit>>(&mut recv).await
                })
                .await;
                (
                    id,
                    conn_id,
                    hits.ok().and_then(Result::ok).unwrap_or_default(),
                )
            });
        }
        let mut hits = Vec::new();
        while let Some(joined) = lookups.join_next().await {
            if let Ok((id, conn_id, found)) = joined {
                hits.extend(
                    found
                        .into_iter()
                        .take(context::MAX_EXCERPTS)
                        .filter_map(|hit| {
                            let score = hit.score(&query);
                            (score > 0).then_some((score, id, conn_id, hit))
                        }),
                );
            }
        }
        hits.sort_unstable_by(|(left, id, _, first), (right, peer, _, second)| {
            right.cmp(left).then_with(|| {
                (id, &first.share, &first.file, first.line).cmp(&(
                    peer,
                    &second.share,
                    &second.file,
                    second.line,
                ))
            })
        });
        hits.into_iter()
            .filter(|(_, id, conn_id, _)| {
                self.inner.context_route_is_live((*id, *conn_id), expected)
            })
            .take(context::MAX_EXCERPTS)
            .map(|(_, id, _, hit)| (id, hit))
            .collect()
    }
}

#[cfg(test)]
pub(super) struct ContextReleasePause {
    searched: oneshot::Sender<usize>,
    release: oneshot::Receiver<()>,
}

struct ContextRoutes {
    expected: Option<(EndpointId, u64)>,
    sources: Vec<(EndpointId, u64, Connection)>,
}

pub(super) fn live_context(peer: &PeerHandle) -> bool {
    !peer.tx.is_closed()
        && peer
            .context_conn
            .as_ref()
            .is_some_and(|conn| conn.close_reason().is_none())
}

impl Inner {
    pub(super) fn check_chat_quote(
        &self,
        live: &TrustStore,
        id: EndpointId,
        peer: Option<&PeerHandle>,
        labels: &[String],
    ) -> Result<(), &'static str> {
        let workers = match &self.chat_context_profile {
            Some(profile) => crate::workers::worker_ids(profile).unwrap_or_default(),
            None => self.owners_own.peers.clone(),
        };
        let check = |trust: &TrustStore| {
            if !trust.follow_ups_carry_turns(&id) {
                return Err("follow-ups are turned off for this responder");
            }
            if trust.get(&id).is_none()
                || !trust
                    .audience_for(&id, &workers)
                    .is_some_and(|audience| labels.iter().all(|label| audience.allows_named(label)))
            {
                return Err("its Microsoft 365 grant doesn't allow these labels");
            }
            Ok(())
        };
        check(live)?;
        if let Some(profile) = &self.chat_context_profile {
            let saved = profile
                .trust()
                .map_err(|_| "can't read the saved allowlist")?;
            check(&saved)?;
        }
        if crate::work_guard::not_managed(live.management_by_id(&id)).is_some() {
            return Err(crate::work_guard::M365_STAYS);
        }
        let version = peer
            .and_then(|p| p.version.as_deref())
            .and_then(super::peer_upgrade::version);
        if version < super::peer_upgrade::version(CHAT_QUOTE_SINCE) {
            return Err("update this responder to receive labeled chat questions");
        }
        Ok(())
    }

    fn context_route_is_live(
        &self,
        source: (EndpointId, u64),
        responder: Option<(EndpointId, u64)>,
    ) -> bool {
        self.with_chat_allowlist(|allowed| {
            let peers = self.peers.lock().unwrap();
            let live = |(id, seq): (EndpointId, u64)| {
                allowed(&id)
                    && peers
                        .get(&id)
                        .is_some_and(|peer| peer.conn_id == seq && live_context(peer))
            };
            live(source) && responder.is_none_or(live)
        })
    }

    /// Holds the live grants and connection stable through `use_roots`, which may
    /// write a response. Saved grants are re-read on each check, including at release.
    fn with_context_roots<T>(
        &self,
        requester: EndpointId,
        responder: Option<EndpointId>,
        conn_id: u64,
        use_roots: impl FnOnce(context::Roots) -> T,
    ) -> T {
        let trust = self.trust.lock().unwrap();
        let shares = self.shares.lock().unwrap();
        let peers = self.peers.lock().unwrap();
        if self.controls.is_standby()
            || !peers
                .get(&requester)
                .is_some_and(|peer| peer.conn_id == conn_id && live_context(peer))
        {
            return use_roots(context::Roots::new());
        }
        let source = self.endpoint.id();
        let mut roots = context::authorized_roots(&trust, &shares, source, requester, responder);
        if !roots.is_empty()
            && let Some(profile) = &self.chat_context_profile
        {
            let (Ok(trust), Ok(shares)) = (profile.trust(), profile.shares()) else {
                return use_roots(context::Roots::new());
            };
            let saved = context::authorized_roots(&trust, &shares, source, requester, responder);
            roots.retain(|name, path| saved.get(name) == Some(path));
        }
        // A linked repository's folder only for those whose GitHub accounts may read it.
        if !roots.is_empty()
            && let Some(access) = &self.repo_access
        {
            let Ok(repos) = self.read_linked_repos() else {
                return use_roots(context::Roots::new());
            };
            let trust = access.trust_now(&trust);
            let checks = access.checks();
            let readers: Vec<EndpointId> = std::iter::once(requester)
                .chain(responder.filter(|id| *id != source && *id != requester))
                .collect();
            roots.retain(|name, _| {
                shares.get(name).is_some_and(|share| {
                    readers.iter().all(|reader| {
                        access
                            .standing(&checks, &trust, reader, share, &repos)
                            .readable()
                    })
                })
            });
        }
        use_roots(roots)
    }

    pub(super) async fn serve_context(
        self: Arc<Self>,
        requester: EndpointId,
        conn_id: u64,
        mut send: SendStream,
        mut recv: RecvStream,
        slot: OwnedSemaphorePermit,
    ) -> Result<()> {
        let responder: Option<EndpointId> = context::read_frame(&mut recv).await?;
        let inner = self.clone();
        let (roots, slot) = tokio::task::spawn_blocking(move || {
            let mut roots =
                inner.with_context_roots(requester, responder, conn_id, std::convert::identity);
            roots.retain(|_, path| context::publication_dir(path).is_some());
            (roots, slot)
        })
        .await?;
        context::send_frame(&mut send, &!roots.is_empty()).await?;
        if roots.is_empty() {
            send.finish()?;
            return Ok(());
        }
        let query: context::Query = context::read_frame(&mut recv).await?;
        anyhow::ensure!(query.valid(), "invalid context query");

        let inner = self.clone();
        let (roots, hits, current, _slot) = tokio::task::spawn_blocking(move || {
            let mut allowed =
                inner.with_context_roots(requester, responder, conn_id, std::convert::identity);
            allowed.retain(|name, path| roots.get(name) == Some(path));
            let hits = context::search(&allowed, &query);
            let current =
                inner.with_context_roots(requester, responder, conn_id, std::convert::identity);
            (allowed, hits, current, slot)
        })
        .await?;
        let hits: Vec<_> = hits
            .into_iter()
            .filter(|hit| {
                current
                    .get(&hit.share)
                    .is_some_and(|path| roots.get(&hit.share) == Some(path))
            })
            .collect();
        let bytes = context::frame(&hits)?;
        #[cfg(test)]
        {
            let pause = self.context_before_release.lock().unwrap().take();
            if let Some(pause) = pause {
                let _ = pause.searched.send(hits.len());
                let _ = pause.release.await;
            }
        }
        let mut offset = 0;
        let released = poll_fn(|cx| {
            self.with_context_roots(requester, responder, conn_id, |latest| {
                // If backpressured, validate again before writing any more of the frame.
                if hits
                    .iter()
                    .any(|hit| latest.get(&hit.share) != roots.get(&hit.share))
                {
                    return Poll::Ready(anyhow::Ok(false));
                }
                while offset < bytes.len() {
                    let wrote =
                        std::task::ready!(Pin::new(&mut send).poll_write(cx, &bytes[offset..]))?;
                    if wrote == 0 {
                        return Poll::Ready(Err(anyhow!("context stream closed")));
                    }
                    offset += wrote;
                }
                Poll::Ready(Ok(true))
            })
        })
        .await?;
        if !released && offset == 0 {
            context::send_frame(&mut send, &Vec::<context::Hit>::new()).await?;
        }
        send.finish()?;
        Ok(())
    }

    /// Chat requires membership in the live and saved allowlists. A read failure
    /// denies chat; it does not change the live grants used for other peer work.
    pub(super) fn with_chat_allowlist<T>(
        &self,
        use_list: impl FnOnce(&dyn Fn(&EndpointId) -> bool) -> T,
    ) -> T {
        let live = self.trust.lock().unwrap();
        let saved = self.chat_context_profile.as_ref().map(|p| p.trust());
        use_list(&|id| {
            !self.controls.is_standby()
                && live.get(id).is_some()
                && saved
                    .as_ref()
                    .is_none_or(|saved| saved.as_ref().is_ok_and(|trust| trust.get(id).is_some()))
        })
    }

    pub(super) fn receive_private_chat(
        &self,
        from: EndpointId,
        mut recipients: Vec<EndpointId>,
        text: String,
    ) {
        if !self.private_chat
            || validate_private_chat(from, &mut recipients, &text).is_err()
            || recipients.binary_search(&self.endpoint.id()).is_err()
        {
            return;
        }
        self.with_chat_allowlist(|allowed| {
            if allowed(&from) {
                let _ = self
                    .events
                    .send(Event::PrivateChat(PrivateChat::new(from, recipients, text)));
            }
        });
    }

    /// Asks the stand-in `question`, from the allowlisted peer `from`'s `/ask-standin` chat
    /// message (see [`crate::standin::peers::InChat`]), when this agent has one. The asker
    /// is the peer by its name on the allowlist, never the name its messages give. The
    /// reply goes to that peer alone, as a chat message; a skip, or a question the stand-in
    /// can't take, sends nothing.
    pub(super) fn ask_standin(self: &Arc<Self>, from: EndpointId, question: String) {
        let Some(standin) = self.standin.clone() else {
            return;
        };
        // The saved allowlist's name, as the owner's audience lists use it, when there is one.
        let saved = self
            .chat_context_profile
            .as_ref()
            .and_then(|p| p.trust().ok());
        let name = match saved {
            Some(saved) => saved.get(&from).map(|p| p.name.clone()),
            None => self
                .trust
                .lock()
                .unwrap()
                .get(&from)
                .map(|p| p.name.clone()),
        };
        let Some(name) = name else {
            return;
        };
        let inner = self.clone();
        tokio::spawn(async move {
            let asked = match standin.ask(&name, &question).await {
                Ok(asked) => asked,
                Err(error) => {
                    eprintln!("the stand-in couldn't take {name}'s question: {error:#}");
                    return;
                }
            };
            let Some(text) = asked.reply else {
                return;
            };
            let reply = Message::Chat {
                from: inner.name.clone(),
                text,
            };
            if let Some(peer) = inner.peers.lock().unwrap().get(&from) {
                let _ = peer.tx.send(reply);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use iroh::SecretKey;

    use crate::agent::tests::{grant, local_peer};
    use crate::llm::{Access, LlmTask, Provider};
    use crate::protocol::WaitCounts;
    use crate::shares::DATA_SHARE;

    async fn assert_context_revocation(
        share: &str,
        revoke: impl FnOnce(&crate::profile::Profile, EndpointId, EndpointId),
    ) {
        let home = tempfile::tempdir().unwrap();
        let profile =
            crate::profile::Profile::open_in(&home.path().join("profiles"), "source").unwrap();
        let mut source = local_peer("source");
        let mut boss = local_peer("boss");
        let requester = boss.secret_key.public();
        let responder = SecretKey::generate().public();
        (_, source.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("boss", requester, share));
                trust.allow(grant("responder", responder, share));
                Ok(())
            })
            .unwrap();
        boss.trust
            .allow(grant("source", source.secret_key.public(), share));
        let folder = if share == DATA_SHARE {
            profile.data_folder()
        } else {
            home.path().join(share)
        };
        let notes = folder.join("chat-context");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("flight.txt"), "Osprey release notes").unwrap();
        (_, source.shares) = profile
            .update_shares(|shares| {
                if share != DATA_SHARE {
                    shares.add(share, &folder, Access::ReadOnly)?;
                }
                Ok(())
            })
            .unwrap();
        source.chat_context_profile = Some(profile.clone());
        // The reply is deliberately paused for a profile edit, not a test of the wire timeout.
        let deadline = Duration::from_secs(300);
        let (source, _events) = Agent::bind_accepting(source, None, deadline).await.unwrap();
        let (boss, _events) = Agent::bind(boss).await.unwrap();
        boss.connect(source.addr()).await.unwrap();
        let conn = tokio::time::timeout(deadline, async {
            loop {
                let conn = boss
                    .inner
                    .peers
                    .lock()
                    .unwrap()
                    .get(&source.id())
                    .and_then(|peer| peer.context_conn.clone());
                if let Some(conn) = conn {
                    break conn;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::timeout(deadline, async {
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            context::send_frame(&mut send, &Some(responder))
                .await
                .unwrap();
            assert!(context::read_frame::<bool>(&mut recv).await.unwrap());

            let (searched, found) = oneshot::channel();
            let (resume, release) = oneshot::channel();
            *source.inner.context_before_release.lock().unwrap() =
                Some(ContextReleasePause { searched, release });
            let query = context::Query::new("Osprey").unwrap();
            context::send_frame(&mut send, &query).await.unwrap();
            assert_eq!(found.await.unwrap(), 1, "ready to send a matching excerpt");

            revoke(&profile, requester, responder);
            assert!(source.trusted().get(&requester).unwrap().can_delegate);
            assert!(source.trusted().get(&responder).unwrap().can_delegate);
            assert!(source.shares().get(share).is_some());
            resume.send(()).unwrap();
            let hits: Vec<context::Hit> = context::read_frame(&mut recv).await.unwrap();
            assert!(
                hits.is_empty(),
                "no excerpt leaves the source after the edit"
            );
        })
        .await
        .unwrap();
        boss.shutdown().await;
        source.shutdown().await;
    }

    fn revoke_context_grant(profile: &crate::profile::Profile, id: EndpointId) {
        profile
            .update_trust(|trust| {
                let mut peer = trust.get(&id).unwrap().clone();
                peer.can_delegate = false;
                trust.allow(peer);
                Ok(())
            })
            .unwrap();
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_the_requesters_saved_grant_is_revoked() {
        assert_context_revocation("notes", |profile, requester, _| {
            revoke_context_grant(profile, requester);
        })
        .await;
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_the_responders_saved_grant_is_revoked() {
        assert_context_revocation("notes", |profile, _, responder| {
            revoke_context_grant(profile, responder);
        })
        .await;
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_its_saved_share_is_removed() {
        assert_context_revocation("notes", |profile, _, _| {
            profile
                .update_shares(|shares| shares.remove("notes"))
                .unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_a_saved_grant_file_cannot_be_read() {
        for allowlist in [true, false] {
            assert_context_revocation(DATA_SHARE, |profile, _, _| {
                let path = if allowlist {
                    profile.trust_path()
                } else {
                    profile.shares_path()
                };
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
            })
            .await;
        }
    }

    #[tokio::test]
    async fn removing_a_connected_peer_from_the_saved_allowlist_stops_chat_both_ways() {
        let home = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(home.path(), "alice").unwrap();
        let mut alice = local_peer("alice");
        let mut bob = local_peer("bob");
        let alice_id = alice.secret_key.public();
        let bob_id = bob.secret_key.public();
        (_, alice.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("bob", bob_id, DATA_SHARE));
                Ok(())
            })
            .unwrap();
        alice.chat_context_profile = Some(profile.clone());
        alice.private_chat = true;
        bob.private_chat = true;
        bob.trust.allow(grant("alice", alice_id, DATA_SHARE));
        let (alice, mut alice_events) = Agent::bind(alice).await.unwrap();
        let (bob, mut bob_events) = Agent::bind(bob).await.unwrap();
        bob.connect(alice.addr()).await.unwrap();
        let deadline = Duration::from_secs(10);
        tokio::time::timeout(deadline, async {
            while !alice.private_chat_peers().contains(&bob_id)
                || !bob.private_chat_peers().contains(&alice_id)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        profile
            .update_trust(|trust| {
                assert!(trust.remove("bob"));
                Ok(())
            })
            .unwrap();
        assert!(
            alice.trusted().get(&bob_id).is_some(),
            "live allowlist is unchanged"
        );
        assert!(!alice.private_chat_peers().contains(&bob_id));
        assert_eq!(alice.broadcast("outgoing public"), 0);
        let error = alice
            .send_private_chat(vec![bob_id], "outgoing private".into())
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "A selected recipient is not on the allowlist."
        );
        assert_eq!(bob.broadcast("incoming public"), 1);
        bob.send_private_chat(vec![alice_id], "incoming private".into())
            .unwrap();

        // A load message on the same connection proves the reader passed the chat messages.
        for (sender, recipient, events) in [
            (&alice, &bob, &mut bob_events),
            (&bob, &alice, &mut alice_events),
        ] {
            let peer_id = sender.id();
            sender
                .inner
                .peers
                .lock()
                .unwrap()
                .get(&recipient.id())
                .unwrap()
                .tx
                .send(Message::Load {
                    running: 0,
                    queued: 0,
                    slots: 1,
                    yours: 0,
                    waiting: WaitCounts::default(),
                    paused: false,
                    machine: None,
                    queue_limit: None,
                    room: None,
                    machine_withheld: false,
                    folders: None,
                    housekeeping: None,
                    queue: Vec::new(),
                    queue_holds: Vec::new(),
                    check_holds: Vec::new(),
                    quota: None,
                    tools: None,
                })
                .unwrap();
            tokio::time::timeout(deadline, async {
                loop {
                    match events.recv().await.unwrap() {
                        Event::PeerBusy { id } if id == peer_id => break,
                        event @ (Event::Chat { .. } | Event::PrivateChat(_)) => {
                            panic!("chat after removal: {event:?}")
                        }
                        _ => {}
                    }
                }
            })
            .await
            .unwrap();
        }
        alice.shutdown().await;
        bob.shutdown().await;
    }

    #[tokio::test]
    async fn a_peer_removed_from_the_saved_allowlist_gets_no_questions_or_lookups() {
        let home = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(home.path(), "alice").unwrap();
        let bob_profile = crate::profile::Profile::open_in(home.path(), "bob").unwrap();
        let mut alice = local_peer("alice");
        let mut bob = local_peer("bob");
        let alice_id = alice.secret_key.public();
        let bob_id = bob.secret_key.public();
        (_, alice.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("bob", bob_id, DATA_SHARE));
                Ok(())
            })
            .unwrap();
        alice.chat_context_profile = Some(profile.clone());
        // Bob shares a note Alice's lookup finds while he is on her allowlist.
        (_, bob.trust) = bob_profile
            .update_trust(|trust| {
                trust.allow(grant("alice", alice_id, DATA_SHARE));
                Ok(())
            })
            .unwrap();
        let notes = bob_profile.data_folder().join("chat-context");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("flight.txt"), "Osprey release notes").unwrap();
        (_, bob.shares) = bob_profile.update_shares(|_| Ok(())).unwrap();
        bob.chat_context_profile = Some(bob_profile);
        let (alice, _alice_events) = Agent::bind(alice).await.unwrap();
        let (bob, _bob_events) = Agent::bind(bob).await.unwrap();
        bob.connect(alice.addr()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !alice.chat_context_peers().contains(&bob_id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(alice.chat_context_sources(Some(bob_id)), [bob_id]);
        assert_eq!(
            alice.lookup_chat_context("Osprey", None, None).await.len(),
            1,
            "bob's note is found while he is allowlisted"
        );

        profile
            .update_trust(|trust| {
                assert!(trust.remove("bob"));
                Ok(())
            })
            .unwrap();
        assert!(
            alice.trusted().get(&bob_id).is_some(),
            "live allowlist is unchanged"
        );
        assert!(
            !alice.chat_context_peers().contains(&bob_id),
            "not offered to answer questions"
        );
        assert!(
            alice.chat_context_sources(None).is_empty(),
            "not previewed as a context source"
        );
        assert!(
            alice.chat_context_routes(Some(bob_id), None).is_none(),
            "no route to it as a responder"
        );
        assert!(
            alice
                .lookup_chat_context("Osprey", None, None)
                .await
                .is_empty(),
            "no lookup goes to it"
        );
        let mut question = LlmTask::new(Provider::Copilot, "What changed in Osprey?");
        question.question_only = true;
        let Err(error) = alice.send_task(bob_id, question, None) else {
            panic!("a question went to a peer removed from the saved allowlist");
        };
        assert_eq!(
            error.to_string(),
            "That responder is unavailable. Context is unavailable."
        );
        alice.shutdown().await;
        bob.shutdown().await;
    }
}
