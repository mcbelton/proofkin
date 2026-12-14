//! The Inbox's triage against a fake model: the cheap rules, the catalogs, triage once per
//! revision, and the owner's grades.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::*;
use crate::inbox::{Arrived, Sender, State};
use crate::llm::{LlmTask, Provider, Ran, TaskContext};

const NOW: u64 = 1_800_000_000;
const WIDGETS: &str = "github.com/contoso-labs/widgets";

/// A model that answers what its script says, in order, and records each prompt it gets. It
/// checks that it works in an empty folder, with no tools.
pub(crate) struct FakeModel {
    script: Mutex<VecDeque<String>>,
    prompts: Mutex<Vec<String>>,
}

impl FakeModel {
    pub(crate) fn new(script: Vec<String>) -> Self {
        Self {
            script: Mutex::new(script.into()),
            prompts: Mutex::new(Vec::new()),
        }
    }

    /// How triage asks it: as the stand-in asks the owner's model.
    pub(crate) fn asking(&self) -> Asking<'_> {
        Asking {
            executor: self,
            provider: Provider::Copilot,
            model: None,
            effort: None,
            instructions: &crate::standin::INSTRUCTIONS,
            agent: None,
            timeout: crate::standin::MODEL_TIMEOUT,
            images: &[],
        }
    }

    /// The prompts it got, in order.
    pub(crate) fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Executor for FakeModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        let entries = std::fs::read_dir(&ctx.workspace).unwrap().count();
        assert_eq!(entries, 0, "the model works in an empty folder");
        assert!(task.question_only, "the model gets no tools");
        assert!(task.mcp.is_empty() && ctx.mcp.is_empty());
        self.prompts.lock().unwrap().push(task.prompt.clone());
        let said = self.script.lock().unwrap().pop_front();
        Ok(Ran::new(
            said.expect("the script has an answer for each time the model is asked"),
            None,
        ))
    }
}

/// The model's answer `value`, in a fenced block, as the prompt asks.
pub(crate) fn says(value: Value) -> String {
    format!("```json\n{value:#}\n```")
}

/// An answer that the request is for the owner's information.
fn fyi() -> String {
    says(json!({
        "verdict": "fyi", "kind": null, "repo": null, "missing": [], "confidence": 70,
        "summary": "A status note", "why": "Nothing is asked",
    }))
}

/// Alice's profile, signed in to Work IQ as alice@contoso.com, "Alice Smith".
fn alice(root: &std::path::Path) -> Profile {
    let dir = root.join("alice");
    std::fs::create_dir_all(&dir).unwrap();
    let settings = json!({
        "workiq": {
            "connection": {
                "kind": "hosted", "tenant": "contoso.onmicrosoft.com", "client_id": "app",
            },
            "upn": "alice@contoso.com",
            "display_name": "Alice Smith",
            "tenant_id": "00000000-0000-4000-8000-000000000001",
            "added": 0,
        },
    });
    std::fs::write(dir.join("profile.json"), settings.to_string()).unwrap();
    Profile::open_in(root, "alice").unwrap()
}

/// An item from `sender` of `source`, with ID `id`, asked at `at`.
fn item(source: Source, id: &str, sender: &str, text: &str, at: u64) -> Item {
    let arrived = Arrived {
        id: id.into(),
        at,
        sender: Sender {
            id: sender.into(),
            name: sender.split('@').next().unwrap_or_default().into(),
        },
        place: if source == Source::Mail {
            "inbox"
        } else {
            "chat-1"
        }
        .into(),
        subject: format!("About {id}"),
        text: text.into(),
        ..Arrived::default()
    };
    Item::keep(source, arrived, at)
}

/// Adds `items` to `profile`'s Inbox, and returns the IDs of their requests.
fn add(profile: &Profile, items: Vec<Item>) -> Vec<String> {
    Requests::update(profile, |requests| {
        Ok(items
            .into_iter()
            .map(|item| requests.add(item).id().to_owned())
            .collect())
    })
    .unwrap()
}

fn triage_of(profile: &Profile, id: &str) -> Triage {
    let requests = Requests::load(profile).unwrap();
    requests.get(id).unwrap().triage.clone().unwrap()
}

