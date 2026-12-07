//! What an owner sets for approving one requester's pull requests in a repository, kept
//! in its review opt-in, and the confirmation approving for another person's agent needs.

use super::*;

/// What an owner set for approving one requester's pull requests in a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovePolicy {
    pub mode: ApproveMode,
    /// Never-approve globs added to [`DEFAULT_NEVER_APPROVE`] (CODEOWNERS patterns).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never: Vec<String>,
    /// The most changed lines it approves (default [`DEFAULT_MAX_LINES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<u32>,
    /// The most approvals per hour (default [`DEFAULT_PER_HOUR`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_hour: Option<u32>,
    /// With `auto`: post its automatic decisions as a comment review, never an APPROVE
    /// (#1209), so that they count toward no required review.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub comment_only: bool,
}

fn glob_ok(glob: &str) -> bool {
    !glob.is_empty()
        && glob.len() <= 200
        && !glob.starts_with('!')
        && !glob
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        && !glob.split('/').any(|part| part == "..")
}

impl ApprovePolicy {
    /// Every never-approve glob: the defaults, then the owner's.
    pub fn never_approve(&self) -> Vec<String> {
        DEFAULT_NEVER_APPROVE
            .iter()
            .map(|g| (*g).to_owned())
            .chain(self.never.iter().cloned())
            .collect()
    }

    pub fn max_lines(&self) -> u32 {
        self.max_lines.unwrap_or(DEFAULT_MAX_LINES)
    }

    pub fn per_hour(&self) -> u32 {
        self.per_hour.unwrap_or(DEFAULT_PER_HOUR)
    }

    fn check(&self) -> Result<()> {
        if self.never.len() > MAX_GLOBS {
            bail!("at most {MAX_GLOBS} never-approve paths");
        }
        if let Some(bad) = self.never.iter().find(|g| !glob_ok(g)) {
            bail!("{bad:?} isn't a path pattern (like docs/** or *.lock)");
        }
        if let Some(n) = self.max_lines
            && !(1..=MAX_LINES_LIMIT).contains(&n)
        {
            bail!("the size limit is between 1 and {MAX_LINES_LIMIT} changed lines");
        }
        if let Some(n) = self.per_hour
            && !(1..=MAX_PER_HOUR).contains(&n)
        {
            bail!("the hourly limit is between 1 and {MAX_PER_HOUR} approvals");
        }
        if self.comment_only && self.mode != ApproveMode::Auto {
            bail!("comment-only is for automatic approvals: choose auto, or leave it out");
        }
        Ok(())
    }
}

impl ReviewOffer {
    /// How this agent approves `requester`'s pull requests under the offer: None when it
    /// doesn't.
    pub fn approve_for(&self, requester: &str) -> Option<&ApprovePolicy> {
        if !self.allows(requester) {
            return None;
        }
        self.approve
            .iter()
            .find(|(name, _)| same(name, requester))
            .map(|(_, policy)| policy)
            .filter(|policy| policy.mode != ApproveMode::Off)
    }
}

impl ShareStore {
    /// Sets how this agent approves `repo`'s pull requests for `requesters` (#1128): it must
    /// review them for each already (see [`ShareStore::set_reviews`]). `off` stops it.
    pub fn set_approve(
        &mut self,
        repo: &str,
        requesters: &[String],
        policy: ApprovePolicy,
    ) -> Result<()> {
        let repo = repo.trim();
        if requesters.is_empty() {
            bail!("name the peers it approves for (--for boss,carol)");
        }
        policy.check()?;
        let offer = self
            .reviews
            .iter_mut()
            .find(|o| same(&o.repo, repo))
            .ok_or_else(|| {
                anyhow!(
                    "this agent doesn't review {repo}'s pull requests: turn reviews on for it first"
                )
            })?;
        if policy.mode != ApproveMode::Off
            && let Some(name) = requesters.iter().find(|name| !offer.allows(name))
        {
            bail!(
                "this agent doesn't review {repo}'s pull requests for {name}: turn reviews on for {name} first"
            );
        }
        for name in requesters {
            offer.approve.retain(|key, _| !same(key, name));
            if policy.mode != ApproveMode::Off {
                offer
                    .approve
                    .insert(name.to_ascii_lowercase(), policy.clone());
            }
        }
        Ok(())
    }

