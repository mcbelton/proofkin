//! Filing an issue for a lead session.

use super::*;

/// An issue a lead session files (see [`Tracker::file_issue`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueToFile {
    pub title: String,
    pub body: String,
    /// `Bug`, `Feature` or `Task`: its label and issue type.
    pub kind: Kind,
    /// The issue it is a sub-issue of, in the tracker repository.
    pub parent: Option<u64>,
    /// More labels, by name; those the repository lacks are made.
    pub labels: Vec<String>,
}

/// An issue [`Tracker::file_issue`] made, its status on the board, and what it couldn't
/// do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Filed {
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub status: Option<String>,
    pub problems: Vec<String>,
}

impl Tracker {
    /// Files an issue: assigned to the account, with its kind's label and issue type and
    /// its other labels, a sub-issue of its parent, and on the board as ready to do. Fails
    /// if the parent doesn't exist or GitHub makes no issue; what else couldn't be done is
    /// in its problems.
    pub async fn file_issue(&self, issue: &IssueToFile) -> Result<Filed> {
        let parent = match issue.parent {
            Some(n) => Some(
                self.issues(&[n])
                    .await?
                    .remove(&n)
                    .with_context(|| format!("there is no issue #{n}"))?
                    .id,
            ),
            None => None,
        };
        let mut problems = Vec::new();
        let marks = self.marks(Some(issue.kind), &mut problems).await;
        let mut labels: Vec<String> = marks.label.into_iter().collect();
        for name in &issue.labels {
            let name = name.trim();
            if name.is_empty() || name.eq_ignore_ascii_case(kind_label(issue.kind).0) {
                continue;
            }
            match self.label_id(name, "ededed", "").await {
                Ok(id) if !labels.contains(&id) => labels.push(id),
                Ok(_) => {}
                Err(e) => problems.push(format!("the issue has no label `{name}`: {e:#}")),
            }
        }
        let new = NewIssue {
            title: issue.title.clone(),
            body: issue.body.clone(),
            parent,
            labels,
            issue_type: marks.run_type,
        };
        let (mut made, refused) = self.create(std::slice::from_ref(&new)).await;
        if let Some(why) = refused {
            problems.push(format!(
                "GitHub refused the issue's labels and type, so it has none: {why}"
            ));
        }
        let made = made
            .pop()
            .context("GitHub made no issue")?
            .map_err(|e| anyhow!("GitHub made no issue: {}", refusal(&e)))?;
        let mut status = None;
        match (&self.board, &self.board_problem) {
            (Some(board), _) => match self.board_add(std::slice::from_ref(&made.id)).await.pop() {
                Some(Ok(item)) => match self.status_op(&item, Status::Todo) {
                    Some(op) => match self.run_ops("FiledStatus", vec![op]).await.pop() {
                        Some(Ok(_)) => {
                            status = board
                                .status
                                .as_ref()
                                .and_then(|f| f.option_name(Status::Todo));
                        }
                        Some(Err(e)) => problems.push(format!("its status: {e:#}")),
                        None => {}
                    },
                    None => problems.push(format!(
                        "the board {} has no status for work ready to do",
                        board.title
                    )),
                },
                Some(Err(e)) => problems.push(format!("it isn't on the board: {e:#}")),
                None => {}
            },
            (None, Some(why)) => problems.push(format!("it isn't on a board: {why}")),
            (None, None) => {}
        }
        Ok(Filed {
            repo: made.repo,
            number: made.number,
            url: made.url,
            title: made.title,
            status,
            problems,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config, done, evidence};
    use crate::tracker::tracking::start_with;
    use std::sync::Mutex;

    /// A lead session's issue (#968) gets its kind's label and issue type, its other labels
    /// (made where the repository has none), its parent, and the board's ready status; an
    /// issue whose parent doesn't exist isn't filed.
    #[tokio::test]
    async fn a_filed_issue_gets_its_kinds_label_and_type_its_parent_and_ready_on_the_board() {
        let parent = FakeIssue {
            number: 7,
            title: "Epic".into(),
            open: true,
            ..FakeIssue::default()
        };
        let fake = Arc::new(Fake {
            issues: Mutex::new(BTreeMap::from([(7, parent)])),
            ..Fake::marked(
                &[("LA-bug", "bug"), ("LA-ui", "UI")],
                Some(vec!["Bug", "Task"]),
            )
        });
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let mut issue = IssueToFile {
            title: "Fix the board".into(),
            body: "What changes\n\nDone when: it works".into(),
            kind: Kind::Bug,
            parent: Some(7),
            labels: vec!["ui".into(), "web".into(), "Bug".into()],
        };
        let filed = tracker.file_issue(&issue).await.unwrap();
        assert!(filed.problems.is_empty(), "{:?}", filed.problems);
        assert_eq!(filed.number, 8);
        assert_eq!(filed.url, "https://github.com/acme/app/issues/8");
        assert_eq!(filed.status.as_deref(), Some("Todo"));
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 1);
        assert_eq!(created[0]["labelIds"], json!(["LA-bug", "LA-ui", "LA3"]));
        assert_eq!(created[0]["issueTypeId"], "IT-Bug");
        assert_eq!(created[0]["parentIssueId"], "I7");
        assert_eq!(created[0]["assigneeIds"], json!(["U1"]));
        assert_eq!(created[0]["body"], "What changes\n\nDone when: it works");
        assert_eq!(fake.status(8).as_deref(), Some("Todo"));
        assert_eq!(fake.issues.lock().unwrap()[&8].parent, Some(7));

        issue.parent = Some(99);
        let err = tracker.file_issue(&issue).await.unwrap_err();
        assert!(format!("{err:#}").contains("no issue #99"), "{err:#}");
        assert_eq!(fake.calls("createIssue").len(), 1);
    }

    /// The perf check and its analysis (#1039) with a fake model and a fake GitHub: the
    /// check measures the fixture's k6 summary; the fake model reads the check's output and
    /// writes `perf/analysis.md` naming the endpoint it says is slowest; the analysis check
    /// passes and keeps the analysis with the report. A model that names another endpoint
    /// fails it. No issue is filed until asked; then the fix chosen, and only it, becomes an
    /// enhancement labeled `performance`, saying what is slow, why, where and the fix.
    #[tokio::test]
    async fn a_perf_analysis_by_a_fake_model_names_the_slowest_endpoint_and_files_its_fixes_on_request()
     {
        let folder = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("perf")
            .join("k6-summary.json");
        let command = if cfg!(windows) {
            format!(
                r#"copy /y "{}" "%PROOFKIN_PERF_DIR%\k6-summary.json" >nul"#,
                fixture.display()
            )
        } else {
            format!(
                r#"cp "{}" "$PROOFKIN_PERF_DIR/k6-summary.json""#,
                fixture.display()
            )
        };
        let slots = crate::check_slots::CheckSlots {
            home: home.path().to_path_buf(),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 30,
            gauge: None,
        };
        let (measured, report) = crate::perf::run(
            Ok(&slots),
            crate::perf::CHECK,
            &command,
            folder.path(),
            Duration::from_secs(60),
            None,
            None,
            |_| {},
        )
        .await;
        assert!(measured.passed, "{}", measured.output);

        // The fake model: what the check said is slowest, with two fixes.
        let fake_model = |output: &str, slowest_wrong: bool| -> String {
            let slowest = output
                .lines()
                .find_map(|l| l.strip_prefix("Slowest endpoint: "))
                .expect("the check names the slowest endpoint");
            let named = if slowest_wrong {
                "POST /orders"
            } else {
                slowest
            };
            format!(
                "# Performance analysis\n\nSlowest: {named} (p95 420.5 ms)\n\
                 Its p95 is twelve times the item lookup's.\n\n\
                 ## F1: Cache the search index\n\
                 Cause: every search rebuilds the index.\n\
                 Where: src/search.rs search()\n\
                 Fix: build the index once and update it on writes.\n\n\
                 ## F2: Page the search results\n\
                 Cause: a search returns every match.\n\
                 Where: src/search.rs results()\n\
                 Fix: return 50 at a time.\n"
            )
        };
        std::fs::create_dir_all(folder.path().join("perf")).unwrap();
        let analysis_file = folder.path().join(crate::perf::ANALYSIS_FILE);
        std::fs::write(&analysis_file, fake_model(&measured.output, true)).unwrap();
        let mut wrong = crate::evidence::run_built_in(crate::perf::ANALYSIS, folder.path()).await;
        let mut reports = vec![report.clone()];
        crate::perf::verify_analysis(&mut wrong, folder.path(), &mut reports);
        assert!(!wrong.passed, "{}", wrong.output);

        std::fs::write(&analysis_file, fake_model(&measured.output, false)).unwrap();
        let mut analysis =
            crate::evidence::run_built_in(crate::perf::ANALYSIS, folder.path()).await;
        let mut reports = vec![report];
        crate::perf::verify_analysis(&mut analysis, folder.path(), &mut reports);
        assert!(analysis.passed, "{}", analysis.output);
        let report = &reports[0];
        let kept = report.analysis.as_ref().unwrap();
        assert!(kept.slowest.starts_with("GET /search"), "{}", kept.slowest);
        assert_eq!(kept.fixes.len(), 2);

        let fake = Fake::with(&[]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        assert!(fake.calls("createIssue").is_empty());
        let filed = crate::perf::file_fixes(&tracker, report, &["F2".to_owned()], "r1").await;
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].0, "F2");
        let issue = filed[0].1.as_ref().unwrap();
        assert_eq!(issue.title, "Perf: Page the search results");
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 1);
        let body = created[0]["body"].as_str().unwrap();
        for said in [
            "**Slowest:** GET /search",
            "**Cause:** a search returns every match.",
            "**Where:** src/search.rs results()",
            "**Fix:** return 50 at a time.",
            "run `r1`",
        ] {
            assert!(body.contains(said), "{said}: {body}");
        }
        let performance = fake
            .labels
            .lock()
            .unwrap()
            .iter()
            .find(|(_, name)| name == crate::perf::LABEL)
            .map(|(id, _)| id.clone())
            .expect("the performance label is made");
        assert!(
            created[0]["labelIds"]
                .as_array()
                .unwrap()
                .contains(&json!(performance)),
            "{}",
            created[0]
        );
    }

    /// The readiness playbook (#1046) with a fake model and a fake GitHub: the model's
    /// package (the starter, with four Partial or Missing items, one of which names an
    /// issue already) passes its checks, the owner accepts it, and the gaps step's signed
    /// `ready:gaps` check makes one issue per gap without an issue: a sub-issue of the run's
    /// issue, labeled `readiness`, ready on the board, with its Done when. The step's issue
    /// lists them; the step said done again files none twice.
    #[tokio::test]
    async fn the_readiness_playbook_files_one_issue_per_gap_with_a_fake_model_and_github() {
        let vars: BTreeMap<String, String> = [
            ("peer", "worker"),
            ("folder", "app"),
            ("change", "Share a wishlist"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let text = crate::playbooks::render(crate::ready::PLAYBOOK, &vars).unwrap();
        let plan = Plan::parse(&text).unwrap();
        let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["fill", "accept", "gaps"]);
        // The fake model writes the readiness package in the folder: the starter's.
        let folder = tempfile::tempdir().unwrap();
        crate::spec::init(folder.path(), "Wishlist", false).unwrap();
        crate::design::init(folder.path(), "Wishlist", false).unwrap();
        let mut filled = evidence(None);
        let mut listed = evidence(None);
        filled.checks.clear();
        listed.checks.clear();
        for name in [
            crate::ready::REQUIREMENTS,
            crate::ready::CHECKLIST,
            crate::ready::GAPS,
        ] {
            let check = crate::evidence::run_built_in(name, folder.path()).await;
            assert!(check.passed, "{name}: {}", check.output);
            let e = if name == crate::ready::GAPS {
                &mut listed
            } else {
                &mut filled
            };
            e.checks.push(check);
        }

        let fake = Fake::with(&[]);
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert_eq!(fake.calls("createIssue").len(), 4);
        assert_eq!(tracking.tracked.steps["gaps"].number, 4);
        tracking.update("fill", &done("worker", Some(filled.clone())));
        tracking.update("accept", &done("you", None));
        tracking.update("gaps", &done("worker", Some(listed.clone())));
        tracking.update("gaps", &done("worker", Some(listed.clone())));
        let mut states = BTreeMap::new();
        states.insert("fill".to_owned(), done("worker", Some(filled)));
        states.insert("accept".to_owned(), done("you", None));
        states.insert("gaps".to_owned(), done("worker", Some(listed)));
        let mut record = RunRecord::new("boss", "id", &text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);

        // One issue per gap without an issue (RC-4, RC-5, RC-7; RC-6 names #12), once.
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 7, "{created:#?}");
        let gaps = &created[4..];
        let marked: Vec<Option<String>> = gaps
            .iter()
            .map(|c| crate::ready::marked_gap(c["body"].as_str().unwrap()))
            .collect();
        assert_eq!(
            marked,
            [
                Some("RC-4".into()),
                Some("RC-5".into()),
                Some("RC-7".into())
            ]
        );
        let readiness = fake
            .labels
            .lock()
            .unwrap()
            .iter()
            .find(|(_, name)| name == crate::ready::LABEL)
            .map(|(id, _)| id.clone())
            .expect("the readiness label is made");
        for c in gaps {
            let title = c["title"].as_str().unwrap();
            let body = c["body"].as_str().unwrap();
            assert!(title.starts_with("Readiness: "), "{title}");
            assert_eq!(c["parentIssueId"], "I1", "{c}");
            assert!(
                c["labelIds"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(readiness)),
                "{c}"
            );
            assert!(
                body.contains("**Done when**\n\n- [ ] ") && body.contains("run `r1`"),
                "{body}"
            );
        }
        assert_eq!(
            gaps[2]["title"],
            "Readiness: Backups and recovery: No backup has been restored"
        );
        for n in 5..=7 {
            assert_eq!(fake.issues.lock().unwrap()[&n].parent, Some(1));
            assert_eq!(fake.status(n).as_deref(), Some("Todo"));
        }
        // The gaps step's issue lists them, once.
        let listings: Vec<String> = fake
            .calls("addComment")
            .iter()
            .filter(|c| c["subjectId"] == "I4")
            .filter_map(|c| c["body"].as_str())
            .filter(|b| b.starts_with("Filed an issue for each gap"))
            .map(str::to_owned)
            .collect();
        assert_eq!(listings.len(), 1, "{listings:?}");
        for n in 5..=7 {
            assert!(
                listings[0].contains(&format!("- #{n} Readiness: ")),
                "{}",
                listings[0]
            );
        }
    }
}