/// The cheap rules skip, with no model, mail from an automated sender and a bot's change,
/// cc-only mail that doesn't name the owner, what she already answered and mail from outside
/// her organization, each saying why. GitHub's notification mail, cc-only mail that names her
/// and a request's items no rule skips go to the model, which gets only those.
#[tokio::test]
async fn the_cheap_rules_skip_automated_cc_only_answered_and_outsiders_mail_without_the_model() {
    let root = tempfile::tempdir().unwrap();
    let profile = alice(root.path());
    let mail = Source::Mail;
    let mut cc_only = item(mail, "m3", "ada@contoso.com", "AB#3 for the team", NOW);
    cc_only.cc_only = true;
    let mut cc_named = item(mail, "m4", "ada@contoso.com", "AB#4 Alice, a look?", NOW);
    cc_named.cc_only = true;
    let ids = add(
        &profile,
        vec![
            item(mail, "m1", "no-reply@contoso.com", "AB#1 build failed", NOW),
            item(
                mail,
                "m2",
                "notifications@github.com",
                "AB#2 review",
                NOW + 1,
            ),
            cc_only,
            cc_named,
            item(Source::Teams, "chat-1/t5", "ada-id", "AB#5 approve?", NOW),
            item(mail, "m6", "sales@fabrikam.example", "AB#6 offer", NOW),
            item(Source::Teams, "chat-1/t7", "ben-id", "AB#7 seen this?", NOW),
            item(
                mail,
                "m7",
                "ben@eu.contoso.com",
                "AB#7 still need it",
                NOW + 2,
            ),
            item(Source::AzureBoards, "w8", "ci[bot]", "AB#8 changed", NOW),
        ],
    );
    assert_eq!(ids[6], ids[7], "AB#7 joins one request");
    let marked = Requests::update(&profile, |requests| {
        Ok(requests.answered(Source::Teams, "chat-1", NOW + 60))
    })
    .unwrap();
    assert_eq!(marked, 2);

    let model = FakeModel::new(vec![fyi(), fyi(), fyi()]);
    let triaged = triage_due(&profile, &model.asking(), NOW + 100)
        .await
        .unwrap();
    assert_eq!((triaged.by_rules, triaged.by_model), (5, 3));

    let skipped = [
        (0, "an automated sender (no-reply@contoso.com)"),
        (2, "mail with you on Cc only that doesn't name you"),
        (4, "you already answered it"),
        (
            5,
            "a sender outside your organization (sales@fabrikam.example)",
        ),
        (8, "an automated sender (ci[bot])"),
    ];
    for (at, why) in skipped {
        let triage = triage_of(&profile, &ids[at]);
        assert_eq!(triage.verdict, Verdict::None);
        assert_eq!(triage.model, None, "no model");
        assert_eq!(triage.why, format!("Proofkin's rules skipped it: {why}"));
    }
    for at in [1, 3, 6] {
        let triage = triage_of(&profile, &ids[at]);
        assert_eq!(triage.verdict, Verdict::Fyi);
        assert_eq!(triage.model.as_deref(), Some("copilot"));
    }
    // Those asked longest ago first.
    let prompts = model.prompts();
    assert!(prompts[0].contains("AB#4 Alice, a look?"));
    assert!(prompts[0].contains("You were on its Cc line only."));
    assert!(prompts[1].contains("AB#2 review"));
    // The answered Teams message joined by AB#7 stays out of its request's prompt.
    assert!(prompts[2].contains("AB#7 still need it"));
    assert!(!prompts[2].contains("seen this?"), "{}", prompts[2]);

    // Nothing needs triage now: the model isn't asked.
    let again = triage_due(&profile, &model.asking(), NOW + 200)
        .await
        .unwrap();
    assert_eq!((again.by_rules, again.by_model), (0, 0));
    assert_eq!(model.prompts().len(), 3);
}

