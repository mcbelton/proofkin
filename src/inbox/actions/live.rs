//! Practice and live, made unmistakable (#2623, guideline 8.9 in `docs/ux-guidelines.md`):
//!
//! - a draft is practice while it waits for the owner's grade, or waits for their sign-off
//!   while its handler practices: nothing of it is sent, whatever the client asks (see
//!   [`practices`]). A live draft names the account it posts as (see [`Live::posts_as`]), so
//!   the page can say "PRACTICE – nothing is sent" or "LIVE – posts as <name>";
//! - a handler goes live only once the owner confirmed where its real posts go, as they were
//!   shown it (see [`Live::destination`] and [`check_confirmed`]): a confirmation that names
//!   another destination than the handler's current one is refused, saying where they go now.

use anyhow::Result;

use super::act::Change;
use super::handlers::{ActionKind, Handler, Handlers, Mode, Policy};
use super::runs::{Acted, Status};
use crate::profile::Profile;
use crate::repo_account::{RepoAccount, RepoAccounts};

/// Why a sign-off of a change whose handler practices now is refused.
pub const PRACTICING: &str = "its handler practices now, so nothing of it is sent: take the \
                              handler live to sign it off";

/// Why a sign-off of a change whose handler was removed is refused.
pub const REMOVED: &str = "its handler was removed, so nothing of it is sent: bring the handler \
                           back, live, to sign it off";

/// What a live handler's real posts go out with: the owner's Microsoft 365 account, for Teams
/// replies and mail, and each connected repository's account.
#[derive(Debug, Clone)]
pub struct Live {
    m365: String,
    accounts: RepoAccounts,
}

impl Live {
    /// `profile`'s accounts as they are now.
    pub fn of(profile: &Profile) -> Result<Self> {
        Ok(Self {
            m365: m365_name(profile),
            accounts: RepoAccounts::load(&profile.dir)?,
        })
    }

    /// The repositories' accounts it knows.
    pub(super) fn accounts(&self) -> &RepoAccounts {
        &self.accounts
    }

    /// Where `handler`'s real posts go once it is live, and as whom, in words: each place
    /// with the actions that post there for real (at `ask` or `auto`), such as "Teams (reply),
    /// as Ada Lovelace (ada@contoso.com); github.com/contoso/widgets (review, approve), as
    /// octo". A repository action posts only in a connected repository, so those are listed. A
    /// reply posts as the owner wherever it is at `ask` or `auto`: for the rest, or for a request
    /// about a repository its own policy names.
    pub fn destination(&self, handler: &Handler) -> String {
        let real = |policy: Policy| matches!(policy, Policy::Ask | Policy::Auto);
        let posts = |action: ActionKind, repo: Option<&str>| {
            handler
                .actions
                .get(&action)
                .is_some_and(|policy| real(policy.in_repo(repo)))
        };
        let mut places = Vec::new();
        for (action, place) in [
            (ActionKind::Reply, "Teams"),
            (ActionKind::ReplyMail, "mail"),
        ] {
            let replies = handler.actions.get(&action).is_some_and(|policy| {
                real(policy.policy) || policy.repos.values().any(|policy| real(*policy))
            });
            if replies {
                places.push(format!("{place} ({action}), as {}", self.m365));
            }
        }
        for connected in &self.accounts.accounts {
            let repo = connected.repo.to_string();
            let actions: Vec<&str> = ActionKind::ALL
                .into_iter()
                .filter(|action| !matches!(action, ActionKind::Reply | ActionKind::ReplyMail))
                .filter(|action| posts(*action, Some(&repo)))
                .map(ActionKind::name)
                .collect();
            if !actions.is_empty() {
                let account = account_name(&connected.account, &repo);
                places.push(format!("{repo} ({}), as {account}", actions.join(", ")));
            }
        }
        if places.is_empty() {
            return "nowhere: none of its actions is at ask or auto".to_owned();
        }
        places.join("; ")
    }

