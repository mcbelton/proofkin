//! Peers prove their GitHub account to each other (see "Proven GitHub accounts" in
//! docs/internet-p2p.md). When two agents connect, each asks the other to sign a challenge
//! naming both endpoint IDs, a fresh nonce and the time, with an SSH signing key its owner
//! registered to the account (`proofkin github signing-key --add`). The agent that asked
//! checks the signature against the keys GitHub lists for the account
//! (`GET /users/{login}/ssh_signing_keys`), and asks GitHub whether it still finds the account
//! and whether it is suspended.
//!
//! No token is sent to the peer: each agent asks GitHub with its own sign-in at the account's
//! host, or an account it connected a repository there with. A proof holds only for its
//! pair of endpoint IDs and for a few minutes, so it can't be shown to a third agent or kept
//! for later. Enterprise Managed Users, who can't create public content, can register signing
//! keys.
//!
//! For pull request reviews only, a peer that is the owner's own by the owner's records may
//! also review with one of the owner's own accounts without a proof (see [`review_account`]).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};

use crate::audit::AuditLog;
use crate::profile::{DEFAULT_GITHUB_HOST, GithubAuth, Profile};
use crate::repo_account::{self, Cli};
use crate::trust::{GithubAccount, TrustStore};

/// How long a proof may be used after it was signed.
pub const PROOF_TTL_MS: u64 = 5 * 60 * 1000;
/// How far ahead of the clock of the agent that checks it a proof may be dated.
pub const CLOCK_SKEW_MS: u64 = 2 * 60 * 1000;
/// How often a connected peer proves its account again, and GitHub is asked about it.
pub const RENEW_MS: u64 = 24 * 60 * 60 * 1000;
/// The SSH signature namespace: a proof's signature can't pass for a commit's, or the other
/// way round.
pub const NAMESPACE: &str = "proofkin-peer-account";
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);

/// A peer's proof that its owner signs in to GitHub as `login` at `host`, made for one pair
/// of agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountProof {
    pub host: String,
    pub login: String,
    /// The agent that proves its account.
    pub prover: EndpointId,
    /// The agent it proves it to.
    pub verifier: EndpointId,
    /// The challenge the verifier sent.
    pub nonce: String,
    /// When it was signed (unix milliseconds).
    pub signed_ms: u64,
    /// An SSH signature, as `ssh-keygen -Y sign -n proofkin-peer-account` makes them, of
    /// [`AccountProof::challenge_text`].
    pub signature: String,
}

impl AccountProof {
    /// What the signature signs: every field but the signature, one line each.
    pub fn challenge_text(&self) -> String {
        format!(
            "proofkin peer account proof v1\nhost: {}\nlogin: {}\nprover: {}\nverifier: {}\n\
             nonce: {}\nsigned: {}\n",
            self.host.to_ascii_lowercase(),
            self.login.to_ascii_lowercase(),
            self.prover,
            self.verifier,
            self.nonce,
            self.signed_ms,
        )
    }
}

/// A new challenge.
pub fn new_nonce() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Whether `nonce` is a challenge as [`new_nonce`] makes them; an agent signs no other, so
/// what it signs keeps its shape.
pub fn nonce_ok(nonce: &str) -> bool {
    nonce.len() == 32
        && nonce
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Signs a proof that the owner of this agent (`prover`) signs in to GitHub as `account`,
/// with the signing key `key` registered to it, for `verifier`'s challenge `nonce`.
pub fn prove(
    account: &GithubAccount,
    key: &SecretKey,
    prover: EndpointId,
    verifier: EndpointId,
    nonce: &str,
    now_ms: u64,
) -> AccountProof {
    let mut proof = AccountProof {
        host: account.host.clone(),
        login: account.login.clone(),
        prover,
        verifier,
        nonce: nonce.to_owned(),
        signed_ms: now_ms,
        signature: String::new(),
    };
    proof.signature = sshsig::sign(key, NAMESPACE, proof.challenge_text().as_bytes());
    proof
}

/// The challenge a proof must answer: this agent (`verifier`) asked `prover` with `nonce`.
pub struct Expected<'a> {
    pub prover: EndpointId,
    pub verifier: EndpointId,
    pub nonce: &'a str,
    pub now_ms: u64,
    /// The hosts this agent asks about accounts besides github.com and GHE.com: its owner's.
    /// A peer can't make it ask another server.
    pub hosts: &'a [String],
}

/// What can be checked without GitHub: the proof answers this challenge, for this pair of
/// agents, in time, names an account at a host this agent asks, and its signature signs it.
/// Returns the account and the public key that signed.
pub fn check(
    proof: &AccountProof,
    expected: &Expected<'_>,
) -> Result<(GithubAccount, [u8; 32]), String> {
    if proof.prover != expected.prover || proof.verifier != expected.verifier {
        return Err("it was made for another pair of agents".into());
    }
    if proof.nonce != expected.nonce {
        return Err("it doesn't answer this agent's challenge".into());
    }
    if expected.now_ms > proof.signed_ms.saturating_add(PROOF_TTL_MS) {
        return Err("it has expired".into());
    }
    if proof.signed_ms > expected.now_ms.saturating_add(CLOCK_SKEW_MS) {
        return Err("it is dated in the future".into());
    }
    let account = GithubAccount::new(&proof.host, &proof.login)?;
    let asked = account.host == DEFAULT_GITHUB_HOST
        || account.host.ends_with(".ghe.com")
        || expected
            .hosts
            .iter()
            .any(|host| host.eq_ignore_ascii_case(&account.host));
    if !asked {
        return Err(format!(
            "{} isn't github.com, a GHE.com host or a host where this agent's owner has an \
             account",
            account.host
        ));
    }
    let key = sshsig::verify(
        &proof.signature,
        NAMESPACE,
        proof.challenge_text().as_bytes(),
    )?;
    Ok((account, key))
}

