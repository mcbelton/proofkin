//! The assigned-work handler's follow-through (see
//! [`crate::inbox::actions::assigned_work::through`]) and its settings (see
//! [`crate::inbox::actions::assigned_work::set`]) against the fake model, gh (github.com) and az
//! (Azure Repos and Azure Boards) of the engine's tests, and the fake planner of
//! [`super::acting`]: a plan it started for an issue is followed until its pull request merges,
//! reporting each step on the issue; one for a work item whose pull request doesn't merge in
//! time gives up at its time bound with a note on the work item; follow-throughs go on after a
//! restart within their time bound, and one past it gives up at its first look; and the
//! handler's settings are saved, checked and enforced.

use tokio::sync::Notify;

use super::acting::{Acts, LABEL, did, head, propose};
use super::assigned_work::{
    assigned, issue, look, on_for_inbox, plan_on, read_with, replied, run_on, serve, settings,
    take_work,
};
use super::*;
use crate::inbox::State;
use crate::inbox::actions::act::Started;
use crate::inbox::actions::assigned_work::{self, Settings, SettingsChange, through};
use crate::inbox::actions::engine::NOTHING_IN_SCOPE;
use crate::inbox::actions::follows;

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
/// What the handler's note says when a follow-through hands a request over to Alice.
const TAKES_OVER: &str = "I've stopped following this up: Alice Smith takes it from here.";
/// The slug of [`WIDGETS`].
const WIDGETS_SLUG: &str = "contoso-labs/widgets";

/// Alice's work-item handler plans by `plan` and comments by `comment`, acting on its own
/// always.
fn acting_by(alice: &Alice, builtins: &[Arc<dyn BuiltIn>], plan: Policy, comment: Policy) {
    let change = HandlerChange {
        actions: Some(BTreeMap::from([
            (ActionKind::Plan, ActionPolicy::of(plan)),
            (ActionKind::Comment, ActionPolicy::of(comment)),
        ])),
        auto: Some(AutoWhen::Always),
        ..HandlerChange::default()
    };
    handlers::set(&alice.profile, "work-item", change, builtins).unwrap();
}

/// Alice's work-item handler follows through for `hours` hours, as the built-in's follow does
/// otherwise.
fn following_for(alice: &Alice, builtins: &[Arc<dyn BuiltIn>], hours: u32) {
    let change = HandlerChange {
        follow: Some(Some(Follow {
            for_hours: hours,
            ..through::FOLLOW
        })),
        ..HandlerChange::default()
    };
    handlers::set(&alice.profile, "work-item", change, builtins).unwrap();
}

/// The description of a pull request that a pull request step of plan `plan`'s run `run`
/// opened.
fn opened_by(plan: u64, run: &str) -> String {
    format!(
        "Closes #5\n\nOpened by Proofkin for **alice**, as a pull request step of their plan \
         {plan} (run `{run}`).\n"
    )
}

/// A listener with no subscription yet, as the agent's at its start, on a hub of its own.
fn listener() -> Listener {
    let hub = crate::github_events::Hub::default();
    Listener::on(hub, Arc::new(Notify::new()), Arc::new(Store::default()))
}

/// What the follows of `profile` do at one look of the engine: their looks without the model,
/// then the checks and the runs with `model`.
async fn follow_on(
    acts: &Acts,
    profile: &Profile,
    model: &Model,
    listener: &mut Listener,
) -> Watched {
    let tools = acts.tools();
    let client = Some(&acts.client);
    let watch = follows::watch(profile, client, &tools, listener)
        .await
        .unwrap();
    follows::follow_up(profile, &model.asking(), client, &tools, watch)
        .await
        .unwrap()
}

/// The follow of `profile` on request `id`.
fn follow_of(profile: &Profile, id: &str) -> Followed {
    let follows = Follows::load(profile).unwrap();
    let of = follows.of_request(id);
    assert_eq!(of.len(), 1, "{follows:?}");
    of[0].clone()
}

/// The comments gh posted on issue `number` of widgets, as they read there.
fn issue_comments(acts: &Acts, number: u64) -> Vec<String> {
    let endpoint = format!("repos/{WIDGETS_SLUG}/issues/{number}/comments");
    acts.gh_writes()
        .into_iter()
        .filter(|write| write["method"] == "POST" && write["endpoint"] == endpoint)
        .map(|write| write["body"]["body"].as_str().unwrap().to_owned())
        .collect()
}

/// The comments az posted on work item `id`, as they read there.
fn work_item_comments(acts: &Acts, id: u64) -> Vec<String> {
    let id = id.to_string();
    acts.az_lines("invoked.jsonl")
        .into_iter()
        .filter(|call| call["resource"] == "comments" && call["method"] == "POST")
        .filter(|call| call["route"]["workItemId"] == id.as_str())
        .map(|call| call["body"]["text"].as_str().unwrap().to_owned())
        .collect()
}

/// `text`, posted with Alice's AI label.
fn labeled(text: &str) -> String {
    format!("{LABEL}: {text}")
}

/// The looks Alice's work-item handler made today, on its daily budget.
fn looks_today(alice: &Alice) -> u32 {
    let today = alice.clock.now().date_naive().to_string();
    alice.runs().used("work-item").looks_on(&today)
}

/// Alice's model, proposing a plan for the issue or work item it is shown, `times` times.
fn proposing_plans(times: usize) -> Model {
    let plan = proposing(json!([propose("plan", "T1", None, "Make the change.")]));
    Model::new(vec![plan; times])
}

