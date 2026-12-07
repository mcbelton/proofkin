//! The labels and issue types a run's issues get from its plan's kind.

use super::*;

impl Tracker {
    /// The ids of issue `id`'s labels and of its issue type (none where GitHub has no
    /// issue types).
    pub(super) async fn issue_marks(&self, id: &str) -> Result<(Vec<String>, Option<String>)> {
        let mut reply = self
            .api
            .graphql(ISSUE_MARKS_QUERY, json!({ "id": id }))
            .await?;
        if reply
            .errors
            .iter()
            .any(|e| e.message.contains("doesn't exist on type"))
        {
            let untyped = ISSUE_MARKS_QUERY.replace(" issueType { id }", "");
            reply = self.api.graphql(&untyped, json!({ "id": id })).await?;
        }
        let data = reply.ok()?;
        let node = data
            .get("node")
            .filter(|n| !n.is_null())
            .context("GitHub didn't return the issue")?;
        let labels = node
            .pointer("/labels/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| l.get("id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect();
        let issue_type = node
            .pointer("/issueType/id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok((labels, issue_type))
    }

    /// The label and issue types of the issues a run of a plan of `kind` makes, found by
    /// name in the repository, ignoring case; the label is made if the repository has
    /// none. Those that can't be found or made are left out, and `problems` say why.
    pub(super) async fn marks(&self, kind: Option<Kind>, problems: &mut Vec<String>) -> Marks {
        let Some(kind) = kind else {
            return Marks::default();
        };
        let (label, color, description) = kind_label(kind);
        let (label_id, types) =
            tokio::join!(self.label_id(label, color, description), self.issue_types());
        let mut marks = Marks::default();
        match label_id {
            Ok(id) => marks.label = Some(id),
            Err(e) => problems.push(format!("the issues have no label `{label}`: {e:#}")),
        }
        match types {
            Ok(types) => {
                let id = |name: &str| {
                    types
                        .iter()
                        .find(|(_, n)| n.eq_ignore_ascii_case(name))
                        .map(|(id, _)| id.clone())
                };
                marks.run_type = id(kind_type(kind));
                marks.step_type = id(STEP_TYPE);
            }
            Err(e) => problems.push(format!("the issues have no type: {e:#}")),
        }
        marks
    }

    /// The id of the repository's label `name` (ignoring case), made with `color` and
    /// `description` if it has none.
    pub(super) async fn label_id(
        &self,
        name: &str,
        color: &str,
        description: &str,
    ) -> Result<String> {
        let (owner, repo) = self.config.repo.split_once('/').unwrap_or_default();
        let data = self
            .api
            .graphql(
                LABELS_QUERY,
                json!({ "owner": owner, "name": repo, "label": name }),
            )
            .await?
            .ok()?;
        let found = data
            .pointer("/repository/labels/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|l| {
                l.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
            .and_then(|l| l.get("id").and_then(Value::as_str));
        if let Some(id) = found {
            return Ok(id.to_owned());
        }
        let mut input = json!({ "repositoryId": self.repo_id, "name": name, "color": color });
        input["description"] = json!(description);
        let create = Op {
            field: "createLabel",
            input_type: "CreateLabelInput",
            input,
            select: "label { id }",
        };
        let made = self
            .run_ops("CreateLabel", vec![create])
            .await
            .remove(0)
            .context("it couldn't be made")?;
        made.pointer("/label/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("GitHub didn't return the label it made")
    }

    /// The repository's issue types, `(id, name)`: none if it has none, or GitHub has
    /// no issue types.
    async fn issue_types(&self) -> Result<Vec<(String, String)>> {
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let reply = self
            .api
            .graphql(ISSUE_TYPES_QUERY, json!({ "owner": owner, "name": name }))
            .await?;
        let nodes = reply
            .data
            .pointer("/repository/issueTypes/nodes")
            .and_then(Value::as_array);
        if nodes.is_none()
            && let Some(e) = reply.errors.first()
            && !e.message.contains("doesn't exist on type")
        {
            bail!("{}", e.message);
        }
        let text = |v: &Value, key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Ok(nodes
            .into_iter()
            .flatten()
            .map(|t| (text(t, "id"), text(t, "name")))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, PLAN, config, problems};
    use crate::tracker::tracking::start_with;
    use std::sync::Mutex;

    /// The fields of the calls `fake` had, in order.
    fn fields_called(fake: &Fake) -> Vec<String> {
        let calls = fake.calls.lock().unwrap();
        calls.iter().map(|(field, _)| field.clone()).collect()
    }

    /// A plan's kind types and labels the issues its run makes (#354): the run's issue gets
    /// the kind's issue type and each step's issue Task, found by name ignoring case, and all
    /// of them the kind's label.
    #[tokio::test]
    async fn a_bug_plans_run_issue_is_a_bug_and_its_step_issues_tasks_all_labelled_bug() {
        let fake = Arc::new(Fake::marked(
            &[("LA-x", "bugs"), ("LA-bug", "Bug")],
            Some(vec!["task", "Bug", "Feature"]),
        ));
        let plan = Plan::parse(&format!("kind: bug\n{PLAN}")).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert!(problems(&tracking).is_empty(), "{:?}", problems(&tracking));
        assert_eq!(fake.calls("Labels")[0]["label"], "bug");
        assert!(fake.calls("createLabel").is_empty());
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 4);
        assert_eq!(created[0]["issueTypeId"], "IT-Bug");
        for c in &created[1..] {
            assert_eq!(c["issueTypeId"], "IT-task", "{c}");
        }
        for c in &created {
            assert_eq!(c["labelIds"], json!(["LA-bug"]), "{c}");
            assert_eq!(c["assigneeIds"], json!(["U1"]), "{c}");
        }
    }

    /// A repository without the kind's label gets it, made before the issues that get it.
    #[tokio::test]
    async fn a_missing_label_is_made_before_the_issues_that_get_it() {
        let fake = Arc::new(Fake::marked(&[], Some(vec!["Task", "Bug", "Feature"])));
        let text = "kind: Feature\na @worker Add it\nb after a @worker Show it";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert!(problems(&tracking).is_empty(), "{:?}", problems(&tracking));
        let label = &fake.calls("createLabel")[0];
        let want = json!({ "repositoryId": "R1", "name": "feature", "color": "0e8a16",
                           "description": "Something new" });
        assert_eq!(label, &want);
        let fields = fields_called(&fake);
        let made = fields.iter().position(|f| f == "createLabel").unwrap();
        assert!(fields.iter().position(|f| f == "createIssue") > Some(made));
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 3);
        assert!(created.iter().all(|c| c["labelIds"] == json!(["LA1"])));
        assert_eq!(created[0]["issueTypeId"], "IT-Feature");
        assert_eq!(created[2]["issueTypeId"], "IT-Task");
    }

    /// A repository without issue types, or without the kind's, gives the issues their
    /// label alone, and that is no problem.
    #[tokio::test]
    async fn a_repository_without_issue_types_gets_labels_only() {
        for types in [None, Some(vec!["Epic"])] {
            let fake = Arc::new(Fake::marked(&[("LA-docs", "documentation")], types));
            let plan = Plan::parse("kind: docs\na @worker Document it").unwrap();
            let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
                .await
                .unwrap();
            assert!(problems(&tracking).is_empty(), "{:?}", problems(&tracking));
            let created = fake.calls("createIssue");
            assert_eq!(created.len(), 2);
            for c in &created {
                assert_eq!(c["labelIds"], json!(["LA-docs"]), "{c}");
                assert!(c.get("issueTypeId").is_none(), "{c}");
            }
        }
    }

    /// A label that can't be made, or a label and type GitHub won't put on new issues,
    /// leaves the issues without them and the run's problems say so; the issues are made.
    #[tokio::test]
    async fn issues_are_made_without_a_label_that_cant_be_made_and_the_problems_say_so() {
        let fake = Arc::new(Fake {
            label_fails: true,
            ..Fake::marked(&[], Some(vec!["Task"]))
        });
        let plan = Plan::parse("kind: task\na @worker Write the memo").unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let refused = "Resource not accessible by integration";
        let want = format!("the issues have no label `task`: it couldn't be made: {refused}");
        assert_eq!(problems(&tracking), [want]);
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 2);
        for c in &created {
            assert!(c.get("labelIds").is_none(), "{c}");
            assert_eq!(c["issueTypeId"], "IT-Task", "{c}");
        }
        assert_eq!(tracking.tracked.steps["a"].number, 2);

        let fake = Arc::new(Fake {
            refuse_marks: true,
            ..Fake::marked(&[("LA-task", "task")], Some(vec!["Task"]))
        });
        let tracking = start_with(fake.clone(), config(), &plan, "r2", "boss", None)
            .await
            .unwrap();
        let want = "the issues have no label `task` or type: GitHub refused them";
        assert_eq!(problems(&tracking), [format!("{want}: {refused}")]);
        let bare: Vec<Value> = fake
            .calls("createIssue")
            .into_iter()
            .filter(|c| c.get("labelIds").is_none() && c.get("issueTypeId").is_none())
            .collect();
        assert_eq!(bare.len(), 2);
        assert_eq!(bare[0]["assigneeIds"], json!(["U1"]));
        assert_eq!(fake.issues.lock().unwrap().len(), 2);
        assert_eq!(tracking.tracked.steps["a"].number, 2);
    }

    /// An issue a person named (`track: #N`) keeps its title, text, labels and type, and gets
    /// the plan's description in its plan record when the run starts (#354, #1030); the step
    /// issues the run makes get the type Task and the kind's label.
    #[tokio::test]
    async fn a_named_issue_keeps_its_labels_and_type_and_gets_the_description_once() {
        let issue = FakeIssue {
            number: 10,
            title: "The parser".into(),
            open: true,
            body: "Its bugs.".into(),
            ..FakeIssue::default()
        };
        let fake = Arc::new(Fake {
            issues: Mutex::new(BTreeMap::from([(10, issue)])),
            ..Fake::marked(&[("LA-bug", "bug")], Some(vec!["Task", "Bug"]))
        });
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/named".into(),
            ..config()
        };
        let text = "kind: bug\ntrack: #10\nabout: Empty lines go missing\n  **What happens**\n\n  \
                    The parser drops them.\nfix @worker:app Fix the parser";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert!(problems(&tracking).is_empty(), "{:?}", problems(&tracking));
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 1);
        assert_eq!(created[0]["labelIds"], json!(["LA-bug"]));
        assert_eq!(created[0]["issueTypeId"], "IT-Task");
        assert!(fake.calls("addComment").is_empty());
        let records = fake.calls("planRecord");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["subjectId"], "I10");
        let about = "Empty lines go missing\n**What happens**\n\nThe parser drops them.";
        let record = records[0]["body"].as_str().unwrap();
        assert!(
            record.contains(&format!("#### About\n{about}\n")),
            "{record}"
        );
        let fields = fields_called(&fake);
        for field in [
            "updateIssue",
            "addLabelsToLabelable",
            "removeLabelsFromLabelable",
            "updateIssueIssueType",
        ] {
            assert!(!fields.iter().any(|f| f == field), "{fields:?}");
        }
        let issues = fake.issues.lock().unwrap();
        assert_eq!(issues[&10].title, "The parser");
        assert_eq!(issues[&10].body, "Its bugs.");
    }

    /// A plan without `kind:` or `about:` makes the same GitHub calls as before (#354): no
    /// label or issue type is looked up, made or given, nothing but its plan record (#1030)
    /// describes the plan, and the run's issue has no About section.
    #[tokio::test]
    async fn a_plan_without_kind_or_about_makes_the_same_calls_as_before() {
        let fake = Fake::with(&[FakeIssue {
            number: 10,
            title: "The epic".into(),
            open: true,
            body: "Work".into(),
            ..FakeIssue::default()
        }]);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = || TrackerConfig {
            repo: "acme/plain".into(),
            ..config()
        };
        let plan = Plan::parse(PLAN).unwrap();
        start_with(fake.clone(), repo(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let named = Plan::parse(&format!("track: #10\n{PLAN}")).unwrap();
        start_with(fake.clone(), repo(), &named, "r2", "boss", None)
            .await
            .unwrap();
        let fields = fields_called(&fake);
        for field in ["Labels", "IssueTypes", "createLabel", "addComment"] {
            assert!(!fields.iter().any(|f| f == field), "{fields:?}");
        }
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 7);
        let old = [
            "assigneeIds",
            "body",
            "parentIssueId",
            "repositoryId",
            "title",
        ];
        for c in &created {
            let mut keys = c.as_object().unwrap().keys();
            assert!(keys.all(|k| old.contains(&k.as_str())), "{c}");
        }
        let body = created[0]["body"].as_str().unwrap();
        assert!(!body.contains("**About**"), "{body}");
        assert_eq!(created[0]["title"], "The tracker shows plan runs");
    }
}