/// What GitHub says about an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountStatus {
    /// GitHub finds it; `login` as GitHub spells it.
    Active {
        login: String,
    },
    Suspended,
    /// GitHub no longer finds it.
    Missing,
}

/// How the reason of [`Checked::Unregistered`] says it, also as an earlier release saved it.
/// Compare its start only: the end names an account, in a peer's own words.
pub(crate) const NOT_REGISTERED: &str = "the key that signed it isn't one of ";

/// How checking a peer's account ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// The proof holds: the account, as GitHub spells it.
    Proven(GithubAccount),
    /// The proof doesn't hold, or GitHub no longer finds the account or reports it
    /// suspended: why.
    Refused(String),
    /// The key that signed the proof isn't one of the account's on GitHub: why. A peer whose key
    /// was made and never registered sends this, and proves no more than one that sends none.
    Unregistered(String),
    /// The peer sent no proof: it can't make one, or didn't answer. [`verify`] doesn't
    /// return it.
    NoProof(String),
    /// GitHub couldn't be asked: nothing changes.
    Unknown(String),
}

/// Checks `proof` against `expected` (see [`check`]) and asks GitHub, through `lookup`,
/// whether it still finds the account, whether it is suspended, and whether the key that
/// signed the proof is one of the account's SSH signing keys.
pub async fn verify(
    proof: &AccountProof,
    expected: &Expected<'_>,
    lookup: &dyn AccountLookup,
) -> Checked {
    let (account, key) = match check(proof, expected) {
        Ok(checked) => checked,
        Err(reason) => return Checked::Refused(reason),
    };
    let login = match lookup.status(&account).await {
        Ok(AccountStatus::Active { login }) if login.eq_ignore_ascii_case(&account.login) => login,
        Ok(AccountStatus::Active { .. }) => account.login.clone(),
        Ok(status) => return Checked::Refused(gone(&account, &status)),
        Err(reason) => return Checked::Unknown(reason),
    };
    let keys = match lookup.signing_keys(&account).await {
        Ok(keys) => keys,
        Err(reason) => return Checked::Unknown(reason),
    };
    if !keys
        .iter()
        .any(|line| sshsig::key_of_line(line) == Some(key))
    {
        return Checked::Unregistered(format!(
            "{NOT_REGISTERED}{account}'s SSH signing keys on GitHub"
        ));
    }
    Checked::Proven(GithubAccount {
        host: account.host,
        login,
    })
}

/// Why `account` no longer counts, as GitHub's `status` says.
pub fn gone(account: &GithubAccount, status: &AccountStatus) -> String {
    match status {
        AccountStatus::Suspended => format!("GitHub reports {account} suspended"),
        AccountStatus::Missing => format!("GitHub no longer finds {account}"),
        AccountStatus::Active { .. } => format!("GitHub finds {account}"),
    }
}

/// Asks GitHub about accounts; tests use a fake.
#[async_trait]
pub trait AccountLookup: Send + Sync {
    /// Whether GitHub finds `account`, and whether it is suspended. An error: GitHub couldn't
    /// be asked.
    async fn status(&self, account: &GithubAccount) -> Result<AccountStatus, String>;

    /// `account`'s SSH signing keys, as public key lines (`ssh-ed25519 AAAA…`).
    async fn signing_keys(&self, account: &GithubAccount) -> Result<Vec<String>, String>;
}

/// Asks GitHub's REST API. It uses this agent's own sign-in only at the host it signs in at,
/// and at another host that of a repository connected there; elsewhere it asks without one.
pub struct GithubLookup {
    profile: Profile,
}

impl GithubLookup {
    pub fn new(profile: Profile) -> Self {
        Self { profile }
    }

    /// The token this agent asks `host` with, and sends to no other: its owner's own, if they
    /// sign in there, else that of an account they connected a repository there with (#4424).
    /// github.com answers without a sign-in, so it gets only the owner's own.
    pub async fn token(&self, host: &str) -> Option<String> {
        self.sign_in(host).await.map(|(token, _)| token)
    }

    /// [`Self::token`], and whether it is gh's, which is asked again once GitHub refuses it.
    async fn sign_in(&self, host: &str) -> Option<(String, bool)> {
        let (profile, asked) = (self.profile.clone(), host.to_owned());
        let (profile, own) = tokio::task::spawn_blocking(move || {
            let profile = profile.reload().ok()?;
            let signs_in = profile
                .github_host()
                .is_some_and(|own| own.eq_ignore_ascii_case(&asked));
            // A digital worker's owner is read again here, and may have switched hosts since.
            let own = signs_in
                .then(|| profile.github().ok())
                .flatten()
                .filter(|credentials| credentials.host.eq_ignore_ascii_case(&asked));
            Some((profile, own))
        })
        .await
        .ok()
        .flatten()?;
        if let Some(credentials) = own
            && let Ok(token) = credentials.token().await
        {
            let from_gh = matches!(credentials.token, crate::github::AccountToken::Gh(_));
            return Some((token, from_gh));
        }
        if host.eq_ignore_ascii_case(DEFAULT_GITHUB_HOST) {
            return None;
        }
        repo_account::github_token_on(&profile, host, &Cli::gh()).await
    }