/// Alice with widgets on for her Inbox, connected with octo's gh account, devbox1 allowed to run
/// its plans, and its issues `numbers` assigned to octo; her work-item handler made from the
/// built-in, planning and commenting by `plan` and `comment`, and her planner drafting a plan
/// on devbox1: Proofkin's built-in handlers.
fn widgets_work(
    acts: &Acts,
    numbers: &[u64],
    plan: Policy,
    comment: Policy,
) -> Vec<Arc<dyn BuiltIn>> {
    let alice = &acts.alice;
    alice.connect(WIDGETS, octo());
    on_for_inbox(alice, WIDGETS, RepoChange::default());
    settings(alice, json!({ "members": { WIDGETS: ["devbox1"] } }));
    let issues: serde_json::Map<String, Value> = numbers
        .iter()
        .map(|n| {
            let assigned = issue(WIDGETS_SLUG, &format!("Issue {n}"), &["octo"]);
            (n.to_string(), assigned)
        })
        .collect();
    serve(
        alice,
        json!({ "repos": { WIDGETS_SLUG: { "private": true } }, "issues": issues }),
    );
    let builtins = take_work(alice);
    acting_by(alice, &builtins, plan, comment);
    let on_devbox1 = plan_on("@devbox1:widgets pin=strict", "@devbox1:widgets");
    *acts.plans.drafts.lock().unwrap() = Some(on_devbox1);
    builtins
}

