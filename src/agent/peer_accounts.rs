//! Peers prove their GitHub account to each other (#1204): the challenges this agent sends
//! when a peer connects and every day, the proofs it makes when a peer asks, and what it does
//! with the answers. It records the account a peer proved, and pauses a peer whose proof
//! fails, or whose account GitHub no longer finds or reports suspended, until it proves its
//! account again (see [`crate::account_proof`] and [`TrustStore::hold`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;
use tokio::sync::{mpsc, oneshot};

use super::{Agent, Event, Inner};
use crate::account_proof::{
    self, AccountLookup, AccountProof, AccountStatus, Checked, Expected, OwnersRecords,
};
use crate::audit::{PeerAccountEvent, PeerAccountRecord};
use crate::protocol::Message;
use crate::pulls::peer_review::now_ms;
use crate::repo_account::{RepoAccount, kept_github_accounts};
use crate::trust::{GithubAccount, ProvenAccount, TrustStore};

/// How long a peer has to answer a challenge.
pub(super) const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// How often the agent looks for accounts due to be checked again.
const RENEW_POLL: Duration = Duration::from_secs(60 * 60);

/// A challenge sent to a peer, waiting for its proof.
struct Challenge {
    conn_id: u64,
    nonce: String,
    sent: Instant,
    /// Who waits to learn how it ended (`proofkin peers verify`).
    waiters: Vec<oneshot::Sender<String>>,
}

/// The challenges this agent sent, and when it last checked each peer's account.
#[derive(Default)]
pub(super) struct Challenges {
    open: HashMap<EndpointId, Challenge>,
    checked: HashMap<EndpointId, Instant>,
}

/// What checking a peer's account changed on the allowlist.
#[derive(Debug, Default, PartialEq, Eq)]
struct Settled {
    /// It proved an account it hadn't proven before (its first, or another one).
    news: bool,
    /// It got its grants back.
    resumed: bool,
    /// It was paused by this check.
    paused: bool,
    /// Why it is paused, if it is.
    held: Option<String>,
    /// The account it proved, as the allowlist has it now.
    account: Option<GithubAccount>,
    /// The account its owner typed for it, when that isn't the one it proved.
    typed: Option<String>,
}

/// Records on `trust` what checking `peer`'s account found at `now_ms`. A proven account
/// ends a pause for its account; a refused proof, or an account GitHub no longer finds or
/// reports suspended, pauses the peer. A peer that sends no proof, or one by a key that isn't
/// registered on GitHub, is paused only if it proved an account before: one that never did stays
/// as it was, with no proven account, and a pause an earlier release gave it for such a key ends.
fn settle(trust: &mut TrustStore, peer: &EndpointId, checked: &Checked, now_ms: u64) -> Settled {
    let mut settled = Settled::default();
    match checked {
        Checked::Proven(account) => {
            settled.news = trust.prove(peer, account, now_ms);
            settled.resumed = trust.release(peer);
            if trust.typed_disagrees(peer) {
                settled.typed = trust.get(peer).and_then(|p| p.github.clone());
            }
        }
        Checked::Refused(reason) => settled.paused = trust.hold(peer, reason, now_ms),
        Checked::NoProof(_) if held_for_its_key(trust, peer) => {
            settled.resumed = trust.release(peer);
        }
        Checked::NoProof(reason) => {
            let proven = trust
                .proven_account(peer)
                .filter(|_| !trust.is_held(peer))
                .map(ProvenAccount::account);
            if let Some(account) = proven {
                let reason = format!("it sent no proof of {account}: {reason}");
                settled.paused = trust.hold(peer, &reason, now_ms);
            }
        }
        Checked::Unregistered(reason) => {
            if trust.proven_account(peer).is_some() {
                settled.paused = trust.hold(peer, reason, now_ms);
            } else if held_for_its_key(trust, peer) {
                settled.resumed = trust.release(peer);
            }
        }
        Checked::Unknown(_) => {}
    }
    settled.held = trust.hold_of(peer).map(|hold| hold.reason.clone());
    settled.account = trust.proven_account(peer).map(ProvenAccount::account);
    settled
}

/// Whether `peer`, which never proved an account, is paused only because its key isn't registered
/// on GitHub, as an earlier release did.
fn held_for_its_key(trust: &TrustStore, peer: &EndpointId) -> bool {
    trust.proven_account(peer).is_none()
        && trust
            .hold_of(peer)
            .is_some_and(|hold| hold.reason.starts_with(account_proof::NOT_REGISTERED))
}