    /// GETs `path` from `account`'s host: its status, its body, and whether this agent signed
    /// in to ask.
    async fn get(
        &self,
        account: &GithubAccount,
        path: &str,
    ) -> Result<(u16, String, bool), String> {
        let (token, from_gh) = self.sign_in(&account.host).await.unzip();
        let answer = self.get_with(account, path, token.as_deref()).await?;
        if answer.0 != 401 || from_gh != Some(true) {
            return Ok(answer);
        }
        crate::gh_auth::refused();
        match self.token(&account.host).await {
            Some(token) => self.get_with(account, path, Some(&token)).await,
            None => Ok(answer),
        }
    }

    async fn get_with(
        &self,
        account: &GithubAccount,
        path: &str,
        token: Option<&str>,
    ) -> Result<(u16, String, bool), String> {
        let http = crate::workiq::client::http_client(LOOKUP_TIMEOUT)
            .map_err(|error| format!("{error:#}"))?;
        let mut request = http
            .get(format!("{}{path}", api_base(&account.host)))
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "proofkin");
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|e| format!("couldn't ask {}: {}", account.host, e.without_url()))?;
        let status = response.status().as_u16();
        let body = response.text().await.map_err(|e| {
            format!(
                "couldn't read {}'s answer: {}",
                account.host,
                e.without_url()
            )
        })?;
        Ok((status, body, token.is_some()))
    }
}

/// Where `host`'s REST API is.
pub(crate) fn api_base(host: &str) -> String {
    if host == DEFAULT_GITHUB_HOST {
        "https://api.github.com".to_owned()
    } else if host.ends_with(".ghe.com") {
        format!("https://api.{host}")
    } else {
        format!("https://{host}/api/v3")
    }
}

/// What GitHub's answer to `GET /users/{login}` says about `account`. Asked without a sign-in,
/// a host other than github.com may hide accounts that exist: that is no answer.
fn status_of(
    account: &GithubAccount,
    status: u16,
    body: &str,
    signed_in: bool,
) -> Result<AccountStatus, String> {
    match status {
        200 => {
            let user: serde_json::Value = serde_json::from_str(body)
                .map_err(|_| format!("{}'s answer about {account} isn't JSON", account.host))?;
            if user.get("suspended_at").is_some_and(|at| !at.is_null()) {
                return Ok(AccountStatus::Suspended);
            }
            let login = user.get("login").and_then(|login| login.as_str());
            Ok(AccountStatus::Active {
                login: login.unwrap_or(&account.login).to_owned(),
            })
        }
        404 | 410 if signed_in || account.host == DEFAULT_GITHUB_HOST => Ok(AccountStatus::Missing),
        401 | 403 | 404 if !signed_in => Err(format!(
            "{} doesn't say whether it finds {account} without a sign-in, and this agent's owner \
             doesn't sign in there",
            account.host
        )),
        _ => Err(format!(
            "{} answered {status} about {account}",
            account.host
        )),
    }
}

#[async_trait]
impl AccountLookup for GithubLookup {
    async fn status(&self, account: &GithubAccount) -> Result<AccountStatus, String> {
        let path = format!("/users/{}", account.login);
        let (status, body, signed_in) = self.get(account, &path).await?;
        status_of(account, status, &body, signed_in)
    }

    async fn signing_keys(&self, account: &GithubAccount) -> Result<Vec<String>, String> {
        let path = format!("/users/{}/ssh_signing_keys?per_page=100", account.login);
        let (status, body, _) = self.get(account, &path).await?;
        if status != 200 {
            return Err(format!(
                "{} answered {status} about {account}'s signing keys",
                account.host
            ));
        }
        let keys: Vec<serde_json::Value> = serde_json::from_str(&body).map_err(|_| {
            format!(
                "{}'s list of {account}'s signing keys isn't JSON",
                account.host
            )
        })?;
        Ok(keys
            .iter()
            .filter_map(|key| Some(key.get("key")?.as_str()?.to_owned()))
            .collect())
    }
}

/// What this agent proves: its owner's GitHub account and the signing key registered to it.
pub trait Prover: Send + Sync {
    /// The account and the key, or why this agent can't prove an account. It may block.
    fn account(&self) -> Result<(GithubAccount, SecretKey), String>;
}

/// The profile's GitHub sign-in (its owner's, for a digital worker) and the signing key kept
/// in that profile's secret store (`proofkin github signing-key`).
pub struct ProfileProver {
    profile: Profile,
}

impl ProfileProver {
    pub fn new(profile: Profile) -> Self {
        Self { profile }
    }
}

impl Prover for ProfileProver {
    fn account(&self) -> Result<(GithubAccount, SecretKey), String> {
        let profile = self
            .profile
            .reload()
            .and_then(|profile| profile.account_profile())
            .map_err(|error| format!("{error:#}"))?;
        let Some(GithubAuth::Gh { user, host }) = &profile.config.github else {
            return Err("its owner isn't signed in to GitHub (proofkin github login)".into());
        };
        let account = GithubAccount::new(host, user)?;
        let key = profile
            .existing_account_signing_key()
            .map_err(|error| format!("{error:#}"))?
            .ok_or("its owner hasn't set up a GitHub signing key (proofkin github signing-key)")?;
        Ok((account, key))
    }
}