/// An answer counts as none unless it is the fixed JSON shape, with a confidence of 0 to 100,
/// and names only a kind and a repository of the catalogs, in any case: the kind and the
/// repository it keeps are the catalogs'. With the actions catalog empty, as it is without a
/// handler, any kind counts as none, and act with no kind waits for the owner. The prompt lists
/// both catalogs: each repository with its description, keywords, whether it is a work
/// repository, where its work items are and its Teams channels, with the ID the stand-in looked
/// up for a channel named without one, which is where a Teams item says it was asked.
#[test]
fn an_answer_not_in_the_shape_or_naming_what_isnt_in_the_catalogs_is_none() {
    let widgets = crate::repo_account::RepoRef {
        host: "github.com".into(),
        slug: "contoso-labs/widgets".into(),
    };
    let mut settings = RepoSettings::new(widgets);
    settings.description = "The widget service".into();
    settings.keywords = vec!["widget".into()];
    settings.work = true;
    settings.channels = vec![crate::inbox::ChannelRef {
        team: "Widgets".into(),
        channel: "General".into(),
        ..crate::inbox::ChannelRef::default()
    }];
    let looked_up = crate::standin::channels::Channel {
        team: "widgets".into(),
        team_id: Some("team-1".into()),
        channel: "general".into(),
        channel_id: Some("19:general@thread.tacv2".into()),
        ..crate::standin::channels::Channel::default()
    };
    let catalogs = Catalogs {
        actions: vec![Action {
            kind: "review".into(),
            about: "Review a pull request".into(),
        }],
        repos: vec![CatalogRepo::of(&settings, &[looked_up])],
    };
    let answered = |value: Value, catalogs: &Catalogs| {
        answer(&says(value), catalogs, 3, NOW, "copilot".into())
    };
    let good = json!({
        "verdict": "act", "kind": "Review", "repo": "GitHub.com/contoso-labs/widgets",
        "missing": ["which branch"], "confidence": 80, "summary": "Ada asks for a review",
        "why": "A review request",
    });
    let triage = answered(good.clone(), &catalogs);
    assert_eq!(triage.verdict, Verdict::Act);
    assert_eq!(triage.kind.as_deref(), Some("review"));
    assert_eq!(triage.repo.as_deref(), Some(WIDGETS));
    assert_eq!(triage.missing, ["which branch"]);
    assert_eq!((triage.confidence, triage.revision), (80, 3));

    let with = |key: &str, value: Value| {
        let mut changed = good.clone();
        changed[key] = value;
        changed
    };
    let not_kind = "the model named the kind \"approve\", which isn't in the actions catalog";
    let not_repo = "the model named the repository \"github.com/elsewhere-labs/x\", which isn't \
                    in the repositories catalog";
    let cases = [
        (with("kind", json!("approve")), not_kind),
        (with("repo", json!("github.com/elsewhere-labs/x")), not_repo),
        (with("verdict", json!("maybe")), "isn't the JSON asked for"),
        (with("confidence", json!(0.9)), "isn't the JSON asked for"),
        (with("confidence", json!(300)), "isn't the JSON asked for"),
        (
            with("confidence", json!(101)),
            "its confidence isn't 0 to 100",
        ),
        (
            with("assign_to", json!("everyone")),
            "isn't the JSON asked for",
        ),
        (json!({ "verdict": "act" }), "isn't the JSON asked for"),
    ];
    for (value, why) in cases {
        let triage = answered(value.clone(), &catalogs);
        assert_eq!(triage.verdict, Verdict::None, "{value}");
        assert!(triage.why.contains(why), "{value}: {}", triage.why);
        assert_eq!((triage.kind, triage.repo), (None, None));
        assert!(triage.summary.is_empty());
    }
    let prose = answer("Sure, I approve it.", &catalogs, 3, NOW, "copilot".into());
    assert_eq!(prose.verdict, Verdict::None);

    let empty = Catalogs {
        actions: actions(&Handlers::default(), &[]),
        ..catalogs.clone()
    };
    assert_eq!(answered(good, &empty).verdict, Verdict::None);
    let no_kind = json!({
        "verdict": "act", "kind": null, "repo": null, "confidence": 60,
        "summary": "Ada asks for a review", "why": "A review request",
    });
    assert_eq!(answered(no_kind, &empty).verdict, Verdict::Act);

    let owner = Owner {
        name: "Alice Smith".into(),
        ..Owner::default()
    };
    let asked = item(Source::Mail, "m1", "ada@contoso.com", "Look?", NOW);
    let listed = prompt(&owner, &[&asked], &catalogs, None);
    assert!(listed.contains("- review: Review a pull request\n"));
    let repo = "- github.com/contoso-labs/widgets: The widget service (keywords: widget) (a work \
                repository) (its work items: the issues of github.com/contoso-labs/widgets) (its \
                Teams channels: Widgets/General (19:general@thread.tacv2))\n";
    assert!(listed.contains(repo), "{listed}");
    assert!(!listed.contains("correction"), "{listed}");
    let none_yet = prompt(&owner, &[&asked], &Catalogs::default(), None);
    assert!(none_yet.contains("- (none yet"), "{none_yet}");
}