/// What checking `name`'s account came to, in words.
fn describe(name: &str, checked: &Checked, settled: &Settled) -> String {
    let reason = match checked {
        Checked::Proven(account) => {
            let mut text = if settled.resumed {
                format!("{name} proved GitHub account {account} again and got its grants back")
            } else if settled.news {
                format!("{name} proved GitHub account {account}")
            } else {
                format!("{name} proved GitHub account {account} again")
            };
            if let Some(typed) = &settled.typed {
                text.push_str(&format!(
                    "; the account typed for it, {typed}, isn't that one, so it isn't used"
                ));
            }
            return text;
        }
        Checked::Refused(reason)
        | Checked::Unregistered(reason)
        | Checked::NoProof(reason)
        | Checked::Unknown(reason) => reason,
    };
    match (&settled.held, checked) {
        (None, Checked::NoProof(_) | Checked::Unregistered(_)) if settled.resumed => {
            format!("{name} got its grants back, and proves no GitHub account: {reason}")
        }
        (Some(held), _) if settled.paused => {
            format!("{name} is paused until it proves its GitHub account again: {held}")
        }
        (Some(held), _) => {
            format!("{name} stays paused until it proves its GitHub account again: {held}")
        }
        (None, Checked::NoProof(_) | Checked::Unregistered(_)) => {
            format!("{name} proves no GitHub account: {reason}")
        }
        (None, Checked::Unknown(_)) => {
            format!("{name}'s GitHub account couldn't be checked: {reason}")
        }
        (None, _) => format!("{name}'s GitHub account proof was refused: {reason}"),
    }
}

/// A peer's own words, bounded: no control characters, at most 300 characters.
fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect()
}

fn no_proof(nonce: String, error: impl Into<String>) -> Message {
    Message::AccountProof {
        nonce,
        proof: None,
        error: Some(error.into()),
    }
}

impl Inner {
    pub(super) fn account_lookup(&self) -> Option<Arc<dyn AccountLookup>> {
        self.accounts.as_ref()?.lookup.clone()
    }

    /// The hosts this agent asks about peers' accounts besides github.com and GHE.com: its
    /// owner's, those of the owner's own accounts, and those of the repositories they
    /// connected to an account, as they are now.
    fn account_hosts(&self) -> Vec<String> {
        let mut hosts = self
            .accounts
            .as_ref()
            .map(|accounts| accounts.hosts.clone())
            .unwrap_or_default();
        let profile = self.accounts.as_ref().and_then(|a| a.profile.as_ref());
        if let Some(profile) = profile {
            match kept_github_accounts(profile) {
                Ok(kept) => hosts.extend(kept.into_iter().map(|kept| kept.repo.host)),
                Err(error) => eprintln!("couldn't read the connected repositories: {error:#}"),
            }
        }
        let trust = self.trust.lock().unwrap();
        hosts.extend(trust.own_accounts.iter().map(|own| own.host.clone()));
        hosts
    }

    /// What this agent's records say is its owner's, for [`account_proof::review_account`]: the
    /// account their profile signs in with, those `proofkin peers mine` lists on `trust`, the
    /// ones gh signed in that they connected repositories to, and the digital workers they run.
    /// A digital worker runs none: its owner's other agents aren't its own. What can't be read
    /// counts as nobody's.
    pub(super) fn owners_records(&self, trust: &TrustStore) -> OwnersRecords {
        let own = self.own();
        let mut accounts = trust.own_accounts.clone();
        accounts.extend(own.account.map(|account| GithubAccount {
            host: account.host,
            login: account.login,
        }));
        let profile = self.accounts.as_ref().and_then(|a| a.profile.as_ref());
        let connected = profile.and_then(|profile| kept_github_accounts(profile).ok());
        for kept in connected.unwrap_or_default() {
            // Whose a token is isn't known.
            if let RepoAccount::GhAuth { user } = kept.account {
                accounts.push(GithubAccount {
                    host: kept.repo.host,
                    login: user,
                });
            }
        }
        let workers = match self.owner_id {
            Some(_) => Vec::new(),
            None => own.peers,
        };
        OwnersRecords { accounts, workers }
    }

    /// Asks `peer`, on its connection `conn_id`, to prove its GitHub account, unless this
    /// agent checks no accounts. A challenge still open on that connection isn't sent again.
    /// `waiter` learns how it ends. Returns whether a challenge is open.
    pub(super) fn challenge_account(
        &self,
        peer: EndpointId,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<Message>,
        waiter: Option<oneshot::Sender<String>>,
    ) -> bool {
        if self.account_lookup().is_none() {
            return false;
        }
        let now = Instant::now();
        let mut checks = self.account_checks.lock().unwrap();
        checks.checked.insert(peer, now);
        let open = checks
            .open
            .get(&peer)
            .is_some_and(|c| c.conn_id == conn_id && now.duration_since(c.sent) < ANSWER_WAIT);
        if !open {
            let nonce = account_proof::new_nonce();
            let waiters = checks
                .open
                .remove(&peer)
                .map(|c| c.waiters)
                .unwrap_or_default();
            let challenge = Message::AccountChallenge {
                nonce: nonce.clone(),
            };
            if tx.send(challenge).is_err() {
                return false;
            }
            let challenge = Challenge {
                conn_id,
                nonce,
                sent: now,
                waiters,
            };
            checks.open.insert(peer, challenge);
        }
        if let Some(waiter) = waiter
            && let Some(challenge) = checks.open.get_mut(&peer)
        {
            challenge.waiters.push(waiter);
        }
        true
    }

