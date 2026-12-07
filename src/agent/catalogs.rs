use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use iroh::EndpointId;
use tokio::sync::{mpsc, oneshot};

use super::{Agent, BundleWait, Event, Inner};
use crate::protocol::Message;

/// What a peer publishes to this agent from its factory, as it last said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    /// The peer, as this agent's allowlist names it.
    pub name: String,
    pub entries: Vec<crate::protocol::CatalogItem>,
    /// When it said so (RFC 3339, UTC).
    pub at: String,
}

impl Agent {
    /// What allowlisted peers publish to this agent from their factories, by publisher, as
    /// they last said while connected.
    pub fn catalogs(&self) -> Vec<(EndpointId, Published)> {
        let trust = self.inner.trust.lock().unwrap();
        self.inner
            .catalogs
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| {
                // Under the name the allowlist gives it now.
                let name = trust.get(id)?.name.clone();
                Some((*id, Published { name, ..p.clone() }))
            })
            .collect()
    }

    /// Asks connected peer `peer` for the bundle of release `version` of its agent `agent`,
    /// and waits at most `timeout` for it. Fails with the peer's reason if it doesn't send
    /// it (it doesn't publish it to this agent, it is too big, it doesn't verify there).
    pub async fn request_bundle(
        &self,
        peer: EndpointId,
        agent: &str,
        version: &str,
        timeout: Duration,
    ) -> Result<crate::protocol::Bundle> {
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
            .bundles
            .lock()
            .unwrap()
            .insert(request_id, BundleWait { peer, reply });
        let sent = tx.send(Message::BundleRequest {
            request_id,
            agent: agent.to_owned(),
            version: version.to_owned(),
        });
        let answered = match sent {
            Ok(()) => tokio::time::timeout(timeout, answer).await.ok(),
            Err(_) => None,
        };
        self.inner.bundles.lock().unwrap().remove(&request_id);
        match answered {
            Some(Ok(Ok(bundle))) => Ok(bundle),
            Some(Ok(Err(why))) => Err(anyhow!("{why}")),
            _ => Err(anyhow!(
                "no bundle came from {} in {}s",
                peer.fmt_short(),
                timeout.as_secs()
            )),
        }
    }

    /// Sends connected peers their catalog when what this agent's owner publishes changed;
    /// [`Self::watch_catalog`] does it every so often.
    pub fn refresh_catalog(&self) {
        self.inner.refresh_catalog();
    }

    /// Looks every `every` at what this agent's owner publishes (it can change in the web
    /// UI or with the command line), and sends connected peers their catalog when it
    /// changed.
    pub fn watch_catalog(&self, every: Duration) {
        let inner = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                if *inner.shutdown.borrow() {
                    return;
                }
                let refreshed = inner.clone();
                let _ = tokio::task::spawn_blocking(move || refreshed.refresh_catalog()).await;
            }
        });
    }
}

impl Inner {
    /// The catalog `peer` gets: what this agent's owner publishes to it (nothing if it
    /// publishes nothing, or the peer isn't on the allowlist).
    pub(super) fn catalog_for(&self, peer: &EndpointId) -> Vec<crate::protocol::CatalogItem> {
        let Some(publisher) = &self.publisher else {
            return Vec::new();
        };
        let entry = self.trust.lock().unwrap().get(peer).cloned();
        entry
            .map(|entry| publisher.entries_for(&entry))
            .unwrap_or_default()
    }

    /// Keeps what `peer` (`name` on the allowlist) says it publishes to this agent, checked
    /// (see [`crate::factory::catalog::clean`]); tells the application when it changed.
    pub(super) fn received_catalog(
        &self,
        peer: EndpointId,
        name: &str,
        entries: Vec<crate::protocol::CatalogItem>,
    ) {
        let entries = crate::factory::catalog::clean(entries);
        let mut catalogs = self.catalogs.lock().unwrap();
        let same = catalogs
            .get(&peer)
            .is_some_and(|p| p.entries == entries && p.name == name);
        if same || (entries.is_empty() && !catalogs.contains_key(&peer)) {
            return;
        }
        let count = entries.len();
        if entries.is_empty() {
            catalogs.remove(&peer);
        } else {
            catalogs.insert(
                peer,
                Published {
                    name: name.to_owned(),
                    entries,
                    at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                },
            );
        }
        drop(catalogs);
        let _ = self.events.send(Event::Catalog {
            name: name.to_owned(),
            id: peer,
            entries: count,
        });
    }

    /// The bundle `peer` asks for, if this agent's owner publishes it to the peer, or why
    /// not (built off the async runtime: it reads and hashes the release's files).
    pub(super) async fn bundle_for(
        &self,
        peer: EndpointId,
        agent: String,
        version: String,
    ) -> Result<crate::protocol::Bundle, String> {
        let entry = self.trust.lock().unwrap().get(&peer).cloned();
        let (Some(publisher), Some(entry)) = (self.publisher.clone(), entry) else {
            return Err(format!(
                "{} publishes no {agent} {version} to you",
                self.name
            ));
        };
        tokio::task::spawn_blocking(move || publisher.bundle_for(&entry, &agent, &version))
            .await
            .unwrap_or_else(|e| Err(format!("the bundle couldn't be made: {e}")))
    }

    /// Sends each connected peer its catalog when it changed since it was last sent.
    pub(super) fn refresh_catalog(&self) {
        if self.publisher.is_none() {
            return;
        }
        let peers: Vec<(EndpointId, mpsc::UnboundedSender<Message>)> = self
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, h)| (*id, h.tx.clone()))
            .collect();
        for (id, tx) in peers {
            let now = self.catalog_for(&id);
            let mut sent = self.catalog_sent.lock().unwrap();
            if sent.get(&id).is_some_and(|before| *before == now)
                || (now.is_empty() && !sent.contains_key(&id))
            {
                continue;
            }
            if tx
                .send(Message::Catalog {
                    entries: now.clone(),
                })
                .is_ok()
            {
                sent.insert(id, now);
            }
        }
    }
}