/// What registering this agent's signing key to its owner's account came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Registered {
    Added,
    /// GitHub already has the key.
    Already,
}

/// Registers the public half of `key` to the account `profile` signs in to GitHub with, as an
/// SSH signing key titled `title` (`proofkin github signing-key --add`). The token needs the
/// `admin:ssh_signing_key` scope.
pub async fn register_signing_key(
    profile: &Profile,
    key: &SecretKey,
    title: &str,
) -> anyhow::Result<Registered> {
    let credentials = {
        let profile = profile.clone();
        tokio::task::spawn_blocking(move || profile.github()).await??
    };
    let http = crate::workiq::client::http_client(LOOKUP_TIMEOUT)?;
    let body = serde_json::to_string(&serde_json::json!({
        "title": title,
        "key": sshsig::public_key_line(key, title),
    }))?;
    let host = &credentials.host;
    let response = credentials
        .call(
            |response: &reqwest::Response| response.status() == reqwest::StatusCode::UNAUTHORIZED,
            |token| {
                let asked = http
                    .post(format!("{}/user/ssh_signing_keys", api_base(host)))
                    .header("Accept", "application/vnd.github+json")
                    .header("User-Agent", "proofkin")
                    .bearer_auth(token)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body.clone())
                    .send();
                async move {
                    asked
                        .await
                        .map_err(|e| anyhow::anyhow!("couldn't ask {host}: {}", e.without_url()))
                }
            },
        )
        .await?;
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    match status {
        201 => Ok(Registered::Added),
        422 if text.contains("already in use") => Ok(Registered::Already),
        401 | 403 | 404 => anyhow::bail!(
            "GitHub refused to add the key (HTTP {status}): the token of {}@{} needs the \
             admin:ssh_signing_key scope; run: proofkin github grant admin:ssh_signing_key \
             --profile {}, then this again",
            credentials.user,
            credentials.host,
            profile.name
        ),
        _ => anyhow::bail!(
            "GitHub refused to add the key (HTTP {status}): {}",
            text.chars().take(300).collect::<String>()
        ),
    }
}

/// How a running agent proves its own account and checks its peers' (see
/// [`crate::agent::AgentConfig::accounts`]).
#[derive(Clone, Default)]
pub struct AccountChecks {
    /// What this agent proves; none: it proves nothing, and says so when asked.
    pub prover: Option<Arc<dyn Prover>>,
    /// How it asks GitHub; none: it checks no peer's account.
    pub lookup: Option<Arc<dyn AccountLookup>>,
    /// The hosts its owner signs in at besides github.com and GHE.com: it asks them about
    /// accounts too, as it does the hosts of the owner's own accounts and those of the
    /// repositories connected in `profile`.
    pub hosts: Vec<String>,
    /// Where it records proofs and pauses.
    pub audit: Option<Arc<AuditLog>>,
    /// The profile whose allowlist keeps the proofs and holds, and whose connected
    /// repositories' hosts are asked too; none: proofs and holds are kept only while the
    /// agent runs.
    pub profile: Option<Profile>,
}

/// What an agent's own records say is its owner's, besides the marks on its allowlist: never
/// what a peer says of itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnersRecords {
    /// The owner's own GitHub accounts, each on its host.
    pub accounts: Vec<GithubAccount>,
    /// The digital workers this agent's owner runs.
    pub workers: Vec<EndpointId>,
}

impl OwnersRecords {
    /// Whether they say that `peer` is the owner's: a digital worker they run, or marked as their
    /// own on `trust`, and not marked as another person's.
    pub(crate) fn say_own(&self, trust: &TrustStore, peer: &EndpointId) -> bool {
        trust.get(peer).is_some_and(|entry| {
            !trust.is_other_person(&entry.id) && (entry.own || self.workers.contains(&entry.id))
        })
    }
}

/// How an agent knows the GitHub account a peer says it reviews pull requests with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownBy {
    /// The peer proved it.
    Proof,
    /// The peer is the owner's own by their records, and the account is one of theirs. It
    /// serves reviews only, never approvals.
    OwnersRecords,
}

/// Why a peer can't review with the GitHub account it says it signs in with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountGap {
    /// It is paused until it proves its account again, for this reason.
    Paused(String),
    /// It is the owner's own, but the account is none of theirs, and it hasn't proven it.
    NotOwnersAccount,
    /// It isn't the owner's own by their records, and hasn't proven the account.
    /// `names_owners`: it names one of the owner's accounts, which proves nothing.
    Unproven { names_owners: bool },
}