    /// The account `change` posts as when it is made: the owner's Microsoft 365 account for a
    /// Teams reply or a mail, else its repository's account; none when its repository isn't
    /// connected, as it then isn't made.
    pub fn posts_as(&self, change: &Change) -> Option<String> {
        if matches!(change.action, ActionKind::Reply | ActionKind::ReplyMail) {
            return Some(self.m365.clone());
        }
        let repo = change.repo.as_deref().or(change.at_str("repo"))?.trim();
        let connected = self
            .accounts
            .accounts
            .iter()
            .find(|connected| connected.repo.to_string().eq_ignore_ascii_case(repo))?;
        Some(account_name(
            &connected.account,
            &connected.repo.to_string(),
        ))
    }
}

/// The owner's Microsoft 365 account, which Teams replies and mail go out as: its display name
/// and its user name, as Work IQ signed it in.
fn m365_name(profile: &Profile) -> String {
    match profile.workiq_account() {
        Ok((_, account)) => {
            let (name, upn) = (account.display_name.trim(), account.upn.trim());
            if name.is_empty() || name.eq_ignore_ascii_case(upn) {
                upn.to_owned()
            } else {
                format!("{name} ({upn})")
            }
        }
        Err(_) => "your Microsoft 365 account, once Work IQ is signed in".to_owned(),
    }
}

/// The name of `account`, which acts in `repo`: its login, or for a token, the token.
fn account_name(account: &RepoAccount, repo: &str) -> String {
    match account {
        RepoAccount::GhAuth { user } | RepoAccount::AzLogin { user } => user.clone(),
        RepoAccount::GithubToken => format!("the GitHub token for {repo}"),
        RepoAccount::AzureToken => format!("the Azure DevOps token for {repo}"),
    }
}

/// Whether the draft `acted` is practice, its handler being `handler` now (none once it was
/// removed): it waits for the owner's grade, or for their sign-off while its handler
/// practices or after it was removed. Nothing of a practice draft is sent.
pub fn practices(acted: &Acted, handler: Option<&Handler>) -> bool {
    match acted.status {
        Status::Practice => true,
        Status::Asking => handler.is_none_or(|handler| handler.mode == Mode::Practice),
        _ => false,
    }
}

/// Whether `profile`'s handler of the kind `kind` practices now.
pub fn practicing_now(profile: &Profile, kind: &str) -> Result<bool> {
    let handlers = Handlers::load(profile)?;
    Ok(handlers
        .get(kind)
        .is_some_and(|handler| handler.mode == Mode::Practice))
}

/// Why nothing of a change of `profile`'s handler of the kind `kind` may be sent now, if so:
/// that handler practices ([`PRACTICING`]), or was removed ([`REMOVED`]), so that removing a
/// practicing handler never turns its drafts live.
pub fn unsent_now(profile: &Profile, kind: &str) -> Result<Option<&'static str>> {
    let handlers = Handlers::load(profile)?;
    Ok(match handlers.get(kind) {
        None => Some(REMOVED),
        Some(handler) if handler.mode == Mode::Practice => Some(PRACTICING),
        Some(_) => None,
    })
}

/// A change that takes a handler live without the owner's confirmation of where its real
/// posts go now: none was given, or it named another destination (see [`check_confirmed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unconfirmed {
    /// Where its real posts would go now (see [`Live::destination`]).
    pub destination: String,
    /// The destination the owner confirmed, if they confirmed one.
    pub given: Option<String>,
}

impl Unconfirmed {
    /// Whether the owner confirmed a destination that isn't the current one.
    pub fn stale(&self) -> bool {
        self.given.is_some()
    }
}

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let destination = &self.destination;
        if self.stale() {
            write!(
                f,
                "where its real posts go changed since you were shown it: they go to \
                 {destination} now. Check it, then take it live again"
            )
        } else {
            write!(
                f,
                "going live posts for real: confirm where its real posts go ({destination}), as \
                 you were shown it"
            )
        }
    }
}

impl std::error::Error for Unconfirmed {}