    /// The offer and policy under which this agent approves `host`/`slug`'s pull requests for
    /// `requester`, with its GitHub account on `account_host`.
    pub fn approve_offer(
        &self,
        requester: &str,
        host: &str,
        slug: &str,
        repos: &[Repo],
        account_host: &str,
    ) -> Option<(ResolvedOffer, ApprovePolicy)> {
        let resolved = self.review_offer(requester, host, slug, repos, account_host)?;
        let policy = resolved.offer.approve_for(requester)?.clone();
        Some((resolved, policy))
    }

    /// Turns every `auto` approve setting into `ask`, keeping its limits, because automatic
    /// approvals are forbidden (#1209): what changed, in words.
    pub fn forbid_auto(&mut self) -> Vec<String> {
        let mut changed = Vec::new();
        for offer in &mut self.reviews {
            for (requester, policy) in &mut offer.approve {
                if policy.mode != ApproveMode::Auto {
                    continue;
                }
                policy.mode = ApproveMode::Ask;
                policy.comment_only = false;
                changed.push(format!(
                    "approving {requester}'s pull requests in {} asks you now, instead of \
                     approving automatically",
                    offer.repo
                ));
            }
        }
        changed
    }

    /// Of `requesters`, those that approving `repo`'s pull requests automatically would be
    /// newly turned on for and that are another person's agents (#1209): not the owner's own,
    /// as [`TrustStore::owns`] tells it on allowlist `trust` with `own`. Turning it on for
    /// them needs their person's confirmation ([`confirm_people`]).
    pub fn auto_for_other_people(
        &self,
        repo: &str,
        requesters: &[String],
        trust: &TrustStore,
        own: &Own,
    ) -> Vec<OtherPerson> {
        let offer = self.reviews.iter().find(|o| same(&o.repo, repo.trim()));
        let is_auto = |name: &str| {
            offer
                .and_then(|o| o.approve_for(name))
                .is_some_and(|policy| policy.mode == ApproveMode::Auto)
        };
        requesters
            .iter()
            .filter(|name| !is_auto(name))
            .filter_map(|name| {
                let peer = trust.peers.iter().find(|p| same(&p.name, name))?;
                Some(OtherPerson {
                    requester: peer.name.clone(),
                    login: trust.other_person(own, &peer.id)?,
                })
            })
            .collect()
    }
}

/// A requester that is another person's agent: its name, and that person's GitHub login when
/// known (empty when the allowlist doesn't name one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherPerson {
    pub requester: String,
    pub login: String,
}

