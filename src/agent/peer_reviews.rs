//! Pull request reviews between peers (#1127): what this agent tells each peer it reviews
//! for it, the reviews peers ask of it, and those it asks of peers. See
//! [`crate::pulls::peer_review`].

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{Agent, Event, Inner};
use crate::account_proof::{AccountGap, KnownBy, OwnersRecords, review_account};
use crate::audit::PeerReviewRecord;
use crate::github::Repo;
use crate::protocol::Message;
use crate::pulls::peer_approve::ApproveMode;
use crate::pulls::peer_review::{
    REVIEW_WAIT, ReviewAnswer, ReviewAsk, ReviewOutcome, ReviewerInfo, now_ms,
};
use crate::trust::{GithubAccount, TrustStore};
use crate::work_guard::{WORK_REPOS_STAY, WorkAccounts, not_managed};

/// What to do once a reviewer takes a request (#4770).
pub(crate) type OnTaken = Box<dyn FnOnce() + Send>;

/// How often a request that waits for its answer looks whether its peer connected again.
const LINK_LOOK: Duration = Duration::from_secs(1);

/// A review asked of `peer`, waiting for its answer.
pub(super) struct ReviewWait {
    pub peer: EndpointId,
    pub reply: oneshot::Sender<ReviewAnswer>,
    /// None once the peer said that it took the request.
    pub taken: Option<OnTaken>,
}

/// What a review this agent runs for a peer reviews: the peer that asks, the pull request
/// (`host/owner/repo` in lower case, and its number) and its head.
pub(super) type ReviewKey = (EndpointId, String, u64, String);

/// A review this agent runs, or posted, for a peer (see [`Inner::review_for`]).
pub(super) enum Reviewed {
    /// Running: the asks for the same review that wait for its answer too.
    Running(Vec<oneshot::Sender<ReviewAnswer>>),
    /// Posted, when, with its answer.
    Posted(tokio::time::Instant, Box<ReviewAnswer>),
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
                Reviewed::Posted(tokio::time::Instant::now(), Box::new(answer.clone())),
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

/// A peer that can review a repository's pull requests for this agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanReview {
    /// What it offers, without approvals when its account is only taken as the owner's.
    pub offer: ReviewerInfo,
    /// How its GitHub account is known; none: this agent checks no peer's account.
    pub known_by: Option<KnownBy>,
}

/// Why a peer can't review a repository's pull requests for this agent, in words for its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CantReview {
    /// What it offers, if it does.
    pub offer: Option<Box<ReviewerInfo>>,
    pub reason: String,
    /// What to do so that it can.
    pub step: String,
}

impl CantReview {
    /// Why, and what to do, in one sentence.
    pub fn sentence(&self) -> String {
        format!("{}; {}", self.reason, self.step)
    }
}

/// Whether the sender uses a review the receiver offers it (#4770), as the receiver may read
/// it: of its own offer only, never which accounts the sender's owner has, or of other peers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewStanding {
    pub host: String,
    /// `owner/repo`.
    pub repo: String,
    /// The GitHub login it is offered as.
    pub login: String,
    pub usable: bool,
    /// Why it isn't used, and the step to take (empty: it is).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub missing: String,
}

impl ReviewStanding {
    /// As received from a peer: plain, bounded words, or none.
    fn cleaned(mut self) -> Option<Self> {
        let plain = |text: &str| {
            !text.is_empty() && text.len() <= 253 && !text.chars().any(char::is_control)
        };
        if !plain(&self.host) || !plain(&self.repo) || !plain(&self.login) {
            return None;
        }
        self.missing = if self.usable {
            String::new()
        } else {
            let words = self.missing.chars();
            words
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(600)
                .collect()
        };
        Some(self)
    }
}

/// What a peer said of the reviews this agent offers it (`proofkin share reviews`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OfferReply {
    Usable,
    /// It can't use them, and what it says is missing.
    Missing {
        missing: String,
    },
    NotConnected,
    /// This agent offers it none now.
    NotOffered,
    /// It is connected and didn't say, as an earlier release (`version`) doesn't.
    Silent {
        version: Option<String>,
    },
}

impl OfferReply {
    /// In words, of the peer named `name`.
    pub fn in_words(&self, name: &str) -> String {
        match self {
            Self::Usable => format!("{name} can use these reviews."),
            Self::Missing { missing } if missing.trim().is_empty() => {
                format!("{name} can't use these reviews yet, and didn't say why.")
            }
            Self::Missing { missing } => {
                format!("{name} can't use these reviews yet. It says: {missing}")
            }
            Self::NotConnected => format!(
                "{name} isn't connected, so it hasn't said whether it can use these reviews. Run \
                 this again once it is."
            ),
            Self::NotOffered => format!(
                "{name} isn't offered these reviews now: check that the folder is linked to a \
                 repository on the GitHub host this profile signs in to, and that {name} isn't \
                 paused."
            ),
            Self::Silent { version } => format!(
                "{name} is connected, but didn't say whether it can use these reviews: an earlier \
                 release doesn't{}.",
                version
                    .as_deref()
                    .map(|v| format!(" (it runs Proofkin {v})"))
                    .unwrap_or_default()
            ),
        }
    }
}

/// What this agent makes of each review its connected peers offer it, when it was asked (see
/// [`Agent::judged_offers`]).
#[derive(Debug, Clone, Default)]
pub struct JudgedOffers {
    /// This agent's name, as its peers' commands name it.
    here: String,
    peers: Vec<JudgedPeer>,
}

#[derive(Debug, Clone)]
struct JudgedPeer {
    id: EndpointId,
    name: String,
    offers: Vec<Result<CanReview, CantReview>>,
}