    /// Answers `peer`'s challenge `nonce`: a proof of this agent's owner's GitHub account for
    /// this pair of agents, or why it has none. Only peers on the allowlist get one.
    pub(super) async fn prove_account(self: Arc<Self>, peer: EndpointId, nonce: String) -> Message {
        if !account_proof::nonce_ok(&nonce) {
            return no_proof(nonce, "the challenge isn't one this agent signs");
        }
        if !self.is_trusted(&peer) {
            return no_proof(nonce, "this agent proves its account only to its allowlist");
        }
        let Some(prover) = self.accounts.as_ref().and_then(|a| a.prover.clone()) else {
            return no_proof(nonce, "this agent proves no GitHub account");
        };
        let made = tokio::task::spawn_blocking(move || prover.account())
            .await
            .unwrap_or_else(|error| Err(format!("the proof couldn't be made: {error}")));
        match made {
            Ok((account, key)) => {
                let me = self.endpoint.id();
                let proof = account_proof::prove(&account, &key, me, peer, &nonce, now_ms());
                Message::AccountProof {
                    nonce,
                    proof: Some(Box::new(proof)),
                    error: None,
                }
            }
            Err(error) => no_proof(nonce, error),
        }
    }

    /// `peer`'s answer, on its connection `conn_id`, to the challenge `nonce`: checks the
    /// proof and settles what it means for the peer. An answer to no open challenge is
    /// ignored.
    pub(super) async fn account_proved(
        self: Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        nonce: String,
        proof: Option<Box<AccountProof>>,
        error: Option<String>,
    ) {
        let Some(lookup) = self.account_lookup() else {
            return;
        };
        let waiters = {
            let mut checks = self.account_checks.lock().unwrap();
            let asked = checks
                .open
                .get(&peer)
                .is_some_and(|c| c.conn_id == conn_id && c.nonce == nonce);
            if !asked {
                return;
            }
            checks.open.remove(&peer).map(|c| c.waiters)
        };
        let checked = match proof {
            Some(proof) => {
                let hosts = self.account_hosts();
                let expected = Expected {
                    prover: peer,
                    verifier: self.endpoint.id(),
                    nonce: &nonce,
                    now_ms: now_ms(),
                    hosts: &hosts,
                };
                account_proof::verify(&proof, &expected, lookup.as_ref()).await
            }
            None => Checked::NoProof(plain(error.as_deref().unwrap_or("it gave no reason"))),
        };
        let text = self.settle_account(peer, &checked);
        for waiter in waiters.into_iter().flatten() {
            let _ = waiter.send(text.clone());
        }
    }

    /// Asks GitHub whether it still finds `account`, which `peer` proved while it isn't
    /// connected to prove it again: GitHub no longer finding it, or reporting it suspended,
    /// pauses the peer.
    async fn check_away(&self, peer: EndpointId, account: &GithubAccount) -> String {
        let Some(lookup) = self.account_lookup() else {
            return "this agent checks no peer's GitHub account".into();
        };
        let checks = &self.account_checks;
        checks.lock().unwrap().checked.insert(peer, Instant::now());
        let checked = match lookup.status(account).await {
            Ok(AccountStatus::Active { .. }) => {
                let name = self.peer_name(&peer).unwrap_or_default();
                let held = self
                    .trust
                    .lock()
                    .unwrap()
                    .hold_of(&peer)
                    .map(|h| h.reason.clone());
                return match held {
                    Some(reason) => format!(
                        "GitHub finds {account}; {name} stays paused until it proves its account \
                         again when it connects ({reason})"
                    ),
                    None => format!("GitHub still finds {account}, which {name} proved"),
                };
            }
            Ok(status) => Checked::Refused(account_proof::gone(account, &status)),
            Err(reason) => Checked::Unknown(reason),
        };
        self.settle_account(peer, &checked)
    }