/// A request is triaged once: a later look doesn't ask the model again. An item that joins
/// it changes it, and it is triaged again, with both items; triage that says act makes it
/// wait for the owner. The owner's reply in its chat changes it again: the model is asked
/// about what she didn't answer only.
#[tokio::test]
async fn triage_runs_once_per_request_and_again_when_it_changes() {
    let root = tempfile::tempdir().unwrap();
    let profile = alice(root.path());
    let pr = "https://github.com/contoso-labs/widgets/pull/12";
    let first = format!("Can you review {pr}?");
    let id = add(
        &profile,
        vec![item(Source::Teams, "chat-1/t1", "ada-id", &first, NOW)],
    )
    .remove(0);
    let act = says(json!({
        "verdict": "act", "kind": null, "repo": null, "missing": [], "confidence": 75,
        "summary": "Ada asks for a review", "why": "A review request",
    }));
    let model = FakeModel::new(vec![fyi(), act]);
    triage_due(&profile, &model.asking(), NOW).await.unwrap();
    triage_due(&profile, &model.asking(), NOW + 60)
        .await
        .unwrap();
    assert_eq!(model.prompts().len(), 1);
    assert_eq!(triage_of(&profile, &id).revision, 0);

    let second = format!("Ping on {pr}/files");
    let joined = add(
        &profile,
        vec![item(
            Source::Mail,
            "m2",
            "ben@contoso.com",
            &second,
            NOW + 120,
        )],
    );
    assert_eq!(joined, [id.as_str()]);
    let triaged = triage_due(&profile, &model.asking(), NOW + 180)
        .await
        .unwrap();
    assert_eq!((triaged.by_model, triaged.waiting), (1, 1));
    let prompts = model.prompts();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].contains(&first) && prompts[1].contains(&second));
    let requests = Requests::load(&profile).unwrap();
    let request = requests.get(&id).unwrap();
    assert_eq!(request.state, State::Waiting);
    assert_eq!(request.triage.as_ref().unwrap().revision, 1);

    let again = FakeModel::new(vec![fyi()]);
    Requests::update(&profile, |requests| {
        Ok(requests.answered(Source::Teams, "chat-1", NOW + 240))
    })
    .unwrap();
    triage_due(&profile, &again.asking(), NOW + 300)
        .await
        .unwrap();
    let prompts = again.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains(&second) && !prompts[0].contains(&first));
    let requests = Requests::load(&profile).unwrap();
    assert_eq!(requests.get(&id).unwrap().state, State::Triaged);
}

/// The owner grades each triage, right or wrong kind and right or wrong repository; the Inbox
/// counts how often triage was right per kind, by the kind it named, or its verdict for one
/// that named none.
#[test]
fn the_owner_grades_each_triage_and_the_inbox_counts_how_often_it_was_right_per_kind() {
    let root = tempfile::tempdir().unwrap();
    let profile = alice(root.path());
    let texts = ["AB#1 review", "AB#2 review", "AB#3 note"];
    let items = texts
        .iter()
        .enumerate()
        .map(|(n, text)| item(Source::Teams, &format!("chat-1/t{n}"), "ada-id", text, NOW))
        .collect();
    let ids = add(&profile, items);
    let triage = |verdict: Verdict, kind: Option<&str>| Triage {
        verdict,
        kind: kind.map(str::to_owned),
        repo: Some(WIDGETS.into()),
        missing: Vec::new(),
        confidence: 80,
        summary: "A request".into(),
        why: "It asks".into(),
        at: NOW,
        model: Some("copilot".into()),
        revision: 0,
    };
    Requests::update(&profile, |requests| {
        requests.record_triage(&ids[0], triage(Verdict::Act, Some("review")))?;
        requests.record_triage(&ids[1], triage(Verdict::Act, Some("review")))?;
        requests.record_triage(&ids[2], triage(Verdict::Fyi, None))
    })
    .unwrap();
    grade(&profile, &ids[0], NOW, true, true).unwrap();
    grade(&profile, &ids[1], NOW, false, true).unwrap();
    grade(&profile, &ids[2], NOW, true, false).unwrap();
    // A second grade of the same triage replaces the first.
    grade(&profile, &ids[2], NOW + 1, true, true).unwrap();
    assert!(grade(&profile, "nope", NOW, true, true).is_err());

    let tallies = tallies(&Requests::load(&profile).unwrap());
    let review = Tally {
        graded: 2,
        kind_right: 1,
        repo_right: 2,
        right: 1,
    };
    let fyi = Tally {
        graded: 1,
        kind_right: 1,
        repo_right: 1,
        right: 1,
    };
    let expected = BTreeMap::from([("fyi".to_owned(), fyi), ("review".to_owned(), review)]);
    assert_eq!(tallies, expected);
}