impl JudgedPeer {
    /// Its offers to review `host`/`slug`'s pull requests, as judged.
    fn at<'a>(
        &'a self,
        host: &'a str,
        slug: &'a str,
    ) -> impl Iterator<Item = &'a Result<CanReview, CantReview>> {
        self.offers.iter().filter(move |judged| {
            let offer = match judged {
                Ok(can) => Some(&can.offer),
                Err(cant) => cant.offer.as_deref(),
            };
            offer.is_some_and(|offer| offer.covers(host, slug))
        })
    }
}

impl JudgedOffers {
    /// What `rules` say of each offer of the peers `connected`, for the agent named `here`.
    fn judge(
        here: &str,
        connected: Vec<(EndpointId, String, Vec<ReviewerInfo>)>,
        rules: impl FnOnce() -> ReviewRules,
    ) -> Self {
        // The rules read the profile's files: only when there is an offer to judge.
        let rules = connected
            .iter()
            .any(|(.., offers)| !offers.is_empty())
            .then(rules);
        let peers = connected
            .into_iter()
            .map(|(id, name, offers)| {
                let offers = match &rules {
                    Some(rules) => offers
                        .into_iter()
                        .map(|offer| rules.judge(&id, &name, offer))
                        .collect(),
                    None => Vec::new(),
                };
                JudgedPeer { id, name, offers }
            })
            .collect();
        Self {
            here: here.to_owned(),
            peers,
        }
    }

    pub fn connected(&self, peer: &EndpointId) -> bool {
        self.peers.iter().any(|p| p.id == *peer)
    }

    /// Each review `peer` offers, as judged.
    pub fn of(&self, peer: &EndpointId) -> &[Result<CanReview, CantReview>] {
        let found = self.peers.iter().find(|p| p.id == *peer);
        found.map_or(&[], |p| p.offers.as_slice())
    }

    /// The peers that offer to review `host`/`slug`'s pull requests, by name, each as judged.
    pub fn at(&self, host: &str, slug: &str) -> Vec<(&str, Result<CanReview, CantReview>)> {
        self.peers
            .iter()
            .filter(|p| p.at(host, slug).next().is_some())
            .map(|p| {
                let name = p.name.as_str();
                (name, self.can_review(&p.id, name, host, slug))
            })
            .collect()
    }

    /// [`Agent::can_review`], of `peer`, which is named `name` when it isn't connected.
    pub fn can_review(
        &self,
        peer: &EndpointId,
        name: &str,
        host: &str,
        slug: &str,
    ) -> Result<CanReview, CantReview> {
        let Some(found) = self.peers.iter().find(|p| p.id == *peer) else {
            return Err(CantReview {
                offer: None,
                reason: format!("{name} isn't connected"),
                step: format!("start {name}'s agent, so that it connects"),
            });
        };
        let mut refused = None;
        for judged in found.at(host, slug) {
            match judged {
                Ok(can) => return Ok(can.clone()),
                Err(cant) => refused = refused.or(Some(cant)),
            }
        }
        let name = &found.name;
        Err(refused.cloned().unwrap_or_else(|| CantReview {
            offer: None,
            reason: format!("{name} doesn't offer to review {host}/{slug}'s pull requests"),
            step: format!(
                "on {name}'s machine, with its agent signed in to GitHub on {host}, run for its \
                 profile: proofkin share reviews {slug} on --for {}",
                self.here
            ),
        }))
    }

    /// The peers with a review this agent can use: id, name and those reviews.
    pub fn usable(&self) -> Vec<(EndpointId, String, Vec<ReviewerInfo>)> {
        self.peers
            .iter()
            .filter_map(|p| {
                let usable = p.offers.iter().flatten();
                let infos: Vec<ReviewerInfo> = usable.map(|can| can.offer.clone()).collect();
                (!infos.is_empty()).then(|| (p.id, p.name.clone(), infos))
            })
            .collect()
    }

    /// The `offers` of connected peers, as an agent named `here` that checks its peers'
    /// accounts judges them.
    #[cfg(test)]
    pub(crate) fn for_test(
        here: &str,
        trust: &TrustStore,
        records: OwnersRecords,
        offers: Vec<(EndpointId, String, Vec<ReviewerInfo>)>,
    ) -> Self {
        Self::judge(here, offers, || ReviewRules {
            trust: trust.clone(),
            records: Some(records),
            reach: None,
            profile: String::new(),
        })
    }
}

/// Why this agent doesn't use a peer's offer to review.
enum Gap {
    Account(AccountGap),
    /// This agent has no account on the repository's host to ask with (#4424).
    NotSignedIn,
    /// The repository is a work one, and the peer's machine, as this says, isn't company-managed
    /// (#2311).
    Machine(&'static str),
}

/// An offer to review that this agent doesn't use, and why.
struct Refused {
    offer: ReviewerInfo,
    account: GithubAccount,
    gap: Gap,
}

/// What this agent decides by which of its peers' offers to review it uses.
struct ReviewRules {
    trust: TrustStore,
    /// None: this agent checks no peer's account, and takes each as the peer says it.
    records: Option<OwnersRecords>,
    /// The accounts its owner reaches repositories with. None: only the peer's account counts.
    reach: Option<WorkAccounts>,
    /// ` --profile NAME`, for the commands to run here.
    profile: String,
}

impl ReviewRules {
    /// Whether `peer` can review as it offers: the one rule, which [`Self::judge`] and
    /// [`Self::answer`] put in words for this agent's owner and for the peer.
    fn check(&self, peer: &EndpointId, offer: ReviewerInfo) -> Result<CanReview, Box<Refused>> {
        match self.kept_off(peer, &offer) {
            Some(gap) => Err(Self::refused(offer, gap)),
            None => self.check_account(peer, offer),
        }
    }