    /// Records what checking `peer`'s account found: in the allowlist (also the saved one,
    /// when the agent has a profile), the audit log and the feed. A peer paused or resumed
    /// learns at once what it may use now. Returns it in words.
    fn settle_account(&self, peer: EndpointId, checked: &Checked) -> String {
        let name = self
            .peer_name(&peer)
            .unwrap_or_else(|| peer.fmt_short().to_string());
        let now = now_ms();
        let profile = self.accounts.as_ref().and_then(|a| a.profile.as_ref());
        // Most peers prove no account: a check that changes nothing isn't saved.
        let (unsaved, changes) = {
            let live = self.trust.lock().unwrap();
            let mut probe = live.clone();
            let settled = settle(&mut probe, &peer, checked, now);
            (settled, probe != *live)
        };
        let settled = match profile {
            Some(profile) if changes => {
                let _edit = self.trust_edits.lock().unwrap();
                match profile.update_trust(|trust| Ok(settle(trust, &peer, checked, now))) {
                    Ok((settled, saved)) => {
                        self.trust.lock().unwrap().adopt(&saved, &peer);
                        settled
                    }
                    Err(error) => {
                        return format!(
                            "what checking {name}'s GitHub account found couldn't be saved: \
                             {error:#}"
                        );
                    }
                }
            }
            Some(_) => unsaved,
            None => settle(&mut self.trust.lock().unwrap(), &peer, checked, now),
        };
        let text = describe(&name, checked, &settled);
        let mut records = Vec::new();
        if settled.paused {
            records.push((PeerAccountEvent::Paused, settled.held.clone()));
        }
        if settled.resumed {
            records.push((PeerAccountEvent::Resumed, None));
        } else if settled.news {
            records.push((PeerAccountEvent::Proven, None));
        }
        let audit = self.accounts.as_ref().and_then(|a| a.audit.as_ref());
        if let Some(audit) = audit {
            for (event, reason) in &records {
                audit.record_peer_account(PeerAccountRecord {
                    ts_ms: 0,
                    peer_account: *event,
                    peer: name.clone(),
                    peer_id: peer,
                    account: settled.account.as_ref().map(ToString::to_string),
                    reason: reason.clone(),
                });
            }
        }
        if !records.is_empty() {
            let warn = settled.paused || settled.typed.is_some();
            let _ = self.events.send(Event::PeerAccount {
                warn,
                text: text.clone(),
            });
        }
        if let Checked::Unknown(reason) = checked {
            eprintln!("{name}'s GitHub account couldn't be checked: {reason}");
        }
        if settled.paused || settled.resumed {
            let shares = self.shares_for(&peer);
            let reviews = self.reviews_for(&peer);
            if let Some(handle) = self.peers.lock().unwrap().get(&peer) {
                let _ = handle.tx.send(Message::Shares { shares });
                let _ = handle.tx.send(Message::Reviews { reviews });
            }
            self.refresh_catalog();
        }
        if !records.is_empty() {
            self.answer_reviews(&peer);
        }
        text
    }

    /// Why `peer` gets none of its grants now, if it is paused until it proves its GitHub
    /// account again: as the refusal it is told.
    pub(super) fn account_hold(&self, peer: &EndpointId) -> Option<String> {
        let trust = self.trust.lock().unwrap();
        let hold = trust.hold_of(peer)?;
        Some(format!(
            "this agent paused you until you prove your GitHub account again: {}",
            hold.reason
        ))
    }

    /// Checks peers' accounts again every day (see [`account_proof::RENEW_MS`]): connected
    /// peers prove theirs again, and GitHub is asked whether it still finds the accounts
    /// that peers not connected proved.
    pub(super) async fn watch_accounts(self: Arc<Self>) {
        let mut shutdown = self.shutdown.subscribe();
        loop {
            tokio::select! {
                _ = tokio::time::sleep(RENEW_POLL) => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
            self.renew_accounts().await;
        }
    }

    async fn renew_accounts(&self) {
        let every = Duration::from_millis(account_proof::RENEW_MS);
        let now = Instant::now();
        let due = |peer: &EndpointId| {
            let checks = self.account_checks.lock().unwrap();
            checks
                .checked
                .get(peer)
                .is_none_or(|at| now.duration_since(*at) >= every)
        };
        let connected: Vec<(EndpointId, u64, mpsc::UnboundedSender<Message>)> = self
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, handle)| (*id, handle.conn_id, handle.tx.clone()))
            .collect();
        for (peer, conn_id, tx) in &connected {
            if due(peer) {
                self.challenge_account(*peer, *conn_id, tx, None);
            }
        }
        let away: Vec<(EndpointId, ProvenAccount)> = {
            let trust = self.trust.lock().unwrap();
            trust
                .proven
                .iter()
                .filter_map(|(id, proven)| Some((id.parse().ok()?, proven.clone())))
                .filter(|(id, _)| !trust.is_held(id) && !connected.iter().any(|c| c.0 == *id))
                .collect()
        };
        for (peer, proven) in away {
            let fresh = now_ms().saturating_sub(proven.proven_ms) < account_proof::RENEW_MS;
            if !fresh && due(&peer) {
                self.check_away(peer, &proven.account()).await;
            }
        }
    }
}

