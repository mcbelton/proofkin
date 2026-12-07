//! Checking and answering one approval request with the agent's GitHub account.

use super::*;

/// The query for a pull request's head: its checks and review threads.
pub(crate) const HEAD_QUERY: &str = "query PeerApprovalHead($owner: String!, $name: String!, \
    $number: Int!) {
    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
        headRefOid
        commits(last: 1) { nodes { commit { oid statusCheckRollup {
            contexts(first: 100) { pageInfo { hasNextPage } nodes {
                ... on CheckRun { name status conclusion isRequired(pullRequestNumber: $number) }
                ... on StatusContext { context state isRequired(pullRequestNumber: $number) }
            } }
        } } } }
        reviewThreads(first: 100) { pageInfo { hasNextPage } nodes {
            isResolved comments(first: 1) { nodes { author { login } } }
        } }
    } }
}";

/// The variables of [`HEAD_QUERY`].
pub(crate) fn head_variables(slug: &str, number: u64) -> Value {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    json!({ "owner": owner, "name": name, "number": number })
}

/// The checks and review threads of [`HEAD_QUERY`]'s answer, for head `head`.
pub(crate) fn parse_head(
    data: &Value,
    head: &str,
) -> (Result<Vec<CheckState>, String>, Result<Vec<Thread>, String>) {
    let pr = &data["repository"]["pullRequest"];
    let at = pr["headRefOid"].as_str().unwrap_or_default();
    if !same(at, head) {
        let why = format!(
            "the pull request moved on from {} to {}",
            short(head),
            short(at)
        );
        return (Err(why.clone()), Err(why));
    }
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let checks = if !commit["oid"].as_str().is_some_and(|oid| same(oid, head)) {
        Err("GitHub reports no checks for the head yet".to_owned())
    } else if commit["statusCheckRollup"]["contexts"]["pageInfo"]["hasNextPage"] == true {
        Err("the head has more than 100 checks, more than this agent reads".to_owned())
    } else {
        Ok(parse_checks(
            &commit["statusCheckRollup"]["contexts"]["nodes"],
        ))
    };
    let threads = if pr["reviewThreads"]["pageInfo"]["hasNextPage"] == true {
        Err("the pull request has more than 100 review threads, more than this agent reads".into())
    } else {
        Ok(pr["reviewThreads"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| Thread {
                resolved: t["isResolved"].as_bool() == Some(true),
                author: t["comments"]["nodes"][0]["author"]["login"]
                    .as_str()
                    .map(str::to_owned),
            })
            .collect())
    };
    (checks, threads)
}

/// One approval request, checked and answered with the agent's GitHub account.
pub(crate) struct Approving<'a> {
    pub hub: &'a dyn ReviewHub,
    pub reviewer: &'a dyn PeerReviewer,
    pub offer: &'a ResolvedOffer,
    pub policy: &'a ApprovePolicy,
    /// The requester's name, and its endpoint id.
    pub requester: &'a str,
    pub requester_id: &'a str,
    /// The GitHub login it approves as.
    pub login: &'a str,
    /// Its approvals for the requester and repository in the last hour.
    pub recent: usize,
}

/// What checking a request found: each condition, and its own review if one ran.
#[derive(Debug, Clone, Default)]
pub(crate) struct Checked {
    pub facts: Facts,
    pub review: Option<ReviewAnswer>,
}

