//! The issues that continue a full one: one with GitHub's maximum of sub-issues.

use super::*;

impl Tracker {
    /// Follows `chain` from its last issue to the one that continues it (see
    /// [`Tracker::continuation`]) while the last has its [`MAX_SUB_ISSUES`]; `problems`
    /// say what couldn't be looked up.
    pub(super) async fn follow_continuations(
        &self,
        chain: &mut Vec<Issue>,
        problems: &mut Vec<String>,
    ) {
        while chain.len() < MAX_CONTINUATIONS
            && let Some(last) = chain.last()
            && last.summary.1 >= MAX_SUB_ISSUES
        {
            let n = last.number;
            match self.continuation(n).await {
                Ok(Some(next)) if chain.iter().all(|i| i.number != next.number) => {
                    chain.push(next);
                }
                Ok(_) => break,
                Err(e) => {
                    problems.push(format!("looking for the issue that continues #{n}: {e:#}"));
                    break;
                }
            }
        }
    }

    /// Continues the last issue of `chain`, which GitHub said has its [`MAX_SUB_ISSUES`]:
    /// with the issue that continues it (see [`Tracker::continuation`]), and the ones that
    /// continue that in turn while they are full too, else with a new one (see
    /// [`Tracker::make_continuation`]). Whether `chain` ends with an issue that has room
    /// now; `problems` say why not. One run at a time, so runs don't make one each.
    pub(super) async fn continue_chain(
        &self,
        chain: &mut Vec<Issue>,
        problems: &mut Vec<String>,
    ) -> bool {
        let _one_at_a_time = CONTINUING.lock().await;
        while chain.len() < MAX_CONTINUATIONS {
            let Some(full) = chain.last().cloned() else {
                return false;
            };
            let next = match self.continuation(full.number).await {
                Ok(Some(next)) if chain.iter().all(|i| i.number != next.number) => next,
                Ok(_) => match self.make_continuation(&full, problems).await {
                    Ok(next) => next,
                    Err(e) => {
                        problems.push(format!(
                            "continuing #{}, which has GitHub's maximum of {MAX_SUB_ISSUES} \
                             sub-issues: {e:#}",
                            full.number
                        ));
                        return false;
                    }
                },
                Err(e) => {
                    problems.push(format!(
                        "looking for the issue that continues #{}: {e:#}",
                        full.number
                    ));
                    return false;
                }
            };
            let room = next.summary.1 < MAX_SUB_ISSUES;
            chain.push(next);
            if room {
                return true;
            }
        }
        let first = chain.first().map(|i| i.number).unwrap_or_default();
        problems.push(format!(
            "#{first} is continued in {MAX_CONTINUATIONS} issues, each with GitHub's maximum \
             of {MAX_SUB_ISSUES} sub-issues"
        ));
        false
    }

    /// The issue that continues issue `n` of the tracker repository: the one the newest
    /// comment on `n` with the [`CONTINUED_IN`] marker names, if the account or someone
    /// who can push to the repository wrote it (so no one else can move a run's issues);
    /// none if there is none, or that issue is gone.
    async fn continuation(&self, n: u64) -> Result<Option<Issue>> {
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let mut before = Value::Null;
        for _ in 0..MAX_COMMENT_PAGES {
            let vars = json!({ "owner": owner, "name": name, "number": n, "before": before });
            let data = self.api.graphql(CONTINUATION_QUERY, vars).await?.ok()?;
            let comments = data
                .pointer("/repository/issue/comments")
                .with_context(|| format!("GitHub didn't return the comments on #{n}"))?;
            let nodes = comments.get("nodes").and_then(Value::as_array);
            // The newest first.
            let named = nodes.into_iter().flatten().rev().find_map(|c| {
                let by = c.get("authorAssociation").and_then(Value::as_str);
                let trusted = c.get("viewerDidAuthor").and_then(Value::as_bool) == Some(true)
                    || matches!(by, Some("OWNER" | "MEMBER" | "COLLABORATOR"));
                let body = c.get("body").and_then(Value::as_str);
                body.filter(|_| trusted).and_then(continued_in)
            });
            if let Some(m) = named {
                let (mut found, _) = self.find_issues(&[m]).await?;
                return Ok(found.remove(&m));
            }
            let page = |key: &str| comments.pointer(&format!("/pageInfo/{key}")).cloned();
            before = page("startCursor").unwrap_or(Value::Null);
            if page("hasPreviousPage") != Some(Value::Bool(true)) || before.is_null() {
                break;
            }
        }
        Ok(None)
    }