impl Agent {
    /// Checks `peer`'s GitHub account now (`proofkin peers verify`): asks it to prove its
    /// account if it is connected, else asks GitHub whether it still finds the account it
    /// proved. Returns what came of it.
    pub async fn verify_peer_account(&self, peer: &str) -> Result<String> {
        let inner = &self.inner;
        if inner.account_lookup().is_none() {
            bail!("this agent checks no peer's GitHub account");
        }
        let (id, name, proven) = {
            let trust = inner.trust.lock().unwrap();
            let entry = trust
                .peers
                .iter()
                .find(|p| p.name == peer || p.id.to_string() == peer)
                .ok_or_else(|| anyhow!("{peer} isn't on the allowlist"))?;
            let proven = trust.proven_account(&entry.id).map(ProvenAccount::account);
            (entry.id, entry.name.clone(), proven)
        };
        let connection = inner
            .peers
            .lock()
            .unwrap()
            .get(&id)
            .map(|handle| (handle.conn_id, handle.tx.clone()));
        if let Some((conn_id, tx)) = connection {
            let (waiter, answer) = oneshot::channel();
            if inner.challenge_account(id, conn_id, &tx, Some(waiter))
                && let Ok(Ok(text)) = tokio::time::timeout(ANSWER_WAIT, answer).await
            {
                return Ok(text);
            }
            bail!("{name} didn't answer: it may run a Proofkin that doesn't prove GitHub accounts");
        }
        let Some(account) = proven else {
            bail!(
                "{name} isn't connected and hasn't proven a GitHub account: it proves one when \
                 it connects"
            );
        };
        Ok(inner.check_away(id, &account).await)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use iroh::SecretKey;

    use super::*;
    use crate::account_proof::{AccountChecks, Prover, sshsig};
    use crate::agent::{AgentConfig, Network};
    use crate::audit::{AuditLog, AuditRecord};
    use crate::llm::Access;
    use crate::profile::Profile;
    use crate::repo_account::{Connected, RepoAccounts, RepoRef};
    use crate::shares::{DATA_SHARE, ShareStore};
    use crate::trust::{Own, ProvenGithub, TrustedPeer};

    /// GitHub, as the boss's agent asks it about carol's account.
    struct Github {
        status: Mutex<AccountStatus>,
        keys: Vec<String>,
    }

    #[async_trait]
    impl AccountLookup for Github {
        async fn status(&self, _: &GithubAccount) -> Result<AccountStatus, String> {
            Ok(self.status.lock().unwrap().clone())
        }

        async fn signing_keys(&self, _: &GithubAccount) -> Result<Vec<String>, String> {
            Ok(self.keys.clone())
        }
    }

    /// Carol's agent proves `account` with the signing key she registered to it.
    struct Carol {
        account: GithubAccount,
        key: SecretKey,
    }

    impl Prover for Carol {
        fn account(&self) -> Result<(GithubAccount, SecretKey), String> {
            Ok((self.account.clone(), self.key.clone()))
        }
    }

    fn peer(name: &str, secret: SecretKey) -> AgentConfig {
        let mut config = AgentConfig::new(name, secret);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    }

    fn grant(name: &str, id: EndpointId) -> TrustedPeer {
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
            shares: vec![DATA_SHARE.into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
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

    /// The next account notice in the feed: whether it warns, and its text.
    async fn notice(events: &mut mpsc::UnboundedReceiver<Event>) -> (bool, String) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match events.recv().await {
                    Some(Event::PeerAccount { warn, text }) => return (warn, text),
                    Some(_) => {}
                    None => panic!("the feed closed"),
                }
            }
        })
        .await
        .expect("an account notice in the feed")
    }

    fn set(github: &Github, status: AccountStatus) {
        *github.status.lock().unwrap() = status;
    }

    /// Carol reviews pull requests with the account she proves.
    struct Reviews;

    #[async_trait]
    impl crate::pulls::peer_review::PeerReviewer for Reviews {
        fn account(&self) -> Option<(String, String)> {
            Some(("github.com".into(), "carol-gh".into()))
        }

        async fn review(
            &self,
            _: &crate::pulls::peer_review::ResolvedOffer,
            _: &crate::pulls::peer_review::ReviewAsk,
        ) -> crate::pulls::peer_review::ReviewAnswer {
            unreachable!("no review is asked here")
        }
    }

    /// Carol proves her account when she connects. When GitHub reports it suspended, or no
    /// longer finds it, the boss's agent pauses her: her allowlist entry keeps no grants and
    /// she sees no shared folders, the feed warns and the audit log says why, until she
    /// proves it again. She hears each time whether her reviews are used (#4770). The daily
    /// check of a peer that isn't connected pauses it too.
    #[tokio::test]
    async fn a_suspended_or_missing_account_pauses_the_peer_and_stops_its_shares() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&dir.path().join("profiles"), "boss").unwrap();
        let (boss_key, carol_key, signing) = (
            SecretKey::generate(),
            SecretKey::generate(),
            SecretKey::generate(),
        );
        let (boss_id, carol_id) = (boss_key.public(), carol_key.public());
        let active = AccountStatus::Active {
            login: "carol-gh".into(),
        };
        let github = Arc::new(Github {
            status: Mutex::new(active.clone()),
            keys: vec![sshsig::public_key_line(&signing, "carol's laptop")],
        });
        let audit_path = dir.path().join("audit.jsonl");
        let checks = AccountChecks {
            lookup: Some(github.clone()),
            audit: Some(Arc::new(AuditLog::new(audit_path.clone()))),
            profile: Some(profile.clone()),
            ..AccountChecks::default()
        };
        let mut boss = peer("boss", boss_key);
        (_, boss.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("carol", carol_id));
                Ok(())
            })
            .unwrap();
        boss.serve_checks = true;
        boss.shares = ShareStore::with_data(dir.path().join("data"));
        boss.accounts = Some(checks.clone());
        let mut carol = peer("carol", carol_key);
        carol.trust.allow(grant("boss", boss_id));
        let account = GithubAccount::parse("carol-gh").unwrap();
        carol.accounts = Some(AccountChecks {
            prover: Some(Arc::new(Carol {
                account: account.clone(),
                key: signing,
            })),
            ..AccountChecks::default()
        });
        carol.shares = ShareStore::with_data(dir.path().join("carol"));
        carol
            .shares
            .set_reviews("acme/app", true, &["boss".to_owned()], None, None)
            .unwrap();
        carol.reviewer = Some(Arc::new(Reviews));
        let (boss, mut feed) = Agent::bind(boss).await.unwrap();
        let (carol, _carol_events) = Agent::bind(carol).await.unwrap();
        // What the boss told her is missing for her reviews: nothing, once it uses them.
        let missing = |carol: &Agent| -> Option<String> {
            let peers = carol.inner.peers.lock().unwrap();
            let said = peers.get(&boss_id)?.review_standings.as_ref()?.first()?;
            Some(said.missing.clone())
        };
        let boss_shares = |carol: &Agent| -> Option<Vec<String>> {
            let boss = carol.peers().into_iter().find(|p| p.id == boss_id)?;
            Some(boss.shares.into_iter().map(|s| s.name).collect())
        };

        // She proves her account when she connects, and uses the folder shared with her.
        carol.connect(boss.addr()).await.unwrap();
        assert_eq!(
            notice(&mut feed).await,
            (
                false,
                "carol proved GitHub account github.com/carol-gh".into()
            )
        );
        let proven = boss.trusted().proven_account(&carol_id).cloned().unwrap();
        assert_eq!(proven.account(), account);
        assert_eq!(
            profile.trust().unwrap().proven_account(&carol_id),
            Some(&proven)
        );
        until("carol's shared folder", || {
            boss_shares(&carol) == Some(vec![DATA_SHARE.into()])
        })
        .await;
        until("the boss to use carol's reviews", || {
            missing(&carol).as_deref() == Some("")
        })
        .await;

        // GitHub reports her account suspended.
        set(&github, AccountStatus::Suspended);
        let reason = "GitHub reports github.com/carol-gh suspended";
        let paused = format!("carol is paused until it proves its GitHub account again: {reason}");
        assert_eq!(boss.verify_peer_account("carol").await.unwrap(), paused);
        assert_eq!(notice(&mut feed).await, (true, paused));
        for trust in [boss.trusted(), profile.trust().unwrap()] {
            assert_eq!(trust.hold_of(&carol_id).unwrap().reason, reason);
            let entry = trust.get(&carol_id).unwrap();
            assert!(entry.paused && !entry.can_delegate && entry.shares.is_empty());
            // Her owner's grants are kept for when she proves her account again.
            assert_eq!(trust.unheld(&carol_id).unwrap().shares, [DATA_SHARE]);
        }
        until("carol's shares to stop", || {
            boss_shares(&carol) == Some(Vec::new())
        })
        .await;
        let held = format!("you are paused until you prove your GitHub account again: {reason}");
        until("carol to hear why her reviews aren't used", || {
            missing(&carol).is_some_and(|said| said.starts_with(&held))
        })
        .await;
        let paused_by = |reason: &str| {
            AuditLog::read_records(&audit_path, 100)
                .unwrap()
                .into_iter()
                .any(|record| match record {
                    AuditRecord::PeerAccount(r) => {
                        r.peer_account == PeerAccountEvent::Paused
                            && r.peer == "carol"
                            && r.reason.as_deref() == Some(reason)
                    }
                    _ => false,
                })
        };
        assert!(paused_by(reason));
        // Resuming her by hand doesn't end it.
        let resume = profile.set_peer_paused("carol", false).unwrap_err();
        assert!(format!("{resume:#}").contains("proves its GitHub account again"));

        // Her account is back: proving it again resumes her.
        set(&github, active.clone());
        let resumed = "carol proved GitHub account github.com/carol-gh again and got its \
                       grants back";
        assert_eq!(boss.verify_peer_account("carol").await.unwrap(), resumed);
        assert_eq!(notice(&mut feed).await, (false, resumed.into()));
        assert!(!boss.trusted().is_held(&carol_id));
        until("carol's shared folder again", || {
            boss_shares(&carol) == Some(vec![DATA_SHARE.into()])
        })
        .await;
        until("the boss to use carol's reviews again", || {
            missing(&carol).as_deref() == Some("")
        })
        .await;

        // GitHub no longer finds it.
        set(&github, AccountStatus::Missing);
        let reason = "GitHub no longer finds github.com/carol-gh";
        assert!(
            boss.verify_peer_account("carol")
                .await
                .unwrap()
                .ends_with(reason)
        );
        assert!(boss.trusted().is_held(&carol_id) && paused_by(reason));
        until("carol's shares to stop again", || {
            boss_shares(&carol) == Some(Vec::new())
        })
        .await;

        // Another agent of the boss checks the account carol proved to it while she isn't
        // connected: GitHub reporting it suspended pauses her there too.
        let elsewhere = tempfile::tempdir().unwrap();
        let other = Profile::open_in(elsewhere.path(), "boss").unwrap();
        let mut away = peer("away", SecretKey::generate());
        (_, away.trust) = other
            .update_trust(|trust| {
                trust.allow(grant("carol", carol_id));
                trust.prove(&carol_id, &account, now_ms());
                Ok(())
            })
            .unwrap();
        away.accounts = Some(AccountChecks {
            profile: Some(other.clone()),
            ..checks
        });
        let (away, _away_events) = Agent::bind(away).await.unwrap();
        set(&github, AccountStatus::Suspended);
        assert_eq!(
            away.verify_peer_account("carol").await.unwrap(),
            "carol is paused until it proves its GitHub account again: GitHub reports \
             github.com/carol-gh suspended"
        );
        assert!(other.trust().unwrap().is_held(&carol_id));
    }

    /// A peer proves an account on a GitHub Enterprise Server host its boss doesn't sign in at
    /// once the boss connects a repository there, with no restart: until then the boss asks that
    /// host nothing, and the peer is paused (#4424).
    #[tokio::test]
    async fn a_peer_proves_its_account_on_a_connected_repositorys_enterprise_server() {
        const GHES: &str = "ghe.acme.example";
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&dir.path().join("profiles"), "boss").unwrap();
        let [boss_key, carol_key, signing] = [(); 3].map(|()| SecretKey::generate());
        let (boss_id, carol_id) = (boss_key.public(), carol_key.public());
        let mut boss = peer("boss", boss_key);
        (_, boss.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("carol", carol_id));
                Ok(())
            })
            .unwrap();
        boss.accounts = Some(AccountChecks {
            lookup: Some(Arc::new(Github {
                status: Mutex::new(AccountStatus::Active {
                    login: "carol-gh".into(),
                }),
                keys: vec![sshsig::public_key_line(&signing, "carol's laptop")],
            })),
            hosts: vec!["github.com".into()],
            profile: Some(profile.clone()),
            ..AccountChecks::default()
        });
        let mut carol = peer("carol", carol_key);
        carol.trust.allow(grant("boss", boss_id));
        carol.accounts = Some(AccountChecks {
            prover: Some(Arc::new(Carol {
                account: GithubAccount::new(GHES, "carol-gh").unwrap(),
                key: signing,
            })),
            ..AccountChecks::default()
        });
        let (boss, mut feed) = Agent::bind(boss).await.unwrap();
        let (carol, _carol_events) = Agent::bind(carol).await.unwrap();
        carol.connect(boss.addr()).await.unwrap();
        let (warn, text) = notice(&mut feed).await;
        assert!(
            warn && text.contains("ghe.acme.example isn't github.com"),
            "{text}"
        );

        let connected = RepoAccounts {
            accounts: vec![Connected {
                repo: RepoRef {
                    host: GHES.into(),
                    slug: "acme/app".into(),
                },
                account: RepoAccount::GhAuth {
                    user: "boss-acme".into(),
                },
            }],
        };
        std::fs::write(
            RepoAccounts::path(&profile.dir),
            serde_json::to_string(&connected).unwrap(),
        )
        .unwrap();
        assert_eq!(
            boss.verify_peer_account("carol").await.unwrap(),
            "carol proved GitHub account ghe.acme.example/carol-gh again and got its grants back"
        );
        assert!(boss.trusted().reviews_as(&carol_id, GHES, "carol-gh"));
    }

    /// The owner's accounts are the one their profile signs in with, those they listed and those
    /// gh signed in for a connected repository, not a token's. The digital workers they run are
    /// theirs, but a digital worker's fellow agents aren't its own.
    #[tokio::test]
    async fn the_owners_records_name_their_accounts_and_the_workers_they_run() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&dir.path().join("profiles"), "boss").unwrap();
        let connect = |host: &str, account| Connected {
            repo: RepoRef {
                host: host.into(),
                slug: "acme/app".into(),
            },
            account,
        };
        let user = "octo-corp".to_owned();
        let connected = RepoAccounts {
            accounts: vec![
                connect("corp.ghe.com", RepoAccount::GhAuth { user }),
                connect("other.ghe.com", RepoAccount::GithubToken),
            ],
        };
        std::fs::create_dir_all(&profile.dir).unwrap();
        std::fs::write(
            RepoAccounts::path(&profile.dir),
            serde_json::to_string(&connected).unwrap(),
        )
        .unwrap();
        let worker = SecretKey::generate().public();
        let records = async |owner_id| {
            let mut boss = peer("boss", SecretKey::generate());
            boss.owner_id = owner_id;
            boss.own = Own {
                account: Some(ProvenGithub {
                    login: "octocat".into(),
                    host: "github.com".into(),
                }),
                peers: vec![worker],
            };
            let listed = GithubAccount::parse("octo-home").unwrap();
            boss.trust.own_accounts.push(listed);
            boss.accounts = Some(AccountChecks {
                profile: Some(profile.clone()),
                ..AccountChecks::default()
            });
            let (boss, _events) = Agent::bind(boss).await.unwrap();
            let records = boss.inner.owners_records(&boss.trusted());
            boss.shutdown().await;
            records
        };
        let owners = records(None).await;
        let accounts: Vec<String> = owners.accounts.iter().map(ToString::to_string).collect();
        assert_eq!(
            accounts,
            [
                "github.com/octo-home",
                "github.com/octocat",
                "corp.ghe.com/octo-corp"
            ]
        );
        assert_eq!(owners.workers, [worker]);
        let owner = SecretKey::generate().public();
        assert_eq!(records(Some(owner)).await.workers, []);
    }

    /// What a check comes to on the allowlist: a peer that never proved an account and sends
    /// no proof stays as it was; one that proved an account and no longer proves it is
    /// paused; a check that couldn't ask GitHub changes nothing.
    #[test]
    fn a_peer_that_no_longer_proves_the_account_it_proved_is_paused() {
        let carol = SecretKey::generate().public();
        let mut trust = TrustStore::default();
        trust.allow(grant("carol", carol));
        let none = Checked::NoProof("its owner isn't signed in to GitHub".into());
        assert_eq!(settle(&mut trust, &carol, &none, 1), Settled::default());
        assert!(trust.get(&carol).is_some_and(|p| !p.paused));

        let account = GithubAccount::parse("carol-gh").unwrap();
        let proven = settle(&mut trust, &carol, &Checked::Proven(account), 2);
        assert!(proven.news && !proven.paused);
        let unknown = Checked::Unknown("GitHub couldn't be asked".into());
        assert!(!settle(&mut trust, &carol, &unknown, 3).paused);
        assert!(!trust.is_held(&carol));

        let gone = settle(&mut trust, &carol, &none, 4);
        assert!(gone.paused);
        assert_eq!(
            gone.held.as_deref(),
            Some("it sent no proof of github.com/carol-gh: its owner isn't signed in to GitHub")
        );
        assert!(
            trust
                .get(&carol)
                .is_some_and(|p| p.paused && p.shares.is_empty())
        );
        assert_eq!(trust.unheld(&carol).unwrap().shares, [DATA_SHARE]);
    }

    /// #4823: a key that was made and never registered on GitHub proves no more than none does:
    /// it pauses only a peer that proved an account before, and ends the pause an earlier release
    /// gave one that never did.
    #[test]
    fn a_key_that_isnt_registered_pauses_only_a_peer_that_proved_an_account() {
        let carol = SecretKey::generate().public();
        let mut trust = TrustStore::default();
        trust.allow(grant("carol", carol));
        let reason = "the key that signed it isn't one of github.com/carol-gh's SSH signing keys \
                      on GitHub";
        let unregistered = Checked::Unregistered(reason.into());
        let settled = settle(&mut trust, &carol, &unregistered, 1);
        assert_eq!(settled, Settled::default());
        assert_eq!(
            describe("carol", &unregistered, &settled),
            format!("carol proves no GitHub account: {reason}")
        );

        assert!(trust.hold(&carol, reason, 2));
        let settled = settle(&mut trust, &carol, &unregistered, 3);
        assert!(settled.resumed && settled.held.is_none());
        assert_eq!(trust.get(&carol).unwrap().shares, [DATA_SHARE]);
        assert_eq!(
            describe("carol", &unregistered, &settled),
            format!("carol got its grants back, and proves no GitHub account: {reason}")
        );
        // Also once its owner took the key away again.
        assert!(trust.hold(&carol, reason, 3));
        let none = Checked::NoProof("its owner hasn't set up a GitHub signing key".into());
        assert!(settle(&mut trust, &carol, &none, 3).resumed && !trust.is_held(&carol));
        // Another reason's pause goes on, also when the peer's own words are in it.
        for other in [
            "GitHub reports github.com/carol-gh suspended",
            "'x isn't one of y' isn't a GitHub login",
        ] {
            trust.hold(&carol, other, 4);
            assert!(!settle(&mut trust, &carol, &unregistered, 5).resumed);
            assert_eq!(trust.hold_of(&carol).unwrap().reason, other);
        }
        assert!(trust.release(&carol));

        let account = GithubAccount::parse("carol-gh").unwrap();
        settle(&mut trust, &carol, &Checked::Proven(account), 6);
        assert!(settle(&mut trust, &carol, &unregistered, 7).paused);
        assert!(!settle(&mut trust, &carol, &unregistered, 8).resumed);
        assert!(trust.is_held(&carol));
    }
}