impl Approving<'_> {
    /// Checks `ask`'s conditions, cheapest first and its own review last; with `stop`, only
    /// up to the first that fails (an automatic approval stops there).
    pub(crate) async fn check(&self, ask: &ApproveAsk, stop: bool) -> Checked {
        let mut checked = Checked::default();
        let facts = &mut checked.facts;
        match check_pull(self.hub, &ask.review_ask()).await {
            Ok(pull) => facts.set(
                Condition::Requester,
                Ok(format!(
                    "{} may ask; GitHub reports head {}",
                    self.requester,
                    short(&pull.head)
                )),
            ),
            Err(error) => {
                // Nothing else is about the head the request names.
                facts.set(Condition::Requester, Err(format!("{error:#}")));
                return checked;
            }
        }
        facts.set(Condition::Hourly, hourly_hold(self.recent, self.policy));
        if stop && facts.get(Condition::Hourly).is_some_and(Result::is_err) {
            return checked;
        }
        facts.set(Condition::Paths, self.paths(ask).await);
        if stop && facts.get(Condition::Paths).is_some_and(Result::is_err) {
            return checked;
        }
        let (checks, threads) = self.head(ask).await;
        facts.set(Condition::Checks, checks);
        facts.set(Condition::Threads, threads);
        if stop
            && [Condition::Checks, Condition::Threads]
                .iter()
                .any(|c| facts.get(*c).is_some_and(Result::is_err))
        {
            return checked;
        }
        facts.set(Condition::Evidence, self.evidence(ask).await);
        if stop && facts.get(Condition::Evidence).is_some_and(Result::is_err) {
            return checked;
        }
        let review = self.review(ask).await;
        checked.facts.set(Condition::Review, review_holds(&review));
        checked.review = Some(review);
        checked
    }

    async fn paths(&self, ask: &ApproveAsk) -> Result<String, String> {
        let mut files = Vec::new();
        let mut complete = false;
        for page in 1..=MAX_FILE_PAGES {
            let endpoint = format!(
                "repos/{}/pulls/{}/files?per_page=100&page={page}",
                ask.repo, ask.number
            );
            let listed = self
                .hub
                .rest("GET", &endpoint, None)
                .await
                .map_err(|e| format!("GitHub didn't list the changed files: {e:#}"))?;
            let listed = listed.as_array().cloned().unwrap_or_default();
            let full = listed.len() == 100;
            files.extend(listed.iter().filter_map(|f| {
                Some(ChangedFile {
                    path: f["filename"].as_str()?.to_owned(),
                    previous: f["previous_filename"].as_str().map(str::to_owned),
                    lines: f["additions"].as_u64().unwrap_or(0)
                        + f["deletions"].as_u64().unwrap_or(0),
                })
            }));
            if !full {
                complete = true;
                break;
            }
        }
        paths_hold(&files, complete, self.policy)
    }

    async fn head(&self, ask: &ApproveAsk) -> (Result<String, String>, Result<String, String>) {
        let data = match self
            .hub
            .graphql(HEAD_QUERY, head_variables(&ask.repo, ask.number))
            .await
        {
            Ok(data) => data,
            Err(error) => {
                let why = format!("GitHub didn't report the head's checks: {error:#}");
                return (Err(why.clone()), Err(why));
            }
        };
        let (checks, threads) = parse_head(&data, &ask.head);
        (
            checks.and_then(|checks| checks_hold(&checks)),
            threads.and_then(|threads| threads_hold(&threads, self.login)),
        )
    }

    async fn evidence(&self, ask: &ApproveAsk) -> Result<String, String> {
        let mut in_head = BTreeMap::new();
        for work in &ask.work {
            let Some(commit) = work.evidence.git.as_ref().and_then(|g| g.commit.clone()) else {
                continue;
            };
            if !commit_ok(&commit) || in_head.contains_key(&commit) {
                continue;
            }
            let endpoint = format!("repos/{}/compare/{commit}...{}", ask.repo, ask.head);
            let contained = match self.hub.rest("GET", &endpoint, None).await {
                Ok(compared) => matches!(compared["status"].as_str(), Some("ahead" | "identical")),
                Err(_) => false,
            };
            in_head.insert(commit, contained);
        }
        evidence_hold(ask, self.requester_id, &in_head)
    }

    /// Its own review of the head: the one it posted already, else a new one.
    async fn review(&self, ask: &ApproveAsk) -> ReviewAnswer {
        if let Some(review) = self.posted_review(ask).await {
            return review;
        }
        self.reviewer.review(self.offer, &ask.review_ask()).await
    }

    async fn posted_review(&self, ask: &ApproveAsk) -> Option<ReviewAnswer> {
        let endpoint = format!(
            "repos/{}/pulls/{}/reviews?per_page=100",
            ask.repo, ask.number
        );
        let reviews = self.hub.rest("GET", &endpoint, None).await.ok()?;
        let review = reviews.as_array()?.iter().rev().find(|r| {
            r["user"]["login"]
                .as_str()
                .is_some_and(|l| same(l, self.login))
                && r["commit_id"].as_str().is_some_and(|c| same(c, &ask.head))
                && matches!(r["state"].as_str(), Some("COMMENTED" | "CHANGES_REQUESTED"))
        })?;
        let changes = review["state"] == "CHANGES_REQUESTED"
            || review["body"]
                .as_str()
                .is_some_and(|b| b.starts_with("**Changes requested.**"));
        Some(ReviewAnswer {
            outcome: if changes {
                ReviewOutcome::ChangesRequested
            } else {
                ReviewOutcome::Commented
            },
            url: review["html_url"].as_str().map(str::to_owned),
            head: Some(ask.head.clone()),
            engine: self.offer.offer.engine.to_string(),
            model: self.offer.offer.model.clone(),
            login: Some(self.login.to_owned()),
            ..ReviewAnswer::default()
        })
    }

    /// Posts a review of `ask`'s head with `body`, once GitHub still reports that head: an
    /// APPROVE, or with `comment` a COMMENT (#1209). The review's link.
    pub(crate) async fn approve(
        &self,
        ask: &ApproveAsk,
        body: &str,
        comment: bool,
    ) -> Result<String> {
        check_pull(self.hub, &ask.review_ask()).await?;
        let event = if comment { "COMMENT" } else { "APPROVE" };
        let posted = self
            .hub
            .rest(
                "POST",
                &format!("repos/{}/pulls/{}/reviews", ask.repo, ask.number),
                Some(json!({ "commit_id": ask.head, "event": event, "body": body })),
            )
            .await?;
        Ok(posted["html_url"]
            .as_str()
            .map_or_else(|| ask.url.clone(), str::to_owned))
    }

    /// Answers an automatic approval request: checks every condition and, when all hold and
    /// `still_on` says the owner's policy still does, approves, or with the owner's
    /// comment-only mode comments (#1209). Declines name the condition. `by` is this agent's
    /// name.
    pub(crate) async fn auto(
        &self,
        ask: &ApproveAsk,
        by: &str,
        still_on: impl Fn() -> bool,
    ) -> ApproveAnswer {
        let mode = ApproveMode::Auto;
        let checked = self.check(ask, true).await;
        let review = checked.review.as_ref();
        if let Err(decline) = decide(&checked.facts) {
            return ApproveAnswer::declined_at(mode, &decline).with_review(review);
        }
        if !still_on() {
            let decline = Decline::new(
                Condition::Requester,
                "its owner turned approving off meanwhile",
            );
            return ApproveAnswer::declined_at(mode, &decline).with_review(review);
        }
        let comment = self.policy.comment_only;
        let (owner, facts) = (self.login, &checked.facts);
        let body = automated_body(owner, by, self.requester, ask, facts, review, comment);
        self.post(mode, ask, &body, review, comment).await
    }

    /// Posts the approval, or with `comment` the comment: the answer for the boss.
    pub(crate) async fn post(
        &self,
        mode: ApproveMode,
        ask: &ApproveAsk,
        body: &str,
        review: Option<&ReviewAnswer>,
        comment: bool,
    ) -> ApproveAnswer {
        match self.approve(ask, body, comment).await {
            Ok(url) => ApproveAnswer {
                outcome: if comment {
                    ApproveOutcome::Declined
                } else {
                    ApproveOutcome::Approved
                },
                mode,
                reason: comment.then(|| {
                    "every condition held; its owner has it post automatic decisions as a \
                     comment, not an approval (comment-only)"
                        .to_owned()
                }),
                url: Some(url),
                head: Some(ask.head.clone()),
                login: Some(self.login.to_owned()),
                commented: comment,
                ..ApproveAnswer::default()
            }
            .with_review(review),
            Err(error) => ApproveAnswer::failed(mode, format!("{error:#}")).with_review(review),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        FakeHub, FakeReviewer, approve_ask, auto, graph, names, resolved, store,
    };
    use super::*;

    struct Setup {
        hub: FakeHub,
        reviewer: FakeReviewer,
        offer: ResolvedOffer,
        policy: ApprovePolicy,
        boss: iroh::SecretKey,
        recent: usize,
    }

    impl Setup {
        fn new() -> Self {
            Self {
                hub: FakeHub::green(),
                reviewer: FakeReviewer::new(ReviewOutcome::Commented),
                offer: resolved(),
                policy: auto(),
                boss: iroh::SecretKey::generate(),
                recent: 0,
            }
        }

        async fn run(&self, ask: &ApproveAsk) -> ApproveAnswer {
            let requester_id = self.boss.public().to_string();
            let approving = Approving {
                hub: &self.hub,
                reviewer: &self.reviewer,
                offer: &self.offer,
                policy: &self.policy,
                requester: "boss",
                requester_id: &requester_id,
                login: "ada-bot",
                recent: self.recent,
            };
            approving.auto(ask, "ada", || true).await
        }
    }

    #[tokio::test]
    async fn all_conditions_holding_approves_with_the_peers_account_and_an_explaining_body() {
        let setup = Setup::new();
        let ask = approve_ask(&setup.boss);
        let answer = setup.run(&ask).await;
        assert_eq!(answer.outcome, ApproveOutcome::Approved, "{answer:?}");
        assert_eq!(answer.login.as_deref(), Some("ada-bot"));
        assert_eq!(answer.head.as_deref(), Some("abc123"));
        assert_eq!(
            answer.url.as_deref(),
            Some("https://github.com/acme/app/pull/7#pullrequestreview-9")
        );
        assert_eq!(answer.model.as_deref(), Some("claude-opus-5.5"));
        let posted = setup.hub.posted();
        assert_eq!(posted.len(), 1, "one review, the approval");
        assert_eq!(posted[0]["event"], "APPROVE");
        assert_eq!(posted[0]["commit_id"], "abc123", "the exact head");
        let body = posted[0]["body"].as_str().unwrap();
        // Marked as automated (#1209), so that readers and audits tell it from a person's.
        assert!(
            body.starts_with("Automated approval by Proofkin for ada-bot: its conditions held."),
            "{body}"
        );
        for said in [
            "No person decided this: ada's Proofkin agent checked every condition its owner \
             set, by code, on head abc123 of acme/app#7, for boss's Proofkin agent",
            "2. required checks: 1 required checks passed (test), 1 check run",
            "3. review threads: none unresolved",
            "4. its review: its review with claude-opus-5.5, code-review found nothing blocking",
            "5. paths and size: 12 lines changed in 1 file (limit 1000)",
            "6. hourly limit: 0 of 10",
            "7. Proofkin evidence: run 20260101-000000-abcde: 1 signed step (impl) verified",
            // The evidence, linked.
            "- The head checked: https://github.com/acme/app/commit/abc123\n",
            "- Its checks: https://github.com/acme/app/commit/abc123/checks\n",
            "- Model and skill: claude-opus-5.5, code-review, its review: \
             https://github.com/acme/app/pull/7#pullrequestreview-1\n",
            "- Signed work of step impl, by worker: https://github.com/acme/app/commit/c0ffee\n",
            "- Evidence run: 20260101-000000-abcde\n",
            "never waives a condition",
        ] {
            assert!(body.contains(said), "{said:?} in:\n{body}");
        }
        assert!(!body.contains("Posted as a comment"), "{body}");
        assert_eq!(*setup.reviewer.reviews.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn comment_only_posts_a_comment_never_an_approval() {
        let mut setup = Setup::new();
        setup.policy.comment_only = true;
        let ask = approve_ask(&setup.boss);
        let answer = setup.run(&ask).await;
        // Every condition held, yet no approval came of it.
        assert_eq!(answer.outcome, ApproveOutcome::Declined, "{answer:?}");
        assert!(answer.commented);
        assert_eq!(answer.mode, ApproveMode::Auto);
        assert!(
            answer.reason.as_deref().unwrap().contains("comment-only"),
            "{answer:?}"
        );
        assert_eq!(
            answer.url.as_deref(),
            Some("https://github.com/acme/app/pull/7#pullrequestreview-9"),
            "the comment's link"
        );
        assert_eq!(answer.head.as_deref(), Some("abc123"));
        let posted = setup.hub.posted();
        assert_eq!(posted.len(), 1, "one review, the comment");
        assert_eq!(posted[0]["event"], "COMMENT");
        assert!(posted.iter().all(|p| p["event"] != "APPROVE"));
        let body = posted[0]["body"].as_str().unwrap();
        assert!(
            body.starts_with("Automated approval by Proofkin for ada-bot: its conditions held."),
            "{body}"
        );
        assert!(
            body.contains("Posted as a comment, not an approval"),
            "{body}"
        );
        assert!(body.contains("7. Proofkin evidence"), "{body}");
        // A failing condition still declines without posting anything.
        let mut setup = Setup::new();
        setup.policy.comment_only = true;
        setup.hub.graph = graph("abc123", &[("test", true, "FAILURE")], &[]);
        let answer = setup.run(&approve_ask(&setup.boss)).await;
        assert_eq!(answer.condition, Some(2));
        assert!(!answer.commented);
        assert!(setup.hub.posted().is_empty());
        // Comment-only is for automatic decisions: an owner's own answer approves.
        let (_dir, mut store) = store();
        store
            .set_reviews("acme/app", true, &names(&["boss"]), None, None)
            .unwrap();
        let asking = ApprovePolicy {
            mode: ApproveMode::Ask,
            comment_only: true,
            ..ApprovePolicy::default()
        };
        let error = store
            .set_approve("acme/app", &names(&["boss"]), asking)
            .unwrap_err();
        assert!(format!("{error}").contains("comment-only"), "{error}");
        let commenting = ApprovePolicy {
            comment_only: true,
            ..auto()
        };
        store
            .set_approve("acme/app", &names(&["boss"]), commenting)
            .unwrap();
        let infos = store.reviews_for("boss", &[], Some(("github.com", "ada-bot")));
        assert!(
            infos[0].comment_only,
            "announced, so that the boss asks it last"
        );
    }

    #[tokio::test]
    async fn a_failing_condition_declines_before_any_approval_or_model_review() {
        // Checks failed on the head: no review runs, nothing is posted.
        let mut setup = Setup::new();
        setup.hub.graph = graph("abc123", &[("test", true, "FAILURE")], &[]);
        let ask = approve_ask(&setup.boss);
        let answer = setup.run(&ask).await;
        assert_eq!(answer.outcome, ApproveOutcome::Declined);
        assert_eq!(answer.condition, Some(2));
        assert!(answer.reason.as_deref().unwrap().contains("test failed"));
        assert!(setup.hub.posted().is_empty());
        assert_eq!(*setup.reviewer.reviews.lock().unwrap(), 0);

        // The head moved on: condition 1.
        let mut setup = Setup::new();
        setup.hub.head = "def456".into();
        let answer = setup.run(&approve_ask(&setup.boss)).await;
        assert_eq!(answer.condition, Some(1));
        assert!(answer.reason.unwrap().contains("moved on"));

        // The hourly limit: condition 6.
        let mut setup = Setup::new();
        setup.recent = 10;
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(6)
        );

        // A workflow change: condition 5.
        let mut setup = Setup::new();
        setup.hub.files = json!([{"filename": ".github/workflows/ci.yml", "additions": 1}]);
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(5)
        );

        // Another's unresolved thread: condition 3.
        let mut setup = Setup::new();
        setup.hub.graph = graph("abc123", &[("test", true, "SUCCESS")], &[(false, "bob")]);
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(3)
        );

        // The signed commit isn't in the head: condition 7.
        let mut setup = Setup::new();
        setup.hub.compare = "diverged";
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(7)
        );

        // Its own review requested changes: condition 4, and the model can't approve.
        let mut setup = Setup::new();
        setup.reviewer = FakeReviewer::new(ReviewOutcome::ChangesRequested);
        let answer = setup.run(&approve_ask(&setup.boss)).await;
        assert_eq!(answer.condition, Some(4));
        assert_eq!(
            answer.review_url.as_deref(),
            Some("https://github.com/acme/app/pull/7#pullrequestreview-1")
        );
        assert!(setup.hub.posted().is_empty());

        // Its review of this head, posted already, counts without another model run.
        let mut setup = Setup::new();
        setup.hub.reviews = json!([{"user": {"login": "ada-bot"}, "commit_id": "abc123",
            "state": "CHANGES_REQUESTED", "html_url": "https://github.com/acme/app/pull/7#r-3"}]);
        let answer = setup.run(&approve_ask(&setup.boss)).await;
        assert_eq!(answer.condition, Some(4));
        assert_eq!(*setup.reviewer.reviews.lock().unwrap(), 0);

        // Approving turned off meanwhile: nothing is posted.
        let setup = Setup::new();
        let requester_id = setup.boss.public().to_string();
        let approving = Approving {
            hub: &setup.hub,
            reviewer: &setup.reviewer,
            offer: &setup.offer,
            policy: &setup.policy,
            requester: "boss",
            requester_id: &requester_id,
            login: "ada-bot",
            recent: 0,
        };
        let answer = approving
            .auto(&approve_ask(&setup.boss), "ada", || false)
            .await;
        assert_eq!(answer.outcome, ApproveOutcome::Declined);
        assert!(answer.reason.unwrap().contains("turned approving off"));
        assert!(setup.hub.posted().is_empty());
    }
}