/// When the owner grades a triage's kind wrong and names the right one, the next triage of the
/// request tells the model so, as the owner's correction: a kind still in the actions catalog,
/// or a verdict that names none. A kind no longer in the catalog isn't passed on, and a right
/// kind can't go with a kind graded right.
#[tokio::test]
async fn a_kind_the_owner_names_as_right_reaches_the_next_triage_of_the_request() {
    let root = tempfile::tempdir().unwrap();
    let profile = alice(root.path());
    let id = add(
        &profile,
        vec![item(
            Source::Teams,
            "chat-1/t1",
            "ada-id",
            "AB#1 a note",
            NOW,
        )],
    )
    .remove(0);
    let act = says(json!({
        "verdict": "act", "kind": null, "repo": null, "missing": [], "confidence": 60,
        "summary": "Ada asks something", "why": "It asks",
    }));
    let model = FakeModel::new(vec![act, fyi()]);
    triage_due(&profile, &model.asking(), NOW).await.unwrap();
    Requests::update(&profile, |requests| {
        assert!(
            requests
                .grade_with(&id, NOW + 1, true, true, Some("fyi".into()))
                .is_err()
        );
        requests.grade_with(&id, NOW + 1, false, true, Some("fyi".into()))?;
        requests.retriage(&id)
    })
    .unwrap();
    triage_due(&profile, &model.asking(), NOW + 60)
        .await
        .unwrap();
    let prompts = model.prompts();
    assert!(!prompts[0].contains("correction"), "{}", prompts[0]);
    assert!(
        prompts[1].contains("## Alice Smith's correction")
            && prompts[1].contains("its verdict is fyi"),
        "{}",
        prompts[1]
    );

    let mut request = Requests::load(&profile).unwrap().get(&id).unwrap().clone();
    request.grades[0].right_kind = Some("review".into());
    let review = Catalogs {
        actions: vec![Action {
            kind: "review".into(),
            about: "Review a pull request".into(),
        }],
        ..Catalogs::default()
    };
    assert_eq!(corrected(&request, &review), Some("review"));
    assert_eq!(corrected(&request, &Catalogs::default()), None);
    // A later triage graded right keeps the correction; one graded wrong overrules it, naming
    // the right kind or not.
    let later = |at: u64, kind_right: bool, right_kind: Option<&str>| crate::inbox::Grade {
        at,
        kind_right,
        right_kind: right_kind.map(str::to_owned),
        ..request.grades[0].clone()
    };
    let mut regraded = request.clone();
    regraded.grades.push(later(NOW + 100, true, None));
    assert_eq!(corrected(&regraded, &review), Some("review"));
    regraded.grades.push(later(NOW + 200, false, None));
    assert_eq!(corrected(&regraded, &review), None);
    regraded.grades.push(later(NOW + 300, false, Some("fyi")));
    assert_eq!(corrected(&regraded, &review), Some("fyi"));
    let owner = Owner::of(&profile);
    let asked = &request.items[0];
    let told = prompt(&owner, &[asked], &review, Some("review"));
    assert!(told.contains("the right kind is review"), "{told}");
}