    /// Makes the issue that continues `full`, which has its [`MAX_SUB_ISSUES`]: titled like
    /// it with "(continued)", saying it continues it (with the [`CONTINUES`] marker), with
    /// its labels and issue type, and on the board in its status. A comment on `full` then
    /// names it (with the [`CONTINUED_IN`] marker), for later runs. `problems` say what
    /// it couldn't be given.
    async fn make_continuation(&self, full: &Issue, problems: &mut Vec<String>) -> Result<Issue> {
        let n = full.number;
        let (labels, issue_type) = self.issue_marks(&full.id).await.unwrap_or_else(|e| {
            problems.push(format!("reading the labels and type of #{n}: {e:#}"));
            (Vec::new(), None)
        });
        let title = full.title.trim();
        let title = title.strip_suffix(" (continued)").unwrap_or(title);
        let continued = NewIssue {
            title: format!("{} (continued)", clip(title, 200)),
            body: format!(
                "Continues #{n}, which has GitHub's maximum of {MAX_SUB_ISSUES} \
                 sub-issues.\n\n{CONTINUES}{n} -->"
            ),
            labels,
            issue_type,
            ..NewIssue::default()
        };
        let (made, refused) = self.create(std::slice::from_ref(&continued)).await;
        let mut issue = made.into_iter().next().context("GitHub made no issue")??;
        let m = issue.number;
        if let Some(why) = refused {
            problems.push(format!(
                "#{m} has none of the labels and type of #{n}: GitHub refused them: {why}"
            ));
        }
        let said = format!(
            "Continued in #{m}: this issue has GitHub's maximum of {MAX_SUB_ISSUES} \
             sub-issues.\n\n{CONTINUED_IN}{m} -->"
        );
        let comment = op(
            "addComment",
            "AddCommentInput",
            json!({ "subjectId": full.id, "body": said }),
        );
        if let Some(Err(e)) = self.run_ops("Continued", vec![comment]).await.pop() {
            problems.push(format!("saying on #{n} that #{m} continues it: {e:#}"));
        }
        if self.board.is_some() {
            match self.board_add(std::slice::from_ref(&issue.id)).await.pop() {
                Some(Ok(item)) => {
                    let status = full.status.as_deref();
                    if let Some(set) = status.and_then(|s| self.status_named_op(&item, s)) {
                        match self.run_ops("ContinuedStatus", vec![set]).await.pop() {
                            Some(Err(e)) => {
                                problems.push(format!("setting the status of #{m}: {e:#}"));
                            }
                            _ => issue.status.clone_from(&full.status),
                        }
                    }
                    issue.item = Some(item);
                }
                Some(Err(e)) => problems.push(format!("putting #{m} on the board: {e:#}")),
                None => {}
            }
        }
        Ok(issue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config, done, problems};
    use crate::tracker::tracking::start_with;

    /// Issue `n`, "Small findings", and its sub-issues `subs`, closed: GitHub's maximum of
    /// 100 (#434).
    fn full_issue(n: u64, subs: std::ops::RangeInclusive<u64>) -> Vec<FakeIssue> {
        let full = FakeIssue {
            number: n,
            title: "Small findings".into(),
            open: true,
            body: "Small findings, one sub-issue each.".into(),
            ..FakeIssue::default()
        };
        let subs = subs.map(|number| FakeIssue {
            number,
            title: format!("Finding {number}"),
            body: format!("Finding {number}."),
            parent: Some(n),
            ..FakeIssue::default()
        });
        std::iter::once(full).chain(subs).collect()
    }

    /// The issues `fake` looked for the continuations of, in order.
    fn looked_up(fake: &Fake) -> Vec<Value> {
        let calls = fake.calls("Continuation");
        calls.iter().map(|c| c["number"].clone()).collect()
    }

    /// A run tracked on an issue with GitHub's maximum of 100 sub-issues (#434) makes the
    /// issue that continues it, once: titled like it with "(continued)", saying so with a
    /// marker, with its labels and type, on the board in its status, and named in a comment
    /// on it. The step issues GitHub refused under the full issue go under the new one, as
    /// does a named step issue, and the run is tracked there; it stays open.
    #[tokio::test]
    async fn a_full_run_issue_is_continued_once_and_the_refused_step_issues_go_there() {
        let mut issues = full_issue(10, 11..=110);
        issues[0].labels = vec!["LA-findings".into()];
        issues[0].issue_type = Some("IT-Task".into());
        issues[0].item = Some("PVTI10".into());
        issues[0].status = Some("Todo".into());
        issues.push(FakeIssue {
            number: 111,
            title: "Document it".into(),
            open: true,
            body: "The tracker's docs.".into(),
            ..FakeIssue::default()
        });
        let fake = Fake::with(&issues);
        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(dir.path(), "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        config().save(&profile.tracker_path()).unwrap();
        let text = "track: acme/full#10\n\
                    notes @worker Write the release notes\n\
                    check after notes @worker Check them\n\
                    docs after notes @worker issue=#111 Document it";
        let plan = Plan::parse(text).unwrap();
        let (store, repo) = Slot::for_plan(&profile, &plan).unwrap().unwrap();
        assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
        assert_eq!(repo.repo, "acme/full");
        let tracking = start_with(fake.clone(), repo, &plan, "r1", "boss", Some(store))
            .await
            .unwrap();
        assert!(problems(&tracking).is_empty(), "{:?}", problems(&tracking));
        let continued: Vec<Value> = fake
            .calls("createIssue")
            .into_iter()
            .filter(|c| c["title"] == "Small findings (continued)")
            .collect();
        assert_eq!(continued.len(), 1, "{continued:?}");
        assert_eq!(
            continued[0]["body"],
            "Continues #10, which has GitHub's maximum of 100 sub-issues.\n\n\
             <!-- proofkin:continues #10 -->"
        );
        assert_eq!(continued[0]["labelIds"], json!(["LA-findings"]));
        assert_eq!(continued[0]["issueTypeId"], "IT-Task");
        assert!(continued[0].get("parentIssueId").is_none());
        let statuses: Vec<Value> = fake
            .calls("updateProjectV2ItemFieldValue")
            .iter()
            .filter(|c| c["itemId"] == "PVTI112")
            .filter_map(|c| c.pointer("/value/singleSelectOptionId").cloned())
            .collect();
        // In the full issue's status, then in progress while the run is on it.
        assert_eq!(statuses, [json!("o-todo"), json!("o-prog")]);
        {
            let issues = fake.issues.lock().unwrap();
            assert_eq!(
                issues[&10].comments,
                [(
                    "Continued in #112: this issue has GitHub's maximum of 100 sub-issues.\n\n\
                     <!-- proofkin:continued-in #112 -->"
                        .to_owned(),
                    true
                )]
            );
            for step in ["notes", "check", "docs"] {
                let n = tracking.tracked.steps[step].number;
                assert_eq!(issues[&n].parent, Some(112), "{step}");
            }
            assert_eq!(
                issues.values().filter(|i| i.parent == Some(10)).count(),
                100
            );
        }
        assert_eq!(tracking.tracked.steps["docs"].number, 111);
        assert_eq!(tracking.tracked.issue.as_ref().unwrap().number, 112);
        assert_eq!(tracking.tracked.continues, Some(10));
        assert_eq!(
            tracking.tracked.describe()[0],
            "tracked on GitHub: issue #112, which continues #10 (full), a sub-issue per step \
             (https://github.com/acme/app/issues/112), on the board \
             https://github.com/users/alice/projects/4"
        );

        // A run that passed leaves it open, back in its status, and says why.
        let mut states = BTreeMap::new();
        for step in ["notes", "check", "docs"] {
            tracking.update(step, &done("worker", None));
            states.insert(step.to_owned(), done("worker", None));
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        assert!(fake.open(112) && fake.status(112).as_deref() == Some("Todo"));
        assert!(
            fake.calls("closeIssue")
                .iter()
                .all(|c| c["issueId"] != "I112")
        );
        let end = fake
            .calls("addComment")
            .into_iter()
            .rfind(|c| c["subjectId"] == "I112")
            .unwrap();
        let end = end["body"].as_str().unwrap();
        assert!(
            end.ends_with("and this one continues #10, so it may hold other work."),
            "{end}"
        );
    }

    /// A later run tracked on the full issue (#434) finds the issue that continues it by the
    /// marker in the newest comment on it that the account (or someone who can push to the
    /// repository) wrote, before it makes any issue: its step issue goes under that one,
    /// which the run is tracked on, and it makes no other. Someone else's marker is not
    /// followed.
    #[tokio::test]
    async fn a_later_run_finds_the_continuation_by_its_comment_and_makes_none() {
        let mut issues = full_issue(10, 11..=110);
        issues[0].comments = vec![
            (format!("Continued in #111.\n\n{CONTINUED_IN}111 -->"), true),
            (format!("Moved.\n\n{CONTINUED_IN}7 -->"), false),
        ];
        issues.push(FakeIssue {
            number: 111,
            title: "Small findings (continued)".into(),
            open: true,
            body: format!("Continues #10.\n\n{CONTINUES}10 -->"),
            ..FakeIssue::default()
        });
        issues.push(FakeIssue {
            number: 7,
            title: "Someone else's".into(),
            open: true,
            body: "Not this one.".into(),
            ..FakeIssue::default()
        });
        let fake = Fake::with(&issues);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/continued".into(),
            ..config()
        };
        let plan = Plan::parse("track: #10\nnotes @worker Write the release notes").unwrap();
        let tracking = start_with(fake.clone(), repo, &plan, "r2", "boss", None)
            .await
            .unwrap();
        assert!(problems(&tracking).is_empty(), "{:?}", problems(&tracking));
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 1, "{created:?}");
        assert_eq!(created[0]["parentIssueId"], "I111");
        assert_eq!(tracking.tracked.issue.as_ref().unwrap().number, 111);
        assert_eq!(tracking.tracked.continues, Some(10));
        assert_eq!(looked_up(&fake), [json!(10)]);
        assert_eq!(fake.issues.lock().unwrap()[&10].comments.len(), 2);
        assert!(fake.calls("addSubIssue").is_empty());
    }

    /// A continuation with GitHub's maximum of sub-issues too (#434) is continued in turn:
    /// in a new issue titled like the first, which a later run then follows to through
    /// both comments.
    #[tokio::test]
    async fn a_full_continuation_is_followed_to_the_next_one() {
        let mut issues = full_issue(10, 11..=110);
        issues[0].comments = vec![(format!("{CONTINUED_IN}111 -->"), true)];
        let mut next = full_issue(111, 112..=211);
        next[0].title = "Small findings (continued)".into();
        issues.extend(next);
        let fake = Fake::with(&issues);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = || TrackerConfig {
            repo: "acme/chain".into(),
            ..config()
        };
        let plan = Plan::parse("track: #10\nnotes @worker Write the release notes").unwrap();
        let first = start_with(fake.clone(), repo(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert!(problems(&first).is_empty(), "{:?}", problems(&first));
        let created = fake.calls("createIssue");
        let continued: Vec<&Value> = created
            .iter()
            .filter(|c| c["title"] == "Small findings (continued)")
            .collect();
        assert_eq!(continued.len(), 1, "{created:?}");
        assert!(
            continued[0]["body"]
                .as_str()
                .unwrap()
                .starts_with("Continues #111, which has GitHub's maximum of 100 sub-issues."),
            "{}",
            continued[0]["body"]
        );
        assert_eq!(first.tracked.issue.as_ref().unwrap().number, 212);
        assert_eq!(first.tracked.continues, Some(10));
        assert_eq!(fake.issues.lock().unwrap()[&213].parent, Some(212));
        let said = fake.issues.lock().unwrap()[&111].comments.clone();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].0.ends_with("<!-- proofkin:continued-in #212 -->"),
            "{said:?}"
        );

        let plan = Plan::parse("track: #10\ncheck @worker Check the release notes").unwrap();
        let looked = looked_up(&fake).len();
        let later = start_with(fake.clone(), repo(), &plan, "r2", "boss", None)
            .await
            .unwrap();
        assert!(problems(&later).is_empty(), "{:?}", problems(&later));
        assert_eq!(looked_up(&fake)[looked..], [json!(10), json!(111)]);
        let made = fake.calls("createIssue")[created.len()..].to_vec();
        assert_eq!(made.len(), 1, "{made:?}");
        assert_eq!(made[0]["parentIssueId"], "I212");
        assert_eq!(later.tracked.issue.as_ref().unwrap().number, 212);
        assert_eq!(later.tracked.continues, Some(10));
    }
}