/// Refuses approving automatically for another person's agent unless `confirmed` names that
/// person's GitHub login (#1209): such approvals of their pull requests, posted with this
/// agent's account, can meet a two-person review rule though no person read the change.
/// Without a known login, confirmation is refused rather than failing open. `how` says how
/// to confirm, `{login}` standing for the login.
pub fn confirm_people(people: &[OtherPerson], confirmed: &[String], how: &str) -> Result<()> {
    if let Some(person) = people.iter().find(|p| p.login.is_empty()) {
        bail!(
            "{}'s allowlist entry has no GitHub login, so it is treated as another person's \
             agent and automatic approval can't be confirmed until that person can be named. \
             Set the login with `proofkin peers github {} <LOGIN>` before turning auto on",
            person.requester,
            person.requester
        );
    }
    let named = |login: &str| {
        confirmed
            .iter()
            .any(|c| same(c.trim().trim_start_matches('@'), login))
    };
    if let Some(person) = people.iter().find(|p| !named(&p.login)) {
        let (requester, login) = (&person.requester, &person.login);
        bail!(
            "{requester} is @{login}'s agent: approving its pull requests automatically posts \
             approvals of @{login}'s changes with your GitHub account, which can meet a \
             two-person review rule though no person read the change. Confirm that with {}",
            how.replace("{login}", login)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{auto, names, store};
    use super::*;
    use crate::pulls::peer_review::ReviewerInfo;
    use crate::trust::TrustedPeer;

    #[test]
    fn approving_is_off_by_default_and_set_per_requester_and_repository() {
        let (_dir, mut store) = store();
        let repos = Vec::new();
        // Approving needs a review opt-in for the requester first.
        let error = store
            .set_approve("acme/app", &names(&["boss"]), auto())
            .unwrap_err();
        assert!(format!("{error}").contains("turn reviews on"), "{error}");
        store
            .set_reviews("acme/app", true, &names(&["boss", "carol"]), None, None)
            .unwrap();
        // Off by default: reviewing alone never approves.
        assert!(
            store
                .approve_offer("boss", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        let infos = store.reviews_for("boss", &repos, Some(("github.com", "ada-bot")));
        assert_eq!(infos[0].approve, None);
        // Auto for boss only.
        store
            .set_approve("acme/app", &names(&["Boss"]), auto())
            .unwrap();
        let (_, policy) = store
            .approve_offer("boss", "github.com", "acme/app", &repos, "github.com")
            .unwrap();
        assert_eq!(policy.mode, ApproveMode::Auto);
        assert!(
            store
                .approve_offer("carol", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        let infos = store.reviews_for("boss", &repos, Some(("github.com", "ada-bot")));
        assert_eq!(infos[0].approve.as_deref(), Some("auto"));
        // Ask for carol, with her own limits.
        let ask = ApprovePolicy {
            mode: ApproveMode::Ask,
            never: names(&["docs/**"]),
            max_lines: Some(200),
            per_hour: Some(3),
            comment_only: false,
        };
        store
            .set_approve("acme/app", &names(&["carol"]), ask.clone())
            .unwrap();
        let (_, policy) = store
            .approve_offer("carol", "github.com", "acme/app", &repos, "github.com")
            .unwrap();
        assert_eq!(policy, ask);
        let infos = store.reviews_for("carol", &repos, Some(("github.com", "ada-bot")));
        assert_eq!(infos[0].approve.as_deref(), Some("ask"));
        // Off again for boss; carol keeps hers.
        store
            .set_approve("acme/app", &names(&["boss"]), ApprovePolicy::default())
            .unwrap();
        assert!(
            store
                .approve_offer("boss", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        // Turning reviews off for carol stops her approvals too.
        store
            .set_reviews("acme/app", false, &names(&["carol"]), None, None)
            .unwrap();
        assert!(
            store
                .approve_offer("carol", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        // Bad limits are refused.
        for bad in [
            ApprovePolicy {
                never: names(&["../x"]),
                ..auto()
            },
            ApprovePolicy {
                max_lines: Some(0),
                ..auto()
            },
            ApprovePolicy {
                per_hour: Some(0),
                ..auto()
            },
        ] {
            assert!(
                store
                    .set_approve("acme/app", &names(&["boss"]), bad)
                    .is_err()
            );
        }
        // A peer's announcement with a mode it doesn't know is read as not approving.
        let info: ReviewerInfo = serde_json::from_value(json!({
            "host": "github.com", "repo": "acme/app", "engine": "skill:code-review",
            "login": "ada-bot", "approve": "sometimes"
        }))
        .unwrap();
        assert_eq!(info.approve_mode(), ApproveMode::Off);
    }

    #[test]
    fn forbidding_auto_turns_it_into_ask_keeping_the_limits() {
        let (_dir, mut store) = store();
        store
            .set_reviews(
                "acme/app",
                true,
                &names(&["boss", "carol", "dan"]),
                None,
                None,
            )
            .unwrap();
        let limited = ApprovePolicy {
            never: names(&["docs/**"]),
            per_hour: Some(2),
            comment_only: true,
            ..auto()
        };
        store
            .set_approve("acme/app", &names(&["boss"]), limited)
            .unwrap();
        let asking = ApprovePolicy {
            mode: ApproveMode::Ask,
            ..ApprovePolicy::default()
        };
        store
            .set_approve("acme/app", &names(&["carol"]), asking.clone())
            .unwrap();
        let changed = store.forbid_auto();
        assert_eq!(
            changed,
            [
                "approving boss's pull requests in acme/app asks you now, instead of approving \
              automatically"
            ]
        );
        let (_, policy) = store
            .approve_offer("boss", "github.com", "acme/app", &[], "github.com")
            .unwrap();
        assert_eq!(policy.mode, ApproveMode::Ask);
        assert!(
            !policy.comment_only,
            "comment-only is for automatic decisions"
        );
        assert_eq!(policy.never, names(&["docs/**"]));
        assert_eq!(policy.per_hour, Some(2));
        // An owner's choice of ask or off is left as it was.
        let (_, policy) = store
            .approve_offer("carol", "github.com", "acme/app", &[], "github.com")
            .unwrap();
        assert_eq!(policy, asking);
        assert!(
            store
                .approve_offer("dan", "github.com", "acme/app", &[], "github.com")
                .is_none()
        );
        // Once done, nothing more changes.
        assert!(store.forbid_auto().is_empty());
    }

    #[test]
    fn auto_for_another_persons_agent_needs_a_confirmation_naming_them() {
        let (_dir, mut store) = store();
        store
            .set_reviews(
                "acme/app",
                true,
                &names(&["bob-agent", "my-worker"]),
                None,
                None,
            )
            .unwrap();
        let peer = |name: &str, github: Option<&str>, own: bool| -> TrustedPeer {
            serde_json::from_value(json!({
                "name": name,
                "id": iroh::SecretKey::generate().public(),
                "github": github,
                "own": own,
            }))
            .unwrap()
        };
        // bob-agent is @bob's; my-worker is marked as this owner's own; my-laptop proved the
        // owner's GitHub account; my-desk has only the owner's login typed for it, which
        // isn't checked, so it is another person's agent too (#1325).
        let mut trust = TrustStore::default();
        let my_laptop = peer("my-laptop", None, false);
        for entry in [
            peer("bob-agent", Some("@bob"), false),
            peer("my-worker", Some("Ada-Bot"), true),
            my_laptop.clone(),
            peer("my-desk", Some("ada-bot"), false),
        ] {
            trust.allow(entry);
        }
        trust.own_accounts = vec![crate::trust::GithubAccount::parse("ada-bot").unwrap()];
        let proof = crate::trust::GithubAccount::parse("Ada-Bot").unwrap();
        assert!(trust.prove(&my_laptop.id, &proof, 1));
        let own = Own::default();
        let requesters = names(&["bob-agent", "my-worker", "my-laptop"]);
        let people = store.auto_for_other_people("acme/app", &requesters, &trust, &own);
        assert_eq!(
            people,
            [OtherPerson {
                requester: "bob-agent".into(),
                login: "bob".into(),
            }]
        );
        assert_eq!(
            store.auto_for_other_people("acme/app", &names(&["my-desk"]), &trust, &own),
            [OtherPerson {
                requester: "my-desk".into(),
                login: "ada-bot".into(),
            }]
        );
        // Marked as another person's (#1211), my-laptop is, whatever it proved.
        let mut marked = trust.clone();
        marked.set_other_person(my_laptop.id, true);
        assert_eq!(
            store.auto_for_other_people("acme/app", &names(&["my-laptop"]), &marked, &own),
            [OtherPerson {
                requester: "my-laptop".into(),
                login: String::new(),
            }]
        );
        let how = "--confirm-person {login}";
        let error = confirm_people(&people, &[], how).unwrap_err();
        let text = format!("{error}");
        for said in [
            "bob-agent is @bob's agent",
            "approvals of @bob's changes with your GitHub account",
            "Confirm that with --confirm-person bob",
        ] {
            assert!(text.contains(said), "{said:?} in {text}");
        }
        // Confirming someone else doesn't do.
        assert!(confirm_people(&people, &names(&["carol"]), how).is_err());
        // Naming the person does, with or without @, in any case.
        assert!(confirm_people(&people, &names(&["@Bob"]), how).is_ok());
        // Once auto is on for it, setting it again needs no new confirmation.
        store
            .set_approve("acme/app", &names(&["bob-agent"]), auto())
            .unwrap();
        assert!(
            store
                .auto_for_other_people("acme/app", &requesters, &trust, &own)
                .is_empty()
        );
        // No GitHub login fails closed: the peer is another person's, but no confirmation
        // can name that person until the allowlist identifies them.
        let unknown = peer("x", None, false);
        trust.allow(unknown.clone());
        assert_eq!(trust.other_person(&own, &unknown.id).as_deref(), Some(""));
        let unknown_people = store.auto_for_other_people("acme/app", &names(&["x"]), &trust, &own);
        assert_eq!(
            unknown_people,
            [OtherPerson {
                requester: "x".into(),
                login: String::new(),
            }]
        );
        let people = [OtherPerson {
            requester: "x".into(),
            login: String::new(),
        }];
        for confirmed in [Vec::new(), names(&["x"])] {
            let error = confirm_people(&people, &confirmed, how).unwrap_err();
            assert!(error.to_string().contains("has no GitHub login"), "{error}");
        }
    }
}