/// How `peer`'s `account` is known for reviewing pull requests on the account's host, or why it
/// isn't. A peer that proved it reviews with it. So does, without a proof, a peer the owner's
/// records say is theirs that names one of the owner's own accounts: a digital worker they run
/// (`records`) or a peer they marked as their own on `trust`, unless it is marked as another
/// person's. Having proven another of the owner's accounts isn't enough, though it makes a peer
/// the owner's own elsewhere (see [`TrustStore::owns`]).
pub fn review_account(
    trust: &TrustStore,
    records: &OwnersRecords,
    peer: &EndpointId,
    account: &GithubAccount,
) -> Result<KnownBy, AccountGap> {
    // A key a successor statement replaced goes as its successor.
    let entry = trust.get(peer);
    let hold = trust.hold_of(peer).or_else(|| trust.hold_of(&entry?.id));
    if let Some(hold) = hold {
        return Err(AccountGap::Paused(hold.reason.clone()));
    }
    if trust.reviews_as(peer, &account.host, &account.login) {
        return Ok(KnownBy::Proof);
    }
    let owners = records
        .accounts
        .iter()
        .any(|a| a.is(&account.host, &account.login));
    match (records.say_own(trust, peer), owners) {
        (true, true) => Ok(KnownBy::OwnersRecords),
        (true, false) => Err(AccountGap::NotOwnersAccount),
        (false, names_owners) => Err(AccountGap::Unproven { names_owners }),
    }
}

/// SSH signatures (OpenSSH's PROTOCOL.sshsig), with ed25519 keys only.
pub mod sshsig {
    use data_encoding::BASE64;
    use iroh::{EndpointId, SecretKey, Signature};
    use sha2::{Digest, Sha512};

    const MAGIC: &[u8] = b"SSHSIG";
    const KEY_TYPE: &str = "ssh-ed25519";
    const HASH: &str = "sha512";
    const BEGIN: &str = "-----BEGIN SSH SIGNATURE-----";
    const END: &str = "-----END SSH SIGNATURE-----";

    fn put(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(bytes);
    }

    fn key_blob(key: &[u8; 32]) -> Vec<u8> {
        let mut blob = Vec::new();
        put(&mut blob, KEY_TYPE.as_bytes());
        put(&mut blob, key);
        blob
    }

    /// What the key signs: the namespace, the hash algorithm and the message's hash.
    fn signed_data(namespace: &str, message: &[u8]) -> Vec<u8> {
        let mut data = MAGIC.to_vec();
        put(&mut data, namespace.as_bytes());
        put(&mut data, b"");
        put(&mut data, HASH.as_bytes());
        put(&mut data, &Sha512::digest(message));
        data
    }

    /// `message` signed with `key` in `namespace`, armored as `ssh-keygen -Y sign` writes it.
    pub fn sign(key: &SecretKey, namespace: &str, message: &[u8]) -> String {
        let signature = key.sign(&signed_data(namespace, message));
        let mut signature_blob = Vec::new();
        put(&mut signature_blob, KEY_TYPE.as_bytes());
        put(&mut signature_blob, &signature.to_bytes());
        let mut blob = MAGIC.to_vec();
        blob.extend_from_slice(&1u32.to_be_bytes());
        put(&mut blob, &key_blob(key.public().as_bytes()));
        put(&mut blob, namespace.as_bytes());
        put(&mut blob, b"");
        put(&mut blob, HASH.as_bytes());
        put(&mut blob, &signature_blob);
        let encoded = BASE64.encode(&blob);
        let mut armored = format!("{BEGIN}\n");
        for line in encoded.as_bytes().chunks(70) {
            armored.push_str(&String::from_utf8_lossy(line));
            armored.push('\n');
        }
        armored.push_str(END);
        armored.push('\n');
        armored
    }

    /// The public key line of `key` (`ssh-ed25519 AAAA… comment`), as GitHub takes and lists
    /// signing keys.
    pub fn public_key_line(key: &SecretKey, comment: &str) -> String {
        let blob = key_blob(key.public().as_bytes());
        format!("{KEY_TYPE} {} {comment}", BASE64.encode(&blob))
    }

    /// The ed25519 key of a public key line; none for another kind of key.
    pub fn key_of_line(line: &str) -> Option<[u8; 32]> {
        let mut words = line.split_whitespace();
        if words.next()? != KEY_TYPE {
            return None;
        }
        key_of_blob(&BASE64.decode(words.next()?.as_bytes()).ok()?)
    }

    fn key_of_blob(blob: &[u8]) -> Option<[u8; 32]> {
        let mut reader = Reader(blob);
        if reader.string()? != KEY_TYPE.as_bytes() {
            return None;
        }
        let key = reader.string()?.try_into().ok()?;
        reader.0.is_empty().then_some(key)
    }

