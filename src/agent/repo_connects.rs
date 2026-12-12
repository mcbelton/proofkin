//! Connect a repository on the owner's own peers (#2191, see [`crate::repo_connect::member`]):
//! this agent clones a repository, or saves its checks or skill, when its owner's own peer
//! asks, and asks its owner's own peers to.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use iroh::EndpointId;
use tokio::sync::oneshot;

use super::{Agent, Event, Inner};
use crate::protocol::Message;
use crate::repo_connect::member::{self, MemberAnswer, MemberAsk, Members};

/// How long a peer may take to say whether it has or could clone a repository, or to save
/// its checks (it checks the tools they need) or skill.
const ASK_WAIT: Duration = Duration::from_secs(120);
/// How long a peer may take to clone one.
const CLONE_WAIT: Duration = Duration::from_secs(600);

/// An ask of `peer`, waiting for its answer.
pub(super) struct ConnectWait {
    pub peer: EndpointId,
    pub reply: oneshot::Sender<MemberAnswer>,
}

impl Inner {
    /// Answers `ask` from `peer` (see [`member::serve`]): the answer to send back. The feed
    /// says what it changed, or why it didn't.
    pub(super) async fn connect_for(
        self: Arc<Self>,
        peer: EndpointId,
        ask: MemberAsk,
    ) -> MemberAnswer {
        let Some(profile) = self.repo_link_profile.clone() else {
            return MemberAnswer::refused(format!(
                "{} doesn't clone repositories for peers",
                self.name
            ));
        };
        let store = crate::repo_account::OsCredentialStore::new(profile.clone());
        let on = member::Member {
            profile: &profile,
            cli: None,
            store: &store,
            clone_from: None,
            tool_path: self.tool_path.as_deref(),
        };
        let answer = match member::serve(&on, &peer, &ask).await {
            Ok(answer) => answer,
            Err(why) => MemberAnswer::refused(crate::redact::redact(&format!("{why:#}")).0),
        };
        if !ask.changes() {
            return answer;
        }
        let name = self
            .peer_name(&peer)
            .unwrap_or_else(|| peer.fmt_short().to_string());
        let repo = match &ask {
            MemberAsk::Check(clone) | MemberAsk::Clone(clone) => &clone.repo,
            MemberAsk::Has { repo }
            | MemberAsk::Checks { repo, .. }
            | MemberAsk::Skill { repo, .. } => repo,
        };
        let (warn, text) = match &answer.error {
            Some(why) => (true, format!("Didn't connect {repo} for {name}: {why}")),
            None => (
                false,
                format!(
                    "Connected {repo} as folder {} for {name}",
                    answer.folder.as_deref().unwrap_or("?")
                ),
            ),
        };
        let _ = self.events.send(Event::PeerControl { warn, text });
        if answer.error.is_none() {
            // The requester's entry as saved, then the folders, which tell it of its new one.
            match profile.trust() {
                Ok(saved) => self.trust.lock().unwrap().adopt(&saved, &peer),
                Err(e) => eprintln!("could not reload the allowlist: {e:#}"),
            }
            match profile.shares() {
                Ok(shares) => Agent { inner: self }.set_shares(shares),
                Err(e) => eprintln!("could not reload the shared folders: {e:#}"),
            }
        }
        answer
    }
}

#[async_trait::async_trait]
impl Members for Agent {
    /// Asks the connected peer the allowlist names `peer`, if it is the owner's own: its
    /// answer, or why it can't be asked.
    async fn ask(&self, peer: &str, ask: MemberAsk) -> Result<MemberAnswer> {
        // By its allowlist entry, not the name a connection announced.
        let id = self
            .inner
            .trust
            .lock()
            .unwrap()
            .get_by_name(peer)
            .map(|p| p.id);
        let Some(id) = id.filter(|id| self.inner.owns_peer(id)) else {
            bail!("it isn't one of your own peers: mark it as your own on your allowlist");
        };
        let found = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&id)
            .map(|h| (h.repo_connects, h.tx.clone()));
        let Some((connects, tx)) = found else {
            return Err(member::offline());
        };
        if !connects {
            return Err(member::older_release());
        }
        let timeout = match ask {
            MemberAsk::Clone(_) => CLONE_WAIT,
            _ => ASK_WAIT,
        };
        let request_id = self.new_task_id();
        let (reply, answer) = oneshot::channel();
        self.inner
            .repo_connect_waits
            .lock()
            .unwrap()
            .insert(request_id, ConnectWait { peer: id, reply });
        let sent = tx.send(Message::RepoConnectRequest {
            request_id,
            ask: Box::new(ask),
        });
        let answered = match sent {
            Ok(()) => tokio::time::timeout(timeout, answer).await.ok(),
            Err(_) => None,
        };
        self.inner
            .repo_connect_waits
            .lock()
            .unwrap()
            .remove(&request_id);
        match answered {
            Some(Ok(answer)) => Ok(answer.plain()),
            _ => bail!(
                "it didn't answer in {} s: check its agent there, then Connect again",
                timeout.as_secs()
            ),
        }
    }
}