/// A plan the handler started for an issue assigned to Alice on github.com is followed through
/// until its pull request merges, by the built-in's follow: from when it starts, on the issue
/// and the plan's run, looking every 30 minutes for 7 days and 10 reports at most. Each look
/// reads the issue and lists the repository's pull requests with its account, counting on the
/// handler's daily budget of looks, until it finds the plan's: the one whose description names
/// the plan's run in Proofkin's own part, not another plan's, which names it before that part
/// (#4643). It reports on the issue, in Proofkin's own words with
/// the AI label, by the handler's comment policy there, that the pull request opened and was
/// approved, each as a run of its own with no model; once it merged, it says so and is done,
/// saying what showed it, and looks no more.
#[tokio::test]
async fn a_plan_for_an_issue_is_followed_through_until_its_pull_request_merges() {
    let acts = Acts::new();
    let alice = &acts.alice;
    let builtins = widgets_work(&acts, &[5], Policy::Auto, Policy::Auto);
    let model = proposing_plans(1);
    let item = assigned(WIDGETS, 5, octo(), NOW);
    let id = alice.ask(item, Verdict::Act, Some("work-item"), Some(WIDGETS));
    let looked = look(&acts, &model, &builtins).await;
    assert_eq!(looked.acted.made, 1, "{looked:?}");
    assert_eq!(did(&run_on(alice, &id), 1).status, Status::Done);

    // The plan started: its follow-through starts with it, on the issue and the plan's run.
    let started = follow_of(&alice.profile, &id);
    let on_five = Thing::Issue {
        repo: WIDGETS.into(),
        number: 5,
    };
    let plan = Through {
        repo: WIDGETS.into(),
        plan: 7,
        run: "run-7".into(),
        pull: None,
    };
    assert_eq!(
        (&started.handler, &started.thing, &started.through),
        (&"work-item".to_owned(), &on_five, &Some(plan))
    );
    let bounds = (&started.until, started.every_mins, started.max_runs);
    assert_eq!(bounds, (&Until::PullRequestMerged, 30, 10));
    assert_eq!(started.deadline, NOW + 7 * 24 * HOUR);
    let what = format!("issue {WIDGETS}#5 and the pull request its plan 7 opens in {WIDGETS}");
    assert_eq!(started.what(), what);

    // Its first look reads the issue and finds no pull request of the plan's yet.
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!((watched.looks, watched.ran), (1, 0), "{watched:?}");
    let first = follow_of(&alice.profile, &id);
    let facts = BTreeMap::from([("item state".to_owned(), "open".to_owned())]);
    assert_eq!(first.seen.unwrap().facts, facts);
    assert_eq!(first.next, Some(NOW + 32 * MINUTE));
    let listed =
        format!("repos/{WIDGETS_SLUG}/pulls?state=all&sort=created&direction=desc&per_page=100");
    let octo_token = ("github.com".to_owned(), Some("gh-octo-token".to_owned()));
    assert_eq!(read_with(alice, &listed), std::slice::from_ref(&octo_token));

    // Before its next look, it doesn't look.
    alice.at(NOW + 20 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!(watched, Watched::default());

    // The plan's pull request opens, after another plan's: it reports it on the issue.
    let pull = |state: &str, merged: bool, reviews: Value| {
        json!({
            "head": head(12, false), "state": state, "merged": merged, "reviews": reviews,
            "body": opened_by(7, "run-7"),
        })
    };
    let own = crate::pulls::body::marked(&opened_by(6, "run-6"));
    let names_seven = format!("Goes on from plan 7 (run `run-7`).\n\n{own}");
    let another = json!({ "head": head(11, false), "body": names_seven });
    let pulls = |twelve: Value| json!({ "pulls": { "contoso-labs/widgets#11": another, "contoso-labs/widgets#12": twelve } });
    serve(alice, pulls(pull("open", false, json!([]))));
    alice.at(NOW + 32 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    let did_now = (watched.looks, watched.ran, watched.acted.made);
    assert_eq!(did_now, (1, 1, 1), "{watched:?}");
    let link = format!("https://{WIDGETS}/pull/12");
    let opened = labeled(&format!("The pull request for this is open: {link}"));
    let reply = labeled(&replied(WIDGETS));
    assert_eq!(issue_comments(&acts, 5), [reply.clone(), opened.clone()]);
    let found = follow_of(&alice.profile, &id);
    assert_eq!(found.through.as_ref().and_then(|t| t.pull), Some(12));
    assert_eq!(found.runs, 1);
    let what = format!("issue {WIDGETS}#5 and its pull request {WIDGETS}#12");
    assert_eq!(found.what(), what);
    let runs = alice.runs();
    let report = runs.of_request(&id)[0];
    assert_eq!(report.follow.as_deref(), Some(found.id.as_str()));
    assert_eq!((report.model.clone(), report.model_calls), (None, 0));
    let comment = did(report, 1);
    assert_eq!(
        (comment.status, comment.policy),
        (Status::Done, Policy::Auto)
    );

    // Approved: reported.
    let approved = json!([{ "user": { "login": "ben" }, "state": "APPROVED" }]);
    serve(alice, pulls(pull("open", false, approved.clone())));
    alice.at(NOW + 62 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!((watched.ran, watched.acted.made), (1, 1), "{watched:?}");
    let approval = labeled(&format!("The pull request for this was approved: {link}"));

    // Merged: done, said on the issue, without counting as one of its reports.
    serve(alice, pulls(pull("closed", true, approved)));
    alice.at(NOW + 92 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    let did_now = (watched.looks, watched.done, watched.ran, watched.acted.made);
    assert_eq!(did_now, (1, 1, 1, 1), "{watched:?}");
    let merged = labeled(&format!("The pull request for this was merged: {link}"));
    assert_eq!(issue_comments(&acts, 5), [reply, opened, approval, merged]);
    let done = follow_of(&alice.profile, &id);
    let ended = (done.status, done.why.as_str(), done.evidence.as_deref());
    let why = "its pull request was merged";
    assert_eq!(ended, (FollowStatus::Done, why, Some("state: merged")));
    assert_eq!((done.runs, done.looks), (2, 4));

    // Done, it looks no more; each look counted on the handler's daily budget, and no model ran.
    alice.at(NOW + 5 * HOUR);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!(watched, Watched::default());
    assert_eq!(looks_today(alice), 4);
    assert_eq!(read_with(alice, &listed), vec![octo_token; 2]);
    assert_eq!(model.prompts().len(), 1);
}

/// A plan's pull request closed without being merged ends its follow-through: at the look that
/// finds it so, it gives up, with its note on the issue, where its plan replied, in Proofkin's
/// own words with the AI label, and hands the request over to Alice, who then holds it.
#[tokio::test]
async fn a_follow_through_gives_up_with_a_note_once_its_pull_request_closes_unmerged() {
    let acts = Acts::new();
    let alice = &acts.alice;
    let builtins = widgets_work(&acts, &[5], Policy::Auto, Policy::Auto);
    let model = proposing_plans(1);
    let item = assigned(WIDGETS, 5, octo(), NOW);
    let id = alice.ask(item, Verdict::Act, Some("work-item"), Some(WIDGETS));
    look(&acts, &model, &builtins).await;
    let closed = json!({
        "head": head(12, false), "state": "closed", "merged": false, "body": opened_by(7, "run-7"),
    });
    serve(
        alice,
        json!({ "pulls": { "contoso-labs/widgets#12": closed } }),
    );

    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    let did_now = (watched.looks, watched.handed_over, watched.acted.made);
    assert_eq!(did_now, (1, 1, 1), "{watched:?}");
    let noted = [labeled(&replied(WIDGETS)), labeled(TAKES_OVER)];
    assert_eq!(issue_comments(&acts, 5), noted);
    let ended = follow_of(&alice.profile, &id);
    let why = "its pull request was closed without being merged";
    let ending = (
        ended.status,
        ended.why.as_str(),
        ended.through.unwrap().pull,
    );
    assert_eq!(ending, (FollowStatus::Stopped, why, Some(12)));
    let request = Requests::load(&alice.profile)
        .unwrap()
        .get(&id)
        .cloned()
        .unwrap();
    let held = request.held.unwrap();
    assert_eq!(
        (held.handler.as_str(), held.why.as_str()),
        ("work-item", why)
    );

    // Ended, it looks no more.
    alice.at(NOW + 5 * HOUR);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!(watched, Watched::default());
}

/// Each plan of a request is followed through on its own. One request named two issues, each
/// with its plan; when one plan's pull request is closed without being merged, its
/// follow-through hands the request over to Alice, with its note on its issue, and the other
/// follows its own plan on through that hand-over, reporting its pull request approved. Its
/// issue gets no other plan while it does, even once Alice has the request triaged again. When
/// the request then leaves the Inbox, as its retention period removes it, the follow-through
/// goes on without it: once its pull request merged, it says so on its issue and is done.
#[tokio::test]
async fn each_plan_of_a_request_is_followed_through_on_its_own_past_the_others_hand_over() {
    let acts = Acts::new();
    let alice = &acts.alice;
    let builtins = widgets_work(&acts, &[5, 6], Policy::Auto, Policy::Auto);
    acts.plans.next.lock().unwrap().extend([
        Started {
            plan: 8,
            run: "run-8".into(),
        },
        Started {
            plan: 9,
            run: "run-9".into(),
        },
    ]);
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let both = proposing(json!([
        propose("plan", "T1", None, "Make the change."),
        propose("plan", "T2", None, "Make the other change."),
    ]));
    let model = Model::new(vec![both, nothing()]);
    let asked = format!("Can you take https://{WIDGETS}/issues/5 and https://{WIDGETS}/issues/6?");
    let item = teams("t1", ADA, CHAT, &asked, NOW);
    let id = alice.ask(item, Verdict::Act, Some("work-item"), None);
    look(&acts, &model, &builtins).await;
    assert_eq!(acts.plans.started.lock().unwrap().len(), 2);
    let following = |number: u64| {
        let issue = Thing::Issue {
            repo: WIDGETS.into(),
            number,
        };
        let follows = Follows::load(&alice.profile).unwrap();
        let of = follows.of_request(&id);
        of.into_iter()
            .find(|follow| follow.thing == issue)
            .cloned()
            .unwrap()
    };
    assert_eq!(following(5).through.unwrap().run, "run-8");
    assert_eq!(following(6).through.unwrap().run, "run-9");

    // Issue 5's pull request is closed without being merged: its follow-through hands the
    // request over to Alice, with its note on issue 5; issue 6's reports its pull request open.
    let closed = json!({
        "head": head(12, false), "state": "closed", "merged": false, "body": opened_by(8, "run-8"),
    });
    let pulls = |state: &str, merged: bool, reviews: Value| {
        let thirteen = json!({
            "head": head(13, false), "state": state, "merged": merged, "reviews": reviews,
            "body": opened_by(9, "run-9"),
        });
        json!({ "pulls": {
            "contoso-labs/widgets#12": closed.clone(), "contoso-labs/widgets#13": thirteen,
        } })
    };
    serve(alice, pulls("open", false, json!([])));
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    let did_now = (watched.looks, watched.handed_over, watched.ran);
    assert_eq!(did_now, (2, 1, 1), "{watched:?}");
    let reply = labeled(&replied(WIDGETS));
    assert_eq!(
        issue_comments(&acts, 5),
        [reply.clone(), labeled(TAKES_OVER)]
    );
    let held = |id: &str| {
        let requests = Requests::load(&alice.profile).unwrap();
        requests.get(id).and_then(|request| request.held.clone())
    };
    assert!(held(&id).is_some());
    let link = format!("https://{WIDGETS}/pull/13");
    let opened = labeled(&format!("The pull request for this is open: {link}"));
    assert_eq!(issue_comments(&acts, 6), [reply.clone(), opened.clone()]);

    // The request held doesn't stop issue 6's follow-through, which follows its own plan: it
    // reports its pull request approved.
    let approved = json!([{ "user": { "login": "ben" }, "state": "APPROVED" }]);
    serve(alice, pulls("open", false, approved.clone()));
    alice.at(NOW + 32 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    let did_now = (watched.looks, watched.stopped, watched.ran);
    assert_eq!(did_now, (1, 0, 1), "{watched:?}");
    assert!(held(&id).is_some() && following(6).following());
    let approval = labeled(&format!("The pull request for this was approved: {link}"));
    assert_eq!(
        issue_comments(&acts, 6),
        [reply.clone(), opened.clone(), approval.clone()]
    );

    // Alice has the request triaged again: issue 6 gets no other plan while its plan is followed
    // through; issue 5, whose follow-through ended, may.
    Requests::update(&alice.profile, |requests| requests.retriage(&id)).unwrap();
    alice.at(NOW + 40 * MINUTE);
    let again = teams("t2", ADA, CHAT, &asked, NOW + 40 * MINUTE);
    let joined = alice.ask(again, Verdict::Act, Some("work-item"), None);
    assert_eq!(joined, id, "it joins the request");
    let looked = look(&acts, &model, &builtins).await;
    assert_eq!(looked.runs, 1, "{looked:?}");
    let runs = alice.runs();
    let run = runs
        .of_request(&id)
        .into_iter()
        .find(|run| run.follow.is_none())
        .unwrap();
    let not_again = format!(
        "issue {WIDGETS}#6: a plan for it started already, and Proofkin follows it through \
         (follow {}): stop that follow to plan for it again",
        following(6).id
    );
    assert_eq!(run.left_out, [not_again]);
    let prompt = &model.prompts()[1];
    let five = format!("- T1: issue {WIDGETS}#5 (actions: comment, plan)\n");
    assert!(prompt.contains(&five), "{prompt}");
    assert!(!prompt.contains("- T2:"), "{prompt}");

    // The request leaves the Inbox, as its retention period removes it: issue 6's
    // follow-through goes on without it, and once its pull request merged, it says so on issue 6
    // and is done.
    Requests::update(&alice.profile, |requests| {
        requests.requests.retain(|request| request.id != id);
        Ok(())
    })
    .unwrap();
    serve(alice, pulls("closed", true, approved));
    alice.at(NOW + 62 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    let did_now = (watched.looks, watched.done, watched.stopped);
    assert_eq!(did_now, (1, 1, 0), "{watched:?}");
    let merged = labeled(&format!("The pull request for this was merged: {link}"));
    assert_eq!(issue_comments(&acts, 6), [reply, opened, approval, merged]);
    let done = following(6);
    let ended = (done.status, done.why.as_str());
    assert_eq!(ended, (FollowStatus::Done, "its pull request was merged"));
}

/// The app project's Azure Repos pull request `number`, opened by a pull request step of plan
/// `plan`'s run `run`, active.
fn azure_pull_request(number: u64, plan: u64, run: &str) -> Value {
    json!({
        "pullRequestId": number, "status": "active", "isDraft": false,
        "targetRefName": "refs/heads/main", "mergeStatus": "succeeded",
        "lastMergeSourceCommit": { "commitId": head(number, false) },
        "repository": { "name": "app", "project": { "name": "app" } },
        "reviewers": [], "description": opened_by(plan, run),
    })
}

/// A plan the handler started for an Azure Boards work item assigned to Alice is followed
/// through with az and the repository's account: the work item's state and its category, and
/// the Azure Repos pull request whose description names the plan's run, though a template before
/// it takes all Azure DevOps lists of a description (#4643), and not another plan's that names
/// that run before Proofkin's own part, which it reports on the work item as a comment once open. Of the descriptions the list cut, it reads whole only those from tasks'
/// branches. Its pull request doesn't merge within its time bound: at
/// its first look past it, it gives up without reading anything, with a note on the work item,
/// in Proofkin's own words with the AI label, that Alice takes it from here, by the handler's
/// comment policy there; and it hands the request over to her.
#[tokio::test]
async fn a_plan_for_a_work_item_gives_up_at_its_time_bound_with_a_note_on_it() {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.connect(APP, ada());
    on_for_inbox(alice, APP, RepoChange::default());
    settings(alice, json!({ "members": { APP: ["#builders"] } }));
    let item = json!({
        "id": 21, "type": "User Story", "title": "Story 21",
        "description": "<p>The cache takes 3 s to warm up.</p>", "state": "Active",
        "comments": [], "assignedTo": "ada@contoso.com",
    });
    let state = json!({ "user": "ada@contoso.com", "boards": { "items": [item] }, "prs": [] });
    alice.azure(state);
    acts.plans_work_in(&[APP]);
    *acts.plans.drafts.lock().unwrap() = Some(plan_on("#builders:app", "#builders:app"));
    let builtins = take_work(alice);
    acting_by(alice, &builtins, Policy::Auto, Policy::Auto);
    let model = proposing_plans(1);
    let asked = work_item(21, "eve@contoso.com", NOW);
    let id = alice.ask(asked, Verdict::Act, Some("work-item"), Some(APP));
    look(&acts, &model, &builtins).await;
    let started = follow_of(&alice.profile, &id);
    let on_21 = Thing::WorkItem {
        repo: APP.into(),
        id: 21,
    };
    let plan = Through {
        repo: APP.into(),
        plan: 7,
        run: "run-7".into(),
        pull: None,
    };
    assert_eq!((&started.thing, &started.through), (&on_21, &Some(plan)));
    assert!(
        !follows::wants_workiq(&alice.profile).unwrap(),
        "a follow-through reads and posts with its repository's account alone"
    );

    // Its first look reads the work item with az: no pull request yet.
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!(watched.looks, 1, "{watched:?}");
    let facts = follow_of(&alice.profile, &id).seen.unwrap().facts;
    let read = [("item category", "InProgress"), ("item state", "Active")];
    let read = read.map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(facts, BTreeMap::from(read));

    // The plan's pull request opens on Azure Repos, after another plan's: reported.
    let mut state = acts.az_state();
    let under_template = |number: u64, run: &str, branch: &str| {
        let mut pull = azure_pull_request(number, number, run);
        let own = crate::pulls::body::marked(&opened_by(number, run));
        pull["description"] = json!(format!("{}\n{own}", "- [ ] Tested\n".repeat(40)));
        pull["sourceRefName"] = json!(format!("refs/heads/{branch}"));
        pull
    };
    let mut names_seven = under_template(4, "run-4", "p2p/alice/4-1");
    let text = names_seven["description"].as_str().unwrap();
    names_seven["description"] = json!(format!("Goes on from plan 7 (run `run-7`).\n\n{text}"));
    state["prs"] = json!([
        names_seven,
        under_template(5, "run-5", "ada/fix"),
        under_template(6, "run-6", "p2p/alice/6-1"),
        under_template(7, "run-7", "p2p/alice/7-1"),
    ]);
    alice.azure(state);
    alice.at(NOW + 32 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!((watched.ran, watched.acted.made), (1, 1), "{watched:?}");
    let link = "https://dev.azure.com/acme/app/_git/app/pullrequest/7";
    let opened = labeled(&format!("The pull request for this is open: {link}"));
    let reply = labeled(&replied(APP));
    assert_eq!(
        work_item_comments(&acts, 21),
        [reply.clone(), opened.clone()]
    );
    let listed: Vec<Value> = acts
        .az_lines("calls.jsonl")
        .into_iter()
        .filter(|call| call["args"][0] == "repos" && call["args"][2] == "list")
        .map(|call| call["args"].clone())
        .collect();
    let list = json!([
        "repos",
        "pr",
        "list",
        "--organization=https://dev.azure.com/acme",
        "--project=app",
        "--repository=app",
        "--status=all",
        "--top=100",
        "--output",
        "json",
    ]);
    assert_eq!(
        listed,
        [list.clone(), list],
        "it lists them until it finds it"
    );
    let shown: Vec<Value> = acts
        .az_lines("calls.jsonl")
        .into_iter()
        .filter(|call| call["args"][0] == "repos" && call["args"][2] == "show")
        .map(|call| call["args"][3].clone())
        .collect();
    assert_eq!(
        shown,
        ["--id=4", "--id=6", "--id=7", "--id=7"],
        "each that was cut from a task's branch, then its own for its facts"
    );

    // Its time bound passes before the pull request merges: it gives up, with a note on the
    // work item, and hands the request over to Alice.
    alice.at(NOW + 7 * 24 * HOUR);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    let did_now = (watched.looks, watched.handed_over, watched.acted.made);
    assert_eq!(did_now, (0, 1, 1), "{watched:?}");
    let noted = labeled(TAKES_OVER);
    assert_eq!(work_item_comments(&acts, 21), [reply, opened, noted]);
    let ended = follow_of(&alice.profile, &id);
    let why = "it reached its time bound, 168 hours after it started";
    let ending = (ended.status, ended.why.as_str());
    assert_eq!(ending, (FollowStatus::TimedOut, why));
    let runs = alice.runs();
    let note = runs.of_request(&id)[0];
    assert_eq!(note.follow.as_deref(), Some(ended.id.as_str()));
    let said = format!(
        "its note to the people it was acting with is run {}",
        note.id
    );
    assert_eq!(ended.note, Some(said));
    let request = Requests::load(&alice.profile)
        .unwrap()
        .get(&id)
        .cloned()
        .unwrap();
    assert_eq!(request.state, State::Waiting);
    let held = request.held.unwrap();
    assert_eq!(
        (held.handler.as_str(), held.why.as_str()),
        ("work-item", why)
    );
    assert_eq!(
        looks_today(alice),
        0,
        "the look past its bound read nothing"
    );
    assert_eq!(model.prompts().len(), 1);
}

/// Follow-throughs are kept across a restart of the agent, with their plan's run, what they last
/// saw, their next look and their deadline. After a restart within its time bound, one doesn't
/// look before its next look, then finds that its plan's pull request merged meanwhile, says so
/// on its issue and is done; one whose time bound passed while the agent was stopped gives up
/// at its first look, with its note on its issue, where its plan replied.
#[tokio::test]
async fn follow_throughs_go_on_after_a_restart_within_their_time_bound() {
    let acts = Acts::new();
    let alice = &acts.alice;
    let builtins = widgets_work(&acts, &[5, 6], Policy::Auto, Policy::Auto);
    let model = proposing_plans(2);
    acts.plans.next.lock().unwrap().extend([
        Started {
            plan: 8,
            run: "run-8".into(),
        },
        Started {
            plan: 9,
            run: "run-9".into(),
        },
    ]);
    // Issue 5's plan is followed for an hour, issue 6's for the built-in's 7 days.
    following_for(alice, &builtins, 1);
    let five = alice.ask(
        assigned(WIDGETS, 5, octo(), NOW),
        Verdict::Act,
        Some("work-item"),
        Some(WIDGETS),
    );
    look(&acts, &model, &builtins).await;
    following_for(alice, &builtins, 7 * 24);
    alice.at(NOW + MINUTE);
    let six = alice.ask(
        assigned(WIDGETS, 6, octo(), NOW + MINUTE),
        Verdict::Act,
        Some("work-item"),
        Some(WIDGETS),
    );
    look(&acts, &model, &builtins).await;
    let deadlines = (
        follow_of(&alice.profile, &five).deadline,
        follow_of(&alice.profile, &six).deadline,
    );
    assert_eq!(deadlines, (NOW + HOUR, NOW + MINUTE + 7 * 24 * HOUR));
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!(watched.looks, 2, "{watched:?}");
    let before = Follows::load(&alice.profile).unwrap();

    // The agent restarts: its follow-throughs are as they were.
    drop(listener);
    let restarted = Profile::open_in(alice.root.path(), "alice").unwrap();
    assert_eq!(Follows::load(&restarted).unwrap(), before);
    let kept = follow_of(&restarted, &six);
    let plan = Through {
        repo: WIDGETS.into(),
        plan: 9,
        run: "run-9".into(),
        pull: None,
    };
    let times = (kept.next, kept.deadline);
    assert_eq!(kept.through, Some(plan));
    assert_eq!(
        times,
        (Some(NOW + 32 * MINUTE), NOW + MINUTE + 7 * 24 * HOUR)
    );
    let mut listener = self::listener();
    let calls = acts.gh_writes().len();
    let reads = alice.gh_calls().len();
    alice.at(NOW + 20 * MINUTE);
    let watched = follow_on(&acts, &restarted, &model, &mut listener).await;
    assert_eq!(watched, Watched::default());
    let now = (acts.gh_writes().len(), alice.gh_calls().len());
    assert_eq!(now, (calls, reads), "before their next look, neither looks");

    // Meanwhile issue 6's plan opened its pull request, which merged; issue 5's time bound
    // passed.
    let merged = json!({
        "head": head(14, false), "state": "closed", "merged": true, "body": opened_by(9, "run-9"),
    });
    serve(
        alice,
        json!({ "pulls": { "contoso-labs/widgets#14": merged } }),
    );
    alice.at(NOW + 2 * HOUR);
    let watched = follow_on(&acts, &restarted, &model, &mut listener).await;
    let did_now = (watched.looks, watched.done, watched.handed_over);
    assert_eq!(did_now, (1, 1, 1), "{watched:?}");
    let given_up = follow_of(&restarted, &five);
    let why = "it reached its time bound, 1 hours after it started";
    let ending = (given_up.status, given_up.why.as_str());
    assert_eq!(ending, (FollowStatus::TimedOut, why));
    let noted = [labeled(&replied(WIDGETS)), labeled(TAKES_OVER)];
    assert_eq!(issue_comments(&acts, 5), noted);
    let done = follow_of(&restarted, &six);
    let ending = (
        done.status,
        done.evidence.as_deref(),
        done.through.unwrap().pull,
    );
    assert_eq!(
        ending,
        (FollowStatus::Done, Some("state: merged"), Some(14))
    );
    let link = format!("https://{WIDGETS}/pull/14");
    let reported = [
        labeled(&replied(WIDGETS)),
        labeled(&format!("The pull request for this was merged: {link}")),
    ];
    assert_eq!(issue_comments(&acts, 6), reported);
    assert_eq!(model.prompts().len(), 2);
}

/// An issue gets one plan at a time: while Proofkin follows a plan the handler started for it
/// through, the handler doesn't plan for it again. When its request is triaged again, as when
/// someone comments on the issue, the handler leaves the issue out, saying why, and with nothing
/// left its run is refused and no model is asked: no other plan starts, and nothing more is
/// posted. A comment triaged as for Alice's information doesn't end the follow-through, which
/// follows the plan, not the request's triage. Of two plans for an issue that waited for Alice's
/// sign-off, the one she signs off second doesn't start, nor reply. Once she stops the
/// follow-through, a new triage plans for the issue again.
#[tokio::test]
async fn an_issue_gets_no_other_plan_while_its_plan_is_followed_through() {
    let acts = Acts::new();
    let alice = &acts.alice;
    let builtins = widgets_work(&acts, &[5, 6], Policy::Auto, Policy::Auto);
    let model = proposing_plans(4);
    acts.plans.next.lock().unwrap().extend([
        Started {
            plan: 8,
            run: "run-8".into(),
        },
        Started {
            plan: 9,
            run: "run-9".into(),
        },
        Started {
            plan: 10,
            run: "run-10".into(),
        },
    ]);
    let notified = |number: u64, at: u64| {
        let item = assigned(WIDGETS, number, octo(), at);
        alice.ask(item, Verdict::Act, Some("work-item"), Some(WIDGETS))
    };
    let started = || acts.plans.started.lock().unwrap().len();
    let not_again = |id: &str| {
        format!(
            "a plan for it started already, and Proofkin follows it through (follow {id}): stop \
             that follow to plan for it again"
        )
    };
    let five = notified(5, NOW);
    look(&acts, &model, &builtins).await;
    let followed = follow_of(&alice.profile, &five);
    assert_eq!(started(), 1);

    // Someone comments on issue 5: its request is triaged again, but issue 5 isn't the
    // handler's to plan again.
    alice.at(NOW + MINUTE);
    assert_eq!(
        notified(5, NOW + MINUTE),
        five,
        "it joins the issue's request"
    );
    let looked = look(&acts, &model, &builtins).await;
    assert_eq!((looked.runs, looked.refused), (1, 1), "{looked:?}");
    let run = alice.runs().of_request(&five)[0].clone();
    let left_out = [
        format!("issue {WIDGETS}#5: {}", not_again(&followed.id)),
        format!(
            "repository {WIDGETS}: this handler takes an issue or a work item assigned to you, \
             not a whole repository"
        ),
    ];
    assert_eq!(
        (run.outcome, run.why.as_str(), run.left_out),
        (Outcome::Refused, NOTHING_IN_SCOPE, left_out.to_vec())
    );
    assert_eq!(model.prompts().len(), 1, "no model is asked");
    assert_eq!(started(), 1);
    assert_eq!(issue_comments(&acts, 5), [labeled(&replied(WIDGETS))]);

    // A comment triaged as for Alice's information alone doesn't end the follow-through: it
    // follows the plan, not the request's triage, so a later triage gets no other plan either.
    alice.at(NOW + 2 * MINUTE);
    let item = assigned(WIDGETS, 5, octo(), NOW + 2 * MINUTE);
    alice.ask(item, Verdict::Fyi, None, None);
    let mut listener = listener();
    let watched = follow_on(&acts, &alice.profile, &model, &mut listener).await;
    assert_eq!((watched.looks, watched.stopped), (1, 0), "{watched:?}");
    assert!(follow_of(&alice.profile, &five).following());
    alice.at(NOW + 3 * MINUTE);
    notified(5, NOW + 3 * MINUTE);
    let looked = look(&acts, &model, &builtins).await;
    assert_eq!((looked.runs, looked.refused), (1, 1), "{looked:?}");
    assert_eq!((model.prompts().len(), started()), (1, 1));

    // Two plans for issue 6 wait for Alice's sign-off: the first starts, the second doesn't.
    acting_by(alice, &builtins, Policy::Ask, Policy::Auto);
    let six = notified(6, NOW + 3 * MINUTE);
    look(&acts, &model, &builtins).await;
    alice.at(NOW + 4 * MINUTE);
    notified(6, NOW + 4 * MINUTE);
    look(&acts, &model, &builtins).await;
    let runs = alice.runs();
    let asked: Vec<Run> = runs.of_request(&six).into_iter().cloned().collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
    let signed = acts.sign_off(&asked[1], 1).await.unwrap().acted.unwrap();
    assert_eq!(signed.status, Status::Done, "{signed:?}");
    let signed = acts.sign_off(&asked[0], 1).await.unwrap().acted.unwrap();
    let id = follow_of(&alice.profile, &six).id;
    let refused = format!("Not made: the plan didn't start: {}", not_again(&id));
    assert_eq!(
        (signed.status, signed.ended.unwrap().text),
        (Status::Failed, refused)
    );
    assert_eq!(started(), 2);
    assert_eq!(issue_comments(&acts, 6), [labeled(&replied(WIDGETS))]);

    // Once Alice stops issue 5's follow-through, a new triage plans for it again.
    follows::stop(&alice.profile, &followed.id, NOW + 5 * MINUTE).unwrap();
    acting_by(alice, &builtins, Policy::Auto, Policy::Auto);
    alice.at(NOW + 5 * MINUTE);
    notified(5, NOW + 5 * MINUTE);
    look(&acts, &model, &builtins).await;
    assert_eq!(started(), 3);
    assert_eq!(
        issue_comments(&acts, 5),
        vec![labeled(&replied(WIDGETS)); 2]
    );
    let follows = Follows::load(&alice.profile).unwrap();
    let again = follows.of_request(&five)[0];
    let plan = (again.following(), again.through.as_ref().map(|t| t.plan));
    assert_eq!(plan, (true, Some(10)));
    assert_eq!(model.prompts().len(), 4);
}

/// The handler's settings are saved through [`assigned_work::set`], as `proofkin inbox
/// assigned-work set` and the web UI's API save them, under their lock: a repository named by
/// its URL is kept as the Inbox names it, members once and without their `@`, a host in lower
/// case and each name once. Settings that aren't valid, a repository that isn't connected, and
/// taking away what they don't have are refused, naming what is wrong, and change nothing. They
/// are enforced: a plan is drafted only for a work repository's issue assigned to one of Alice's
/// own names, told only the members saved; and once she takes the repository's members away,
/// no plan is drafted for its work. The web UI replaces them whole.
#[tokio::test]
async fn the_handlers_settings_are_saved_checked_and_enforced() {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.connect(WIDGETS, octo());
    alice.connect(GADGETS, octo());
    let work = RepoChange {
        work: Some(true),
        ..RepoChange::default()
    };
    on_for_inbox(alice, WIDGETS, work);
    on_for_inbox(alice, GADGETS, RepoChange::default());
    serve(
        alice,
        json!({
            "repos": {
                WIDGETS_SLUG: { "private": true },
                "contoso-labs/gadgets": { "private": true },
            },
            "issues": {
                "5": issue(WIDGETS_SLUG, "Cache the widgets", &["alice-gh"]),
                "6": issue(WIDGETS_SLUG, "Cache the gizmos", &["alice-gh"]),
                "7": issue("contoso-labs/gadgets", "Cache the gadgets", &["alice-gh"]),
            },
        }),
    );
    let builtins = take_work(alice);
    acting_by(alice, &builtins, Policy::Practice, Policy::Practice);
    let on_devbox1 = plan_on("@devbox1:widgets pin=strict", "@devbox1:widgets");
    *acts.plans.drafts.lock().unwrap() = Some(on_devbox1);
    let saved = assigned_work::set(
        &alice.profile,
        SettingsChange {
            work_repositories_only: Some(true),
            me: BTreeMap::from([(
                "GitHub.com".to_owned(),
                vec!["alice-gh".to_owned(), "Alice-GH".to_owned()],
            )]),
            members: BTreeMap::from([(
                format!("https://{WIDGETS}"),
                vec![
                    "@devbox1".to_owned(),
                    "#work".to_owned(),
                    "devbox1".to_owned(),
                ],
            )]),
            ..SettingsChange::default()
        },
    )
    .unwrap();
    let expected = Settings {
        work_repositories_only: true,
        me: BTreeMap::from([("github.com".to_owned(), vec!["alice-gh".to_owned()])]),
        members: BTreeMap::from([(
            WIDGETS.to_owned(),
            vec!["devbox1".to_owned(), "#work".to_owned()],
        )]),
    };
    assert_eq!(saved, expected);
    assert_eq!(Settings::load(&alice.profile).unwrap(), expected);
    let shown = format!(
        "  work repositories only  yes\n  your names              github.com: alice-gh\n  \
         members                 {WIDGETS}: devbox1, #work\n"
    );
    assert_eq!(expected.describe(), shown);

    // What isn't valid is refused, naming what is wrong, and changes nothing.
    let path = Settings::path(&alice.profile);
    let kept = std::fs::read(&path).unwrap();
    let refused = |change: SettingsChange| {
        let (field, why) = assigned_work::set(&alice.profile, change).unwrap_err();
        (field, format!("{why:#}"))
    };
    let members = |repo: &str, listed: &[&str]| SettingsChange {
        members: BTreeMap::from([(
            repo.to_owned(),
            listed.iter().map(|m| (*m).to_owned()).collect(),
        )]),
        ..SettingsChange::default()
    };
    let (field, why) = refused(members("github.com/contoso-labs/site", &["devbox1"]));
    assert_eq!(field, "members");
    assert!(
        why.starts_with("\"members\" names a repository: \"github.com/contoso-labs/site\" isn't a connected repository"),
        "{why}"
    );
    let not_a_member = "\"dev box\" isn't a member: name a peer by its name on your allowlist, \
                        and a squad as #squad";
    let wrong = refused(members(WIDGETS, &["dev box"]));
    assert_eq!(wrong, ("members", not_a_member.to_owned()));
    let none = format!("\"{GADGETS}\" has no members to take away");
    assert_eq!(refused(members(GADGETS, &[])), ("members", none));
    let me = SettingsChange {
        me: BTreeMap::from([("github.com".to_owned(), vec!["alice smith".to_owned()])]),
        ..SettingsChange::default()
    };
    let login = "\"alice smith\" isn't a login on github.com".to_owned();
    assert_eq!(refused(me), ("me", login));
    assert_eq!(std::fs::read(&path).unwrap(), kept);

    // Enforced: of two issues assigned to alice-gh, only the work repository's is taken, and its
    // plan is drafted for the members saved.
    let model = proposing_plans(2);
    let asked = format!("Please take https://{WIDGETS}/issues/5 and https://{GADGETS}/issues/7");
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let id = alice.ask(
        teams("t1", ADA, CHAT, &asked, NOW),
        Verdict::Act,
        Some("work-item"),
        None,
    );
    look(&acts, &model, &builtins).await;
    let run = run_on(alice, &id);
    let not_work = format!(
        "issue {GADGETS}#7: {GADGETS} isn't a work repository, and your assigned-work settings \
         take work in work repositories only"
    );
    assert_eq!(run.left_out, [not_work]);
    let planned = did(&run, 1);
    assert_eq!(planned.status, Status::Practice);
    let at = planned.change.unwrap().at;
    assert_eq!(
        (&at["issue"], &at["members"]),
        (
            &json!("contoso-labs/widgets#5"),
            &json!(["devbox1", "#work"])
        )
    );

    // Once Alice takes widgets' members away, no plan is drafted for its work.
    let taken = assigned_work::set(&alice.profile, members(&WIDGETS.to_uppercase(), &[])).unwrap();
    assert!(taken.members.is_empty());
    let item = assigned(WIDGETS, 6, octo(), NOW + MINUTE);
    let id = alice.ask(item, Verdict::Act, Some("work-item"), Some(WIDGETS));
    alice.at(NOW + MINUTE);
    look(&acts, &model, &builtins).await;
    let planned = did(&run_on(alice, &id), 1);
    let no_members = format!(
        "its plan couldn't be drafted: no member may work on {WIDGETS}: name the peers or squads \
         that may in your assigned-work settings (\"members\" in inbox/assigned-work.json)"
    );
    assert_eq!((planned.status, planned.why), (Status::Failed, no_members));

    // The web UI gives them whole: what it leaves out goes.
    let whole = SettingsChange {
        work_repositories_only: Some(false),
        members: BTreeMap::from([(GADGETS.to_owned(), vec!["#any".to_owned()])]),
        all_me: true,
        all_members: true,
        ..SettingsChange::default()
    };
    let replaced = assigned_work::set(&alice.profile, whole).unwrap();
    let expected = Settings {
        work_repositories_only: false,
        me: BTreeMap::new(),
        members: BTreeMap::from([(GADGETS.to_owned(), vec!["#any".to_owned()])]),
    };
    assert_eq!(replaced, expected);
    assert_eq!(Settings::load(&alice.profile).unwrap(), expected);
}