    struct Reader<'a>(&'a [u8]);

    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }

        fn u32(&mut self) -> Option<u32> {
            Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
        }

        fn string(&mut self) -> Option<&'a [u8]> {
            let n = self.u32()?;
            self.take(usize::try_from(n).ok()?)
        }
    }

    struct Parsed<'a> {
        key: [u8; 32],
        namespace: &'a [u8],
        hash: &'a [u8],
        signature: [u8; 64],
    }

    fn parse(blob: &[u8]) -> Option<Parsed<'_>> {
        let mut reader = Reader(blob);
        if reader.take(MAGIC.len())? != MAGIC || reader.u32()? != 1 {
            return None;
        }
        let key = key_of_blob(reader.string()?)?;
        let namespace = reader.string()?;
        let _reserved = reader.string()?;
        let hash = reader.string()?;
        let mut signature = Reader(reader.string()?);
        if signature.string()? != KEY_TYPE.as_bytes() {
            return None;
        }
        let signature = signature.string()?.try_into().ok()?;
        Some(Parsed {
            key,
            namespace,
            hash,
            signature,
        })
    }

    /// Checks that `armored` signs `message` in `namespace`; returns the public key that
    /// signed it.
    pub fn verify(armored: &str, namespace: &str, message: &[u8]) -> Result<[u8; 32], String> {
        let not_ssh = || "its signature isn't an ed25519 SSH signature".to_owned();
        let body: String = armored
            .trim()
            .strip_prefix(BEGIN)
            .and_then(|rest| rest.strip_suffix(END))
            .ok_or_else(not_ssh)?
            .split_whitespace()
            .collect();
        let blob = BASE64.decode(body.as_bytes()).map_err(|_| not_ssh())?;
        let parsed = parse(&blob).ok_or_else(not_ssh)?;
        if parsed.namespace != namespace.as_bytes() || parsed.hash != HASH.as_bytes() {
            return Err("its signature was made for something else".into());
        }
        EndpointId::from_bytes(&parsed.key)
            .ok()
            .filter(|key| {
                key.verify(
                    &signed_data(namespace, message),
                    &Signature::from_bytes(&parsed.signature),
                )
                .is_ok()
            })
            .ok_or("its signature doesn't match the challenge")?;
        Ok(parsed.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Access;
    use crate::trust::TrustedPeer;

    /// Unix milliseconds of the tests' "now".
    const NOW: u64 = 1_800_000_000_000;

    /// Answers as GitHub would about one account.
    struct FakeGithub {
        status: Result<AccountStatus, String>,
        keys: Vec<String>,
    }

    impl FakeGithub {
        fn active(login: &str, keys: &[&SecretKey]) -> Self {
            Self {
                status: Ok(AccountStatus::Active {
                    login: login.into(),
                }),
                keys: keys
                    .iter()
                    .map(|key| sshsig::public_key_line(key, "laptop"))
                    .collect(),
            }
        }
    }

    #[async_trait]
    impl AccountLookup for FakeGithub {
        async fn status(&self, _: &GithubAccount) -> Result<AccountStatus, String> {
            self.status.clone()
        }

        async fn signing_keys(&self, _: &GithubAccount) -> Result<Vec<String>, String> {
            Ok(self.keys.clone())
        }
    }

    fn account(spec: &str) -> GithubAccount {
        GithubAccount::parse(spec).unwrap()
    }

    /// Peer "ada" on an allowlist, marked as the owner's own or not, for an owner whose
    /// accounts are github.com/octocat and corp.ghe.com/octo-corp.
    fn ada(own: bool) -> (TrustStore, OwnersRecords, EndpointId) {
        let id = SecretKey::generate().public();
        let mut trust = TrustStore::default();
        trust.allow(TrustedPeer {
            name: "ada".into(),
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
            own,
            github: None,
            agents: Vec::new(),
        });
        let records = OwnersRecords {
            accounts: vec![account("octocat"), account("corp.ghe.com/octo-corp")],
            workers: Vec::new(),
        };
        (trust, records, id)
    }

    /// A digital worker the owner runs reviews with the owner's account and no proof, but not
    /// while it is paused for its account, nor once marked as another person's.
    #[test]
    fn an_own_worker_reviews_with_the_owners_account_without_a_proof() {
        let (mut trust, mut records, id) = ada(false);
        records.workers.push(id);
        let known = |trust: &TrustStore| review_account(trust, &records, &id, &account("OctoCat"));
        assert_eq!(known(&trust), Ok(KnownBy::OwnersRecords));

        trust.hold(&id, "GitHub reports it suspended", 1);
        let paused = AccountGap::Paused("GitHub reports it suspended".into());
        assert_eq!(known(&trust), Err(paused));
        trust.release(&id);
        trust.set_other_person(id, true);
        let names_owners = true;
        assert_eq!(known(&trust), Err(AccountGap::Unproven { names_owners }));
    }

    /// So does a peer the owner marked as their own, on each host with the owner's account there.
    /// The account stays unproven for everything else, approvals among it.
    #[test]
    fn a_peer_marked_as_own_reviews_with_the_owners_account_without_a_proof() {
        let (trust, records, id) = ada(true);
        for taken in ["octocat", "corp.ghe.com/octo-corp"] {
            let taken = account(taken);
            assert_eq!(
                review_account(&trust, &records, &id, &taken),
                Ok(KnownBy::OwnersRecords)
            );
            assert!(!trust.reviews_as(&id, &taken.host, &taken.login));
        }
    }

    /// The owner's own peer that signs in with another account proves it first, also when the
    /// owner has an account of that name on another host.
    #[test]
    fn an_own_peer_with_a_foreign_account_has_to_prove_it() {
        let (mut trust, records, id) = ada(true);
        for foreign in ["ada-gh", "octo-corp", "corp.ghe.com/octocat"] {
            assert_eq!(
                review_account(&trust, &records, &id, &account(foreign)),
                Err(AccountGap::NotOwnersAccount),
                "{foreign}"
            );
        }
        trust.prove(&id, &account("ada-gh"), NOW);
        assert_eq!(
            review_account(&trust, &records, &id, &account("ada-gh")),
            Ok(KnownBy::Proof)
        );
    }

    #[test]
    fn another_persons_peer_without_a_proof_cant_review() {
        let (mut trust, records, id) = ada(false);
        let known = |trust: &TrustStore| review_account(trust, &records, &id, &account("ada-gh"));
        let names_owners = false;
        assert_eq!(known(&trust), Err(AccountGap::Unproven { names_owners }));
        trust.prove(&id, &account("ada-gh"), NOW);
        assert_eq!(known(&trust), Ok(KnownBy::Proof));
    }

    /// Naming the owner's account makes no peer the owner's own, nor does proving one of the
    /// owner's accounts vouch for another.
    #[test]
    fn another_persons_peer_that_names_the_owners_account_has_to_prove_it() {
        let (mut trust, records, id) = ada(false);
        let known = |trust: &TrustStore| review_account(trust, &records, &id, &account("octocat"));
        let unproven = Err(AccountGap::Unproven { names_owners: true });
        assert_eq!(known(&trust), unproven);
        trust.prove(&id, &account("corp.ghe.com/octo-corp"), NOW);
        assert_eq!(known(&trust), unproven);
        trust.prove(&id, &account("octocat"), NOW);
        assert_eq!(known(&trust), Ok(KnownBy::Proof));
    }

    fn refused(checked: Checked) -> String {
        match checked {
            Checked::Refused(reason) | Checked::Unregistered(reason) => reason,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_proof_for_the_pair_is_accepted() {
        let key = SecretKey::generate();
        let (carol, boss) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        let nonce = new_nonce();
        assert!(nonce_ok(&nonce));
        let proof = prove(&account("Carol-GH"), &key, carol, boss, &nonce, NOW);
        // It goes from one agent to the other as JSON, with no token in it.
        let proof: AccountProof =
            serde_json::from_str(&serde_json::to_string(&proof).unwrap()).unwrap();
        // The signature signs a text naming both agents and the challenge.
        let text = proof.challenge_text();
        for line in [
            format!("prover: {carol}\n"),
            format!("verifier: {boss}\n"),
            format!("nonce: {nonce}\n"),
        ] {
            assert!(text.contains(&line), "{text}");
        }
        let expected = Expected {
            prover: carol,
            verifier: boss,
            nonce: &nonce,
            now_ms: NOW + PROOF_TTL_MS,
            hosts: &[],
        };
        // Its key is one of the account's signing keys; GitHub spells the login its way.
        let other_key = SecretKey::generate();
        let github = FakeGithub::active("carol-gh", &[&other_key, &key]);
        assert_eq!(
            verify(&proof, &expected, &github).await,
            Checked::Proven(account("carol-gh"))
        );
        // An Enterprise Server account, where this agent's owner has an account too.
        let ghes = prove(
            &account("ghe.acme.example/carol"),
            &key,
            carol,
            boss,
            &nonce,
            NOW,
        );
        let hosts = ["ghe.acme.example".to_owned()];
        let at_ghes = Expected {
            hosts: &hosts,
            ..expected
        };
        let github = FakeGithub::active("carol", &[&key]);
        assert_eq!(
            verify(&ghes, &at_ghes, &github).await,
            Checked::Proven(account("ghe.acme.example/carol"))
        );
    }

    #[tokio::test]
    async fn a_proof_for_another_endpoint_an_expired_one_or_one_not_made_by_the_account_is_refused()
    {
        let carols = account("carol-gh");
        let key = SecretKey::generate();
        let [carol, boss, mallory] = [(); 3].map(|()| SecretKey::generate().public());
        let nonce = new_nonce();
        let github = FakeGithub::active("carol-gh", &[&key]);
        let expected = Expected {
            prover: carol,
            verifier: boss,
            nonce: &nonce,
            now_ms: NOW,
            hosts: &[],
        };
        let refusal = |proof: AccountProof| {
            let (expected, github) = (&expected, &github);
            async move { refused(verify(&proof, expected, github).await) }
        };
        // Made for another agent, and shown to this one; or made by another agent.
        let pair = "it was made for another pair of agents";
        assert_eq!(
            refusal(prove(&carols, &key, carol, mallory, &nonce, NOW)).await,
            pair
        );
        assert_eq!(
            refusal(prove(&carols, &key, mallory, boss, &nonce, NOW)).await,
            pair
        );
        // Renaming the agents it was made for breaks its signature.
        let mut renamed = prove(&carols, &key, carol, mallory, &nonce, NOW);
        renamed.verifier = boss;
        let mismatch = "its signature doesn't match the challenge";
        assert_eq!(refusal(renamed).await, mismatch);
        // An answer to another challenge.
        assert_eq!(
            refusal(prove(&carols, &key, carol, boss, &new_nonce(), NOW)).await,
            "it doesn't answer this agent's challenge"
        );
        // Expired, or dated ahead of this agent's clock by more than clocks differ.
        let old = NOW - PROOF_TTL_MS - 1;
        assert_eq!(
            refusal(prove(&carols, &key, carol, boss, &nonce, old)).await,
            "it has expired"
        );
        let ahead = NOW + CLOCK_SKEW_MS + 1;
        assert_eq!(
            refusal(prove(&carols, &key, carol, boss, &nonce, ahead)).await,
            "it is dated in the future"
        );
        // Not made by the account: signed with a key that isn't one of its signing keys.
        let not_carols = SecretKey::generate();
        assert_eq!(
            refusal(prove(&carols, &not_carols, carol, boss, &nonce, NOW)).await,
            "the key that signed it isn't one of github.com/carol-gh's SSH signing keys on GitHub"
        );
        // Claiming another account with carol's signature, or no SSH signature at all.
        let mut claimed = prove(&carols, &key, carol, boss, &nonce, NOW);
        claimed.login = "dave".into();
        assert_eq!(refusal(claimed).await, mismatch);
        let mut unsigned = prove(&carols, &key, carol, boss, &nonce, NOW);
        unsigned.signature = "trust me".into();
        assert_eq!(
            refusal(unsigned).await,
            "its signature isn't an ed25519 SSH signature"
        );
        // A signature made for something else, such as a commit, doesn't count either.
        let mut commit = prove(&carols, &key, carol, boss, &nonce, NOW);
        commit.signature = sshsig::sign(&key, "git", commit.challenge_text().as_bytes());
        assert_eq!(
            refusal(commit).await,
            "its signature was made for something else"
        );
        // A server this agent doesn't ask about accounts: a peer can't make it call one.
        let elsewhere = prove(
            &account("intranet.example/carol"),
            &key,
            carol,
            boss,
            &nonce,
            NOW,
        );
        assert!(
            refusal(elsewhere)
                .await
                .starts_with("intranet.example isn't github.com, a GHE.com host"),
        );
    }

    #[tokio::test]
    async fn an_account_github_no_longer_finds_or_reports_suspended_is_refused() {
        let carols = account("carol-gh");
        let key = SecretKey::generate();
        let (carol, boss) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        let nonce = new_nonce();
        let proof = prove(&carols, &key, carol, boss, &nonce, NOW);
        let expected = Expected {
            prover: carol,
            verifier: boss,
            nonce: &nonce,
            now_ms: NOW,
            hosts: &[],
        };
        let answering = |status| FakeGithub {
            status,
            keys: vec![sshsig::public_key_line(&key, "laptop")],
        };
        let suspended = answering(Ok(AccountStatus::Suspended));
        assert_eq!(
            refused(verify(&proof, &expected, &suspended).await),
            "GitHub reports github.com/carol-gh suspended"
        );
        let missing = answering(Ok(AccountStatus::Missing));
        assert_eq!(
            refused(verify(&proof, &expected, &missing).await),
            "GitHub no longer finds github.com/carol-gh"
        );
        // GitHub couldn't be asked: nothing is decided.
        let down = answering(Err("couldn't ask github.com: timed out".into()));
        assert_eq!(
            verify(&proof, &expected, &down).await,
            Checked::Unknown("couldn't ask github.com: timed out".into())
        );
        // How GitHub's answers read.
        let suspended_at = r#"{"login":"Carol-GH","suspended_at":"2026-01-02T03:04:05Z"}"#;
        assert_eq!(
            status_of(&carols, 200, suspended_at, true),
            Ok(AccountStatus::Suspended)
        );
        assert_eq!(
            status_of(
                &carols,
                200,
                r#"{"login":"Carol-GH","suspended_at":null}"#,
                false
            ),
            Ok(AccountStatus::Active {
                login: "Carol-GH".into()
            })
        );
        assert_eq!(
            status_of(&carols, 404, "", false),
            Ok(AccountStatus::Missing)
        );
        // An Enterprise Server may hide accounts from agents that don't sign in to it.
        let ghes = account("ghe.acme.example/carol");
        assert!(status_of(&ghes, 404, "", false).is_err());
        assert_eq!(status_of(&ghes, 404, "", true), Ok(AccountStatus::Missing));
        assert!(status_of(&carols, 500, "", true).is_err());
    }

    #[test]
    fn signatures_are_ssh_signatures_as_ssh_keygen_makes_them() {
        // Made with: ssh-keygen -Y sign -f key -n proofkin-peer-account, of MESSAGE.
        const PUBLIC_KEY: &str = "ssh-ed25519 \
             AAAAC3NzaC1lZDI1NTE5AAAAII7XeXFgKDk4mCqCSRWyj8eaZpnEaji+gPqbCOlG14q2 test";
        const SIGNATURE: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAgjtd5cWAoOTiYKoJJFbKPx5pmmc
RqOL6A+psI6UbXirYAAAAVcHJvb2ZraW4tcGVlci1hY2NvdW50AAAAAAAAAAZzaGE1MTIA
AABTAAAAC3NzaC1lZDI1NTE5AAAAQA80L90cGyG/YHoDi34uOV+qYz9szcWpQ1WWokqkES
gO0mr3SPImXuOsduvDyzVewLSzoy3jpHtAOSa0kdELbg4=
-----END SSH SIGNATURE-----
";
        const MESSAGE: &[u8] = b"proofkin peer account proof v1\n";
        let key = sshsig::key_of_line(PUBLIC_KEY).unwrap();
        assert_eq!(sshsig::verify(SIGNATURE, NAMESPACE, MESSAGE), Ok(key));
        assert!(sshsig::verify(SIGNATURE, NAMESPACE, b"something else\n").is_err());
        assert!(sshsig::verify(SIGNATURE, "git", MESSAGE).is_err());
        // What this crate signs reads the same way, with its key as GitHub lists it.
        let mine = SecretKey::generate();
        let line = sshsig::public_key_line(&mine, "proofkin");
        assert!(
            line.starts_with("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI"),
            "{line}"
        );
        let signed = sshsig::sign(&mine, NAMESPACE, MESSAGE);
        assert!(signed.lines().all(|l| l.len() <= 70), "{signed}");
        assert_eq!(
            sshsig::verify(&signed, NAMESPACE, MESSAGE),
            Ok(sshsig::key_of_line(&line).unwrap())
        );
    }
}