    /// Why this agent asks `peer` for no review of the repository it offers, whatever account it
    /// has there: a pull request's card says so too (see [`crate::plan`]).
    fn kept_off(&self, peer: &EndpointId, offer: &ReviewerInfo) -> Option<Gap> {
        let reach = self.reach.as_ref()?;
        if !reach.reaches(&offer.host, &offer.repo) {
            return Some(Gap::NotSignedIn);
        }
        let machine = not_managed(self.trust.management_by_id(peer))?;
        reach.reason(&offer.host, &offer.repo)?;
        Some(Gap::Machine(machine))
    }

    /// Whether `peer`'s account lets it review as it offers.
    fn check_account(
        &self,
        peer: &EndpointId,
        mut offer: ReviewerInfo,
    ) -> Result<CanReview, Box<Refused>> {
        let known = match &self.records {
            Some(records) => {
                let account = Self::account_of(&offer);
                review_account(&self.trust, records, peer, &account).map(Some)
            }
            None => match self.trust.hold_of(peer) {
                Some(hold) => Err(AccountGap::Paused(hold.reason.clone())),
                None => Ok(None),
            },
        };
        match known {
            Ok(known_by) => {
                if known_by == Some(KnownBy::OwnersRecords) {
                    offer.approve = None;
                    offer.comment_only = false;
                }
                Ok(CanReview { offer, known_by })
            }
            Err(gap) => Err(Self::refused(offer, Gap::Account(gap))),
        }
    }

    fn account_of(offer: &ReviewerInfo) -> GithubAccount {
        GithubAccount {
            host: offer.host.clone(),
            login: offer.login.clone(),
        }
    }

    fn refused(offer: ReviewerInfo, gap: Gap) -> Box<Refused> {
        Box::new(Refused {
            account: Self::account_of(&offer),
            offer,
            gap,
        })
    }

    /// Whether `peer`, named `name`, can review as it offers, for this agent's owner.
    fn judge(
        &self,
        peer: &EndpointId,
        name: &str,
        offer: ReviewerInfo,
    ) -> Result<CanReview, CantReview> {
        self.check(peer, offer).map_err(|refused| {
            let Refused {
                offer,
                account,
                gap,
            } = *refused;
            let (reason, step) = match gap {
                Gap::Account(gap) => self.explain(peer, name, &account, gap),
                Gap::NotSignedIn => (
                    format!("the boss isn't signed in to GitHub on {}", offer.host),
                    format!(
                        "connect {}/{} with an account there, or run: proofkin github login \
                         --gh-user <login> --host {}{}",
                        offer.host, offer.repo, offer.host, self.profile
                    ),
                ),
                Gap::Machine(machine) => (
                    format!("{name} is {machine}; {WORK_REPOS_STAY}"),
                    format!(
                        "if {name}'s machine is company-managed, run there for its profile: \
                         proofkin agent device managed; then start its agent again"
                    ),
                ),
            };
            CantReview {
                offer: Some(Box::new(offer)),
                reason,
                step,
            }
        })
    }

    /// Whether `peer` can review as it offers, for `peer` itself. Unlike [`Self::explain`], it
    /// says the same whether or not the account is one of the owner's, and whether or not the
    /// peer is marked as their own. What this agent's own accounts keep off is said only to the
    /// owner's own peers: another person's could learn from it which hosts and work repositories
    /// the owner has.
    fn answer(&self, peer: &EndpointId, offer: ReviewerInfo) -> ReviewStanding {
        let (host, repo, login) = (offer.host.clone(), offer.repo.clone(), offer.login.clone());
        let own = |records: &OwnersRecords| records.say_own(&self.trust, peer);
        let checked = if self.records.as_ref().is_some_and(own) {
            self.check(peer, offer)
        } else {
            self.check_account(peer, offer)
        };
        let missing = match checked {
            Ok(_) => String::new(),
            Err(refused) => match &refused.gap {
                Gap::Account(AccountGap::Paused(why)) => format!(
                    "you are paused until you prove your GitHub account again: {why}; once the \
                     account is in order, ask this agent's owner to run proofkin peers verify for \
                     you"
                ),
                Gap::Account(AccountGap::NotOwnersAccount | AccountGap::Unproven { .. }) => {
                    format!(
                        "you haven't proven that you sign in to GitHub as {}; run for your \
                         profile: proofkin github signing-key --add; then ask this agent's owner \
                         to run proofkin peers verify for you",
                        refused.account
                    )
                }
                Gap::NotSignedIn => format!(
                    "this agent isn't signed in to GitHub on {host}, so it asks for no review \
                     there; connect {host}/{repo} with an account there, or sign this agent in \
                     there"
                ),
                Gap::Machine(machine) => format!(
                    "your machine is {machine}; {WORK_REPOS_STAY}; if it is company-managed, run \
                     for your profile: proofkin agent device managed; then start your agent again"
                ),
            },
        };
        ReviewStanding {
            host,
            repo,
            login,
            usable: missing.is_empty(),
            missing,
        }
    }