/// Refused unless the change that makes the handler `before` into `after` keeps it practicing,
/// or the owner confirmed, as `given`, where its real posts go now (see [`Live::destination`]
/// of `after`, with `live`'s accounts).
pub fn check_confirmed(
    before: &Handler,
    after: &Handler,
    live: &Live,
    given: Option<&str>,
) -> std::result::Result<(), Unconfirmed> {
    if before.mode != Mode::Practice || after.mode != Mode::Live {
        return Ok(());
    }
    let destination = live.destination(after);
    let given = given.map(str::trim).filter(|given| !given.is_empty());
    if given == Some(destination.as_str()) {
        return Ok(());
    }
    Err(Unconfirmed {
        destination,
        given: given.map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::inbox::actions::handlers::ActionPolicy;
    use crate::repo_account::{Connected, RepoRef};

    const ADA: &str = "Ada Lovelace (ada@contoso.com)";

    fn live() -> Live {
        Live {
            m365: ADA.to_owned(),
            accounts: RepoAccounts {
                accounts: vec![Connected {
                    repo: RepoRef {
                        host: "github.com".into(),
                        slug: "contoso-labs/widgets".into(),
                    },
                    account: RepoAccount::GhAuth { user: "ada".into() },
                }],
            },
        }
    }

    fn reviewing(mode: Mode, review: Policy) -> Handler {
        Handler {
            mode,
            actions: [
                (ActionKind::Reply, ActionPolicy::of(Policy::Ask)),
                (ActionKind::Review, ActionPolicy::of(review)),
                (ActionKind::Approve, ActionPolicy::of(Policy::Off)),
            ]
            .into(),
            ..Handler::new("review", "reviews pull requests")
        }
    }

    /// A live draft names the account it posts as: Alice's Microsoft 365 account for a Teams
    /// reply, its repository's account for a review, and none in a repository that isn't
    /// connected, where it isn't made.
    #[test]
    fn a_live_draft_names_the_account_it_posts_as() {
        let change = |action, repo: Option<&str>| Change {
            action,
            target: "it".into(),
            repo: repo.map(str::to_owned),
            at: json!({}),
            title: None,
            text: "Looks good.".into(),
        };
        let live = live();
        let reply = live.posts_as(&change(ActionKind::Reply, None));
        assert_eq!(reply.as_deref(), Some(ADA));
        let widgets = Some("github.com/Contoso-Labs/widgets");
        let review = live.posts_as(&change(ActionKind::Review, widgets));
        assert_eq!(review.as_deref(), Some("ada"));
        let elsewhere = Some("github.com/contoso-labs/gadgets");
        assert_eq!(live.posts_as(&change(ActionKind::Review, elsewhere)), None);
    }

    /// Only a change that takes a practicing handler live needs its destination confirmed: none,
    /// or one shown before its actions changed, is refused with where its posts go now; the
    /// current one, spaces aside, is accepted.
    #[test]
    fn going_live_needs_the_destination_as_it_is_now() {
        let live = live();
        let practicing = reviewing(Mode::Practice, Policy::Auto);
        let going = reviewing(Mode::Live, Policy::Auto);
        let now = live.destination(&going);
        let expected =
            format!("Teams (reply), as {ADA}; github.com/contoso-labs/widgets (review), as ada");
        assert_eq!(now, expected);
        let missing = check_confirmed(&practicing, &going, &live, None).unwrap_err();
        assert_eq!(
            (missing.destination.as_str(), missing.stale()),
            (now.as_str(), false)
        );
        let shown = live.destination(&reviewing(Mode::Live, Policy::Off));
        let stale = check_confirmed(&practicing, &going, &live, Some(&shown)).unwrap_err();
        assert_eq!(
            (stale.destination.as_str(), stale.stale()),
            (now.as_str(), true)
        );
        let confirmed = format!(" {now} ");
        assert_eq!(
            check_confirmed(&practicing, &going, &live, Some(&confirmed)),
            Ok(())
        );
        assert_eq!(check_confirmed(&going, &going, &live, None), Ok(()));
        assert_eq!(check_confirmed(&going, &practicing, &live, None), Ok(()));

        // A reply in practice for the rest, but at auto for requests about one repository,
        // still posts as Alice there: its destination says so.
        let mut replying = reviewing(Mode::Live, Policy::Off);
        let reply = replying.actions.get_mut(&ActionKind::Reply).unwrap();
        reply.policy = Policy::Practice;
        reply
            .repos
            .insert("github.com/contoso-labs/gadgets".into(), Policy::Auto);
        assert_eq!(
            live.destination(&replying),
            format!("Teams (reply), as {ADA}")
        );
    }
}