    /// `gap` in words: why, and the step that is missing.
    fn explain(
        &self,
        peer: &EndpointId,
        name: &str,
        account: &GithubAccount,
        gap: AccountGap,
    ) -> (String, String) {
        let here = &self.profile;
        let verify = format!("proofkin peers verify {name}{here}");
        let prove = format!(
            "on {name}'s machine, run for its profile: proofkin github signing-key --add; then \
             here: {verify}"
        );
        match gap {
            AccountGap::Paused(why) => (
                format!("{name} is paused until it proves its GitHub account again: {why}"),
                format!("once its account is in order, run: {verify}"),
            ),
            AccountGap::NotOwnersAccount => (
                format!(
                    "{name} is your own, but it signs in as {account}, which isn't one of your \
                     GitHub accounts, and it hasn't proven it"
                ),
                format!(
                    "if {account} is yours, run: proofkin peers mine --add {account}{here}; if \
                     not, {prove}"
                ),
            ),
            AccountGap::Unproven {
                names_owners: false,
            } => (
                format!("{name} hasn't proven it signs in to GitHub as {account}"),
                prove,
            ),
            AccountGap::Unproven { names_owners: true } => {
                let reason = format!(
                    "{name} says it signs in as {account}, one of your GitHub accounts, but it \
                     isn't marked as your own and hasn't proven it"
                );
                // Its owner already said whose a peer marked as another person's is.
                let others = self
                    .trust
                    .get(peer)
                    .is_some_and(|entry| self.trust.is_other_person(&entry.id));
                let step = if others {
                    prove
                } else {
                    format!(
                        "if {name} is yours, run: proofkin peers own {name} on{here}; if not, \
                         {prove}"
                    )
                };
                (reason, step)
            }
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

/// What a peer says of this agent's offers, without what isn't plain, bounded words.
pub(super) fn clean_standings(standings: Vec<ReviewStanding>) -> Vec<ReviewStanding> {
    let cleaned = standings.into_iter().filter_map(ReviewStanding::cleaned);
    cleaned.take(100).collect()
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

    /// What decides which peers can review for this agent, as its records are now.
    fn review_rules(&self) -> ReviewRules {
        let live = self.trust.lock().unwrap().clone();
        let profile = self.accounts.as_ref().and_then(|a| a.profile.as_ref());
        let profile = profile.map_or_else(String::new, |p| format!(" --profile {}", p.name));
        if self.account_lookup().is_none() {
            return ReviewRules {
                trust: live,
                records: None,
                reach: None,
                profile,
            };
        }
        let trust = self.trust_now(&live);
        ReviewRules {
            records: Some(self.owners_records(&trust)),
            reach: self.key_profile.as_ref().map(WorkAccounts::or_strict),
            trust,
            profile,
        }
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

    /// Tells `peer` whether this agent uses each review it offers, or what is missing. A peer
    /// that offers none is told nothing.
    pub(super) fn answer_reviews(&self, peer: &EndpointId) {
        let offers = match self.peers.lock().unwrap().get(peer) {
            Some(handle) if !handle.reviews.is_empty() => handle.reviews.clone(),
            _ => return,
        };
        let rules = self.review_rules();
        let standings = offers.into_iter().map(|o| rules.answer(peer, o)).collect();
        if let Some(handle) = self.peers.lock().unwrap().get(peer) {
            let _ = handle.tx.send(Message::ReviewStandings { standings });
        }
    }

    /// The reviews this agent offers `peer` of `repo`, a shared folder or `owner/repo` as
    /// `proofkin share reviews` names it.
    fn offered_as(&self, peer: &EndpointId, repo: &str) -> Option<ReviewerInfo> {
        let (host, login) = self.reviewer.as_ref()?.account()?;
        if self.account_hold(peer).is_some() {
            return None;
        }
        let name = self.peer_name(peer)?;
        let mut shares = self.shares.lock().unwrap().clone();
        shares.reviews.retain(|o| o.repo.eq_ignore_ascii_case(repo));
        let account = Some((host.as_str(), login.as_str()));
        shares
            .reviews_for(&name, &self.linked_repos(), account)
            .pop()
    }

    /// What the peer named `peer` said of the reviews of `repo` this agent offers it; none when
    /// it hasn't yet.
    fn offer_reply(&self, peer: &str, repo: &str) -> Option<OfferReply> {
        let id = self.trust.lock().unwrap().get_by_name(peer).map(|p| p.id);
        let Some(id) = id.filter(|id| self.peers.lock().unwrap().contains_key(id)) else {
            return Some(OfferReply::NotConnected);
        };
        let Some(offer) = self.offered_as(&id, repo) else {
            return Some(OfferReply::NotOffered);
        };
        let peers = self.peers.lock().unwrap();
        let said = peers.get(&id)?.review_standings.as_ref()?;
        let said = said.iter().find(|s| {
            offer.covers(&s.host, &s.repo) && s.login.eq_ignore_ascii_case(&offer.login)
        })?;
        Some(if said.usable {
            OfferReply::Usable
        } else {
            OfferReply::Missing {
                missing: said.missing.clone(),
            }
        })
    }

    /// Reviews `ask`'s pull request for `peer`, if this agent's owner opted in for it: the
    /// answer to send back. The feed and the audit log record it. The same head asked for again
    /// by `peer`, as by a boss back from a restart that lost the answer (#1800), gets the
    /// review this agent runs or posted for it, not a second one: while it is kept, as long as
    /// a plan step's result (see [`super::AgentConfig::step_retention`]). One that failed or
    /// was refused is tried again. `taken` is called once a review for it runs.
    pub(super) async fn review_for(
        self: Arc<Self>,
        peer: EndpointId,
        ask: ReviewAsk,
        taken: OnTaken,
    ) -> ReviewAnswer {
        let Some(head) = ask.head.clone() else {
            return self.clone().review_now(peer, ask, taken).await;
        };
        let pull = format!("{}/{}", ask.host, ask.repo).to_ascii_lowercase();
        let key = (peer, pull, ask.number, head);
        let asks_copilot = (self.reviews_for(&peer).iter())
            .any(|offer| offer.covers(&ask.host, &ask.repo) && offer.asks_copilot());
        let joined = {
            let mut reviewed = self.reviewed.lock().unwrap();
            reviewed.retain(|_, review| match review {
                Reviewed::Running(_) => true,
                Reviewed::Posted(at, _) => at.elapsed() < self.step_retention,
            });
            // One that only asked Copilot is no review once this agent reviews itself.
            if let Some(Reviewed::Posted(_, answer)) = reviewed.get(&key)
                && answer.outcome == ReviewOutcome::CopilotRequested
                && !asks_copilot
            {
                reviewed.remove(&key);
            }
            match reviewed.get_mut(&key) {
                Some(Reviewed::Posted(_, answer)) => return (**answer).clone(),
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
            taken();
            return answer.await.unwrap_or_else(|_| {
                ReviewAnswer::refused("the review it joined stopped before it ended")
            });
        }
        let running = Running {
            inner: &self,
            key: Some(key),
        };
        let answer = self.clone().review_now(peer, ask, taken).await;
        running.end(&answer);
        answer
    }

    /// [`Inner::review_for`], a new review.
    async fn review_now(
        self: Arc<Self>,
        peer: EndpointId,
        ask: ReviewAsk,
        taken: OnTaken,
    ) -> ReviewAnswer {
        let name = self.peer_name(&peer);
        let requester = name.clone().unwrap_or_else(|| peer.fmt_short().to_string());
        let checked = match self.account_hold(&peer) {
            Some(why) => Err(why),
            None => self.review_checked(name, peer, &ask, taken).await,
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
        taken: OnTaken,
    ) -> Result<ReviewAnswer, String> {
        // A review needs a checkout in the work folder (#5056).
        if name.is_some() {
            let there = self.refuse_without_drive().await;
            there.map_err(|missing| missing.to_string())?;
        }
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
        taken();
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
    /// `timeout` for its answer. `taken` is called once it says that it takes the request.
    ///
    /// An answer on a connection that dropped is lost, so a peer that connects again meanwhile
    /// is asked for the same head again: it gives the review it posted, or joins the one it
    /// runs (see [`Inner::review_for`]).
    pub(crate) async fn request_review(
        &self,
        peer: EndpointId,
        ask: ReviewAsk,
        timeout: Duration,
        taken: OnTaken,
    ) -> Result<ReviewAnswer> {
        let link = || {
            let peers = self.inner.peers.lock().unwrap();
            peers.get(&peer).map(|h| (h.conn_id, h.tx.clone()))
        };
        let (mut asked_on, tx) =
            link().ok_or_else(|| anyhow!("{} isn't connected", peer.fmt_short()))?;
        let request_id = self.new_task_id();
        let (reply, mut answer) = oneshot::channel();
        self.inner.review_waits.lock().unwrap().insert(
            request_id,
            ReviewWait {
                peer,
                reply,
                taken: Some(taken),
            },
        );
        let request = || Message::ReviewRequest {
            request_id,
            ask: Box::new(ask.clone()),
        };
        let sent = tx.send(request()).is_ok();
        // Without a head, it would review the pull request a second time.
        let asks_again = ask.head.is_some();
        let answered = async {
            if !sent && !asks_again {
                return None;
            }
            loop {
                tokio::select! {
                    answer = &mut answer => return answer.ok(),
                    () = tokio::time::sleep(LINK_LOOK) => {}
                }
                if asks_again
                    && let Some((now, tx)) = link()
                    && now != asked_on
                    && self.can_review(&peer, &ask.host, &ask.repo).is_ok()
                {
                    asked_on = now;
                    let _ = tx.send(request());
                }
            }
        };
        let answered = tokio::time::timeout(timeout, answered).await;
        self.inner.review_waits.lock().unwrap().remove(&request_id);
        match answered {
            Ok(Some(answer)) => Ok(answer),
            _ => Err(anyhow!(
                "no review came from {} in {} min",
                peer.fmt_short(),
                timeout.as_secs() / 60
            )),
        }
    }

    /// Whether `peer` is connected now.
    pub(crate) fn reaches(&self, peer: &EndpointId) -> bool {
        self.inner.peers.lock().unwrap().contains_key(peer)
    }

    /// The connected peers that review pull requests for this agent: id, name and what each
    /// reviews, of the repositories [`Agent::can_review`] says it can. Where this agent checks
    /// peers' accounts, only one that proved its account approves (#1204).
    pub fn review_peers(&self) -> Vec<(EndpointId, String, Vec<ReviewerInfo>)> {
        self.judged_offers().usable()
    }

    /// What this agent makes now of each review its connected peers offer it, all judged at
    /// once: it reads the records it judges them by from the profile's files.
    pub fn judged_offers(&self) -> JudgedOffers {
        let connected = self
            .inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, handle)| (*id, handle.name.clone(), handle.reviews.clone()))
            .collect();
        JudgedOffers::judge(&self.inner.name, connected, || self.inner.review_rules())
    }

    /// Whether `peer` can review `host`/`slug`'s pull requests for this agent, or why not and
    /// the step that is missing. A peer paused until it proves its GitHub account again reviews
    /// nothing. Where this agent checks peers' accounts, a peer reviews only as an account it
    /// proved or, for one of the owner's own, as one of the owner's (see [`review_account`]), only
    /// where this agent has an account to ask with, and a work repository's only on a
    /// company-managed machine (#2311).
    pub fn can_review(
        &self,
        peer: &EndpointId,
        host: &str,
        slug: &str,
    ) -> Result<CanReview, CantReview> {
        let name = self.inner.peer_name(peer);
        let name = name.unwrap_or_else(|| peer.fmt_short().to_string());
        self.judged_offers().can_review(peer, &name, host, slug)
    }

    /// Forgets what the peers `names` said of this agent's reviews, so that
    /// [`Agent::offer_replies`] waits for what they say next.
    pub(super) fn forget_standings(&self, names: &[String]) {
        for handle in self.inner.peers.lock().unwrap().values_mut() {
            if names.contains(&handle.name) {
                handle.review_standings = None;
            }
        }
    }

    /// What each of the peers `names` says of the reviews of `repo` this agent offers it,
    /// waiting up to `wait` for those that are connected.
    pub(super) async fn offer_replies(
        &self,
        repo: &str,
        names: &[String],
        wait: Duration,
    ) -> Vec<(String, OfferReply)> {
        let until = tokio::time::Instant::now() + wait;
        loop {
            let late = tokio::time::Instant::now() >= until;
            let replies: Option<Vec<(String, OfferReply)>> = names
                .iter()
                .map(|name| {
                    let reply = self.inner.offer_reply(name, repo);
                    let reply = reply.or_else(|| {
                        late.then(|| OfferReply::Silent {
                            version: self.version_of(name),
                        })
                    })?;
                    Some((name.clone(), reply))
                })
                .collect();
            if let Some(replies) = replies {
                return replies;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The release the connected peer named `name` runs, if it said so.
    fn version_of(&self, name: &str) -> Option<String> {
        let peers = self.inner.peers.lock().unwrap();
        peers.values().find(|h| h.name == name)?.version.clone()
    }

    /// What each connected peer says it reviews for this agent, also one that hasn't proven its
    /// account or is paused: only to say why no peer is asked (#4424), as an agent without an
    /// account on a host can't check its peers' there. Whom to ask is [`Agent::review_peers`],
    /// and why one can't review is [`Agent::can_review`].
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
    use crate::account_proof::{AccountChecks, AccountLookup, AccountStatus};
    use crate::agent::{AgentConfig, Network};
    use crate::llm::Access;
    use crate::pulls::peer_approve::ApprovePolicy;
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
            since: None,
            paths: Vec::new(),
            owners: Vec::new(),
            evidence: None,
            deadline_ms: now_ms() + 600_000,
            round,
        }
    }

    /// GitHub, for a boss that checks its peers' accounts: none of them proves one here.
    struct NoOne;

    #[async_trait]
    impl AccountLookup for NoOne {
        async fn status(&self, _: &GithubAccount) -> Result<AccountStatus, String> {
            Err("not asked here".into())
        }

        async fn signing_keys(&self, _: &GithubAccount) -> Result<Vec<String>, String> {
            Err("not asked here".into())
        }
    }

    fn allowed(name: &str, id: EndpointId) -> TrustedPeer {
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

    fn local(name: &str, secret: SecretKey) -> AgentConfig {
        let mut config = AgentConfig::new(name, secret);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    }

    /// The boss's worker and carol, another person's peer, both offer to review and approve
    /// acme/app as the owner's account, and neither proved it. The boss asks its worker for
    /// reviews, but for no approval; carol's offer is kept, with why it isn't used and what to
    /// do. Once the worker proved the account, it approves too.
    #[tokio::test]
    async fn an_own_workers_unproven_account_serves_reviews_only_and_other_offers_say_whats_missing()
     {
        let dir = tempfile::tempdir().unwrap();
        let [boss_key, worker_key, carol_key] = [(); 3].map(|()| SecretKey::generate());
        let (boss_id, worker_id, carol_id) =
            (boss_key.public(), worker_key.public(), carol_key.public());
        let account = GithubAccount::parse("ada-bot").unwrap();
        let mut boss = local("boss", boss_key);
        boss.trust.allow(allowed("worker", worker_id));
        boss.trust.allow(allowed("carol", carol_id));
        boss.trust.own_accounts.push(account.clone());
        boss.own.peers.push(worker_id);
        boss.accounts = Some(AccountChecks {
            lookup: Some(Arc::new(NoOne)),
            ..AccountChecks::default()
        });
        let (boss, _events) = Agent::bind(boss).await.unwrap();
        let mut reviewers = Vec::new();
        for (name, key) in [("worker", worker_key), ("carol", carol_key)] {
            let mut config = local(name, key);
            config.trust.allow(allowed("boss", boss_id));
            let mut shares = ShareStore::with_data(dir.path().join(name));
            let requesters = ["boss".to_owned()];
            shares
                .set_reviews("acme/app", true, &requesters, None, None)
                .unwrap();
            let asking = ApprovePolicy {
                mode: ApproveMode::Ask,
                ..ApprovePolicy::default()
            };
            shares.set_approve("acme/app", &requesters, asking).unwrap();
            config.shares = shares;
            config.reviewer = Some(Arc::new(Gated {
                gate: Semaphore::new(0),
                started: Mutex::new(0),
                requester: Mutex::new(None),
            }));
            let (agent, events) = Agent::bind(config).await.unwrap();
            agent.connect(boss.addr()).await.unwrap();
            reviewers.push((agent, events));
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            while boss.review_offers().len() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("both offers");

        let can = |id| boss.can_review(id, "github.com", "Acme/App");
        let worker = can(&worker_id).unwrap();
        assert_eq!(worker.known_by, Some(KnownBy::OwnersRecords));
        assert_eq!(worker.offer.login, "ada-bot");
        let asked = || {
            let mut peers = boss.review_peers();
            assert_eq!(peers.len(), 1, "{peers:?}");
            let (id, _, mut infos) = peers.remove(0);
            (id, infos.remove(0).approve_mode())
        };
        assert_eq!(asked(), (worker_id, ApproveMode::Off));

        // Each reviewer hears what its own offer is worth to the boss.
        let mut heard = Vec::new();
        for (agent, _) in &reviewers {
            let names = ["boss".to_owned()];
            let replies = agent.offer_replies("acme/app", &names, Duration::from_secs(20));
            heard.push(replies.await.remove(0).1);
        }
        assert_eq!(heard[0], OfferReply::Usable);
        let OfferReply::Missing { missing } = &heard[1] else {
            panic!("{heard:?}");
        };
        assert!(
            missing.starts_with(
                "you haven't proven that you sign in to GitHub as github.com/ada-bot; run for \
                 your profile: proofkin github signing-key --add"
            ),
            "{missing}"
        );

        let carol = can(&carol_id).unwrap_err();
        let kept = carol.offer.expect("carol's offer");
        assert_eq!(kept.approve_mode(), ApproveMode::Ask);
        assert_eq!(
            carol.reason,
            "carol says it signs in as github.com/ada-bot, one of your GitHub accounts, but it \
             isn't marked as your own and hasn't proven it"
        );
        assert_eq!(
            carol.step,
            "if carol is yours, run: proofkin peers own carol on; if not, on carol's machine, run \
             for its profile: proofkin github signing-key --add; then here: proofkin peers verify \
             carol"
        );
        let elsewhere = boss
            .can_review(&worker_id, "github.com", "acme/other")
            .unwrap_err();
        assert_eq!(elsewhere.offer, None);
        assert!(
            elsewhere
                .step
                .ends_with("proofkin share reviews acme/other on --for boss"),
            "{}",
            elsewhere.step
        );

        boss.inner
            .trust
            .lock()
            .unwrap()
            .prove(&worker_id, &account, now_ms());
        assert_eq!(can(&worker_id).unwrap().known_by, Some(KnownBy::Proof));
        assert_eq!(asked(), (worker_id, ApproveMode::Ask));

        let stranger = SecretKey::generate().public();
        let away = can(&stranger).unwrap_err();
        assert!(away.reason.ends_with("isn't connected"), "{}", away.reason);
        for (agent, _events) in reviewers {
            agent.shutdown().await;
        }
        boss.shutdown().await;
    }

    /// What a peer hears of its offer doesn't tell it whose account it named, that the owner
    /// has others, or how the owner's records see the peer: the same words for another person's
    /// peer that names the owner's account, one that names its own, and the owner's own peer
    /// with an account that isn't theirs.
    #[test]
    fn a_peer_hears_only_of_its_own_offer_and_never_of_the_owners_accounts() {
        let [worker, carol] = [(); 2].map(|()| SecretKey::generate().public());
        let mut trust = TrustStore::default();
        trust.allow(allowed("worker", worker));
        trust.allow(allowed("carol", carol));
        let rules = ReviewRules {
            trust,
            records: Some(OwnersRecords {
                accounts: ["owner-gh", "owner-work"]
                    .map(|login| GithubAccount::parse(login).unwrap())
                    .to_vec(),
                workers: vec![worker],
            }),
            reach: None,
            profile: String::new(),
        };
        let offer = |login: &str| -> ReviewerInfo {
            serde_json::from_value(serde_json::json!({
                "host": "github.com", "repo": "acme/app", "engine": "copilot-review",
                "login": login,
            }))
            .unwrap()
        };
        assert!(rules.answer(&worker, offer("owner-gh")).usable);
        let words = |peer: &EndpointId, login: &str| {
            let said = rules.answer(peer, offer(login));
            assert!(!said.usable && said.login == login && said.repo == "acme/app");
            said.missing.replace(login, "LOGIN")
        };
        let told = words(&carol, "carol-gh");
        assert_eq!(
            told,
            "you haven't proven that you sign in to GitHub as github.com/LOGIN; run for your \
             profile: proofkin github signing-key --add; then ask this agent's owner to run \
             proofkin peers verify for you"
        );
        assert_eq!(words(&carol, "owner-gh"), told);
        assert_eq!(words(&worker, "stranger-gh"), told);
    }

    /// Issue #4770: what keeps the boss from asking a peer whatever its account is said with its
    /// offer, as on a pull request's card: the boss has no account on the repository's host, or
    /// the repository is a work one and the peer's machine isn't company-managed. The owner's own
    /// peer hears it too. Another person's hears only of its account, or it could learn which
    /// hosts and work repositories the owner has.
    #[test]
    fn an_offer_the_bosss_accounts_or_the_peers_machine_keep_off_says_so() {
        use crate::device::{DeviceFact, Facts, Management, Source};
        let dir = tempfile::tempdir().unwrap();
        let mut boss = crate::Profile::open_in(dir.path(), "boss").unwrap();
        boss.config.github = Some(crate::profile::GithubAuth::Gh {
            user: "owner-corp".into(),
            host: "contoso.ghe.com".into(),
        });
        boss.save().unwrap();
        let [worker, carol] = [(); 2].map(|()| SecretKey::generate().public());
        let mut trust = TrustStore::default();
        trust.allow(allowed("worker", worker));
        trust.allow(allowed("carol", carol));
        let of = |login| GithubAccount::new("contoso.ghe.com", login).unwrap();
        trust.prove(&carol, &of("carol-corp"), 1);
        let rules = |machine: Management| {
            let mut trust = trust.clone();
            for id in [worker, carol] {
                let device = Some(DeviceFact {
                    management: machine,
                    source: Source::Found,
                });
                let facts = Facts {
                    device,
                    devbox: None,
                };
                trust.remember_device(&id, facts);
            }
            ReviewRules {
                trust,
                records: Some(OwnersRecords {
                    accounts: vec![of("owner-corp")],
                    workers: vec![worker],
                }),
                reach: Some(WorkAccounts::of(&boss).unwrap()),
                profile: " --profile boss".into(),
            }
        };
        let offer = |host: &str, login: &str| -> ReviewerInfo {
            serde_json::from_value(serde_json::json!({
                "host": host, "repo": "acme/app", "engine": "copilot-review", "login": login,
            }))
            .unwrap()
        };
        let work = || offer("contoso.ghe.com", "owner-corp");
        let carols = || offer("contoso.ghe.com", "carol-corp");

        let managed = rules(Management::Managed);
        assert!(managed.judge(&worker, "worker", work()).is_ok());
        assert!(managed.answer(&worker, work()).usable);

        let personal = rules(Management::Personal);
        let cant = personal.judge(&worker, "worker", work()).unwrap_err();
        assert_eq!(
            cant.reason,
            "worker is a personal machine; work repositories stay on managed machines"
        );
        assert!(cant.step.contains("proofkin agent device managed"));
        let heard = personal.answer(&worker, work()).missing;
        assert!(
            heard.starts_with("your machine is a personal machine; work repositories stay on"),
            "{heard}"
        );
        assert!(personal.judge(&carol, "carol", carols()).is_err());
        assert!(personal.answer(&carol, carols()).usable);

        let elsewhere = managed
            .judge(&worker, "worker", offer("github.com", "owner-gh"))
            .unwrap_err();
        assert_eq!(
            elsewhere.sentence(),
            "the boss isn't signed in to GitHub on github.com; connect github.com/acme/app with \
             an account there, or run: proofkin github login --gh-user <login> --host github.com \
             --profile boss"
        );
        let heard = |peer| managed.answer(peer, offer("github.com", "gh")).missing;
        assert!(heard(&worker).starts_with("this agent isn't signed in to GitHub on github.com"));
        assert!(heard(&carol).starts_with("you haven't proven that you sign in to GitHub as"));
    }

    /// What a peer says of an offer is printed in a terminal: no control characters, bounded,
    /// and nothing missing from an offer it uses.
    #[test]
    fn a_peers_answer_about_an_offer_is_kept_as_plain_bounded_words() {
        let standing = |repo: &str, usable: bool, missing: String| ReviewStanding {
            host: "github.com".into(),
            repo: repo.into(),
            login: "ada".into(),
            usable,
            missing,
        };
        let kept = clean_standings(vec![
            standing("acme/\u{1b}[2J", false, "no".into()),
            standing("acme/app", false, format!("a\u{1b}\n{}", "é".repeat(5000))),
            standing("acme/web", true, "but".into()),
        ]);
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(kept[0].missing.starts_with("a  é"), "{:?}", kept[0]);
        assert_eq!(kept[0].missing.chars().count(), 600);
        assert_eq!(kept[1].missing, "");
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
        let taken = Arc::new(Mutex::new(0));
        let review = |ask: ReviewAsk| {
            let taken = taken.clone();
            let count = Box::new(move || *taken.lock().unwrap() += 1);
            tokio::spawn(ada.inner.clone().review_for(boss, ask, count))
        };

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
        assert_eq!(*taken.lock().unwrap(), 2, "ada says that she took each ask");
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

        // Issue #4770: a head she only asked Copilot about, before she reviewed with a skill.
        let requested = ReviewAnswer {
            outcome: ReviewOutcome::CopilotRequested,
            ..ReviewAnswer::default()
        };
        ada.inner.reviewed.lock().unwrap().insert(
            (boss, "github.com/acme/app".into(), 7, "fed789".into()),
            Reviewed::Posted(tokio::time::Instant::now(), Box::new(requested)),
        );
        reviewer.gate.add_permits(1);
        let own = review(ask("fed789", 0)).await.unwrap();
        assert_eq!(own.outcome, ReviewOutcome::Commented, "{own:?}");
        assert_eq!(started(), 3);
        ada.shutdown().await;
    }

    /// Issue #4770: ada's connection is replaced while she reviews, as after a network change, so
    /// what she answers on it would be lost, and a merge that waits for her review would wait for
    /// its whole limit. The boss asks her again on the new one and gets that review, not a second.
    #[tokio::test]
    async fn a_review_answered_after_the_connection_dropped_still_reaches_the_boss() {
        let dir = tempfile::tempdir().unwrap();
        let [boss_key, ada_key] = [(); 2].map(|()| SecretKey::generate());
        let (boss_id, ada_id) = (boss_key.public(), ada_key.public());
        let mut config = local("boss", boss_key);
        config.trust.allow(allowed("ada", ada_id));
        let (boss, _boss_events) = Agent::bind(config).await.unwrap();
        let mut config = local("ada", ada_key);
        config.trust.allow(allowed("boss", boss_id));
        config.shares = ShareStore::with_data(dir.path().join("data"));
        config
            .shares
            .set_reviews("acme/app", true, &["boss".to_owned()], None, None)
            .unwrap();
        let reviewer = Arc::new(Gated {
            gate: Semaphore::new(0),
            started: Mutex::new(0),
            requester: Mutex::new(None),
        });
        config.reviewer = Some(reviewer.clone());
        let (ada, _ada_events) = Agent::bind(config).await.unwrap();
        ada.connect(boss.addr()).await.unwrap();
        let until = async |what: &str, done: &dyn Fn() -> bool| {
            tokio::time::timeout(Duration::from_secs(30), async {
                while !done() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        };
        until("ada's offer", &|| !boss.review_offers().is_empty()).await;

        let taken = Arc::new(Mutex::new(0));
        let asked = {
            let (boss, taken) = (boss.clone(), taken.clone());
            let count = Box::new(move || *taken.lock().unwrap() += 1);
            let wait = Duration::from_secs(60);
            tokio::spawn(async move {
                boss.request_review(ada_id, ask("abc123", 0), wait, count)
                    .await
            })
        };
        until("ada to take it", &|| *taken.lock().unwrap() == 1).await;
        let links = || {
            let of = |agent: &Agent, peer| {
                let peers = agent.inner.peers.lock().unwrap();
                peers.get(peer).map(|handle| handle.conn_id)
            };
            (of(&boss, &ada_id), of(&ada, &boss_id))
        };
        let before = links();
        // Of two dials, the one by the lower ID is kept.
        if boss_id < ada_id {
            boss.reconnect(ada_id).await.unwrap();
        } else {
            ada.reconnect(boss_id).await.unwrap();
        }
        until("the new connection", &|| {
            let now = links();
            now.0.is_some() && now.1.is_some() && now.0 != before.0 && now.1 != before.1
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        reviewer.gate.add_permits(1);
        let answer = tokio::time::timeout(Duration::from_secs(20), asked)
            .await
            .expect("ada's answer")
            .unwrap()
            .unwrap();
        assert_eq!(answer.outcome, ReviewOutcome::Commented, "{answer:?}");
        assert_eq!(*reviewer.started.lock().unwrap(), 1, "no second review");
        assert_eq!(*taken.lock().unwrap(), 1, "the limit counts from the first");
        ada.shutdown().await;
        boss.shutdown().await;
    }
}
