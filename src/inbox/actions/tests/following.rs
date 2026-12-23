//! The follows (see [`crate::inbox::actions::follows`]) against the fake model, Work IQ (Teams
//! and mail), gh and az of the engine's tests: a follow that ends once what it waits for came,
//! looking every few minutes; one past its time bound and one past its max runs, which each
//! tell the people its handler was acting with that the owner takes over, and hand the request
//! over to them; follows resumed after a restart; and a pull request follow on github.com, which
//! listens to its events through the agent's subscription and reads the pull request again
//! after each reconnect.

use std::time::Duration;

use tokio::sync::Notify;

use super::acting::{Acts, LABEL, did, head, propose};
use super::*;
use crate::github_events::{Hub, Timing};
use crate::inbox::State;
use crate::inbox::actions::follows;
use crate::standin::chats::tests::{message, user};
use crate::workiq::changes::ACTION_TOOL;

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
/// A repository on a GHE.com host.
const TOOLS: &str = "fabrikam.ghe.com/team/tools";
/// What a handler's note says when its follow hands a request over to Alice.
const TAKES_OVER: &str = "I've stopped following this up: Alice Smith takes it from here.";

/// A listener with no subscription yet, as the agent's at its start, on a hub of its own whose
/// forwards connect again `retry` after one ended, then twice that.
fn listener_retrying(retry: Duration) -> Listener {
    let timing = Timing {
        retry_soon: retry,
        retry_later: 2 * retry,
        ..Timing::default()
    };
    let hub = Hub::with_timing(timing);
    Listener::on(hub, Arc::new(Notify::new()), Arc::new(Store::default()))
}

/// A listener with no subscription yet, as the agent's at its start.
fn listener() -> Listener {
    listener_retrying(Duration::from_millis(200))
}

/// What the follows of `profile` do at one look of the engine: their looks without the model,
/// then the checks and the runs with `model`, through `listener`'s subscriptions.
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

/// What Alice's follows do at one look of the engine.
async fn follow(acts: &Acts, model: &Model, listener: &mut Listener) -> Watched {
    follow_on(acts, &acts.alice.profile, model, listener).await
}

/// Looks again and again, until what the follows did and Alice's only follow are as `done`
/// wants them, within 20 seconds: what a subscription hears comes in its own time.
async fn until(
    acts: &Acts,
    model: &Model,
    listener: &mut Listener,
    done: impl Fn(&Watched, &Followed) -> bool,
) -> Watched {
    for _ in 0..400 {
        let watched = follow(acts, model, listener).await;
        if done(&watched, &the_follow(&acts.alice.profile)) {
            return watched;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the follow didn't hear what it waited for");
}

/// The only follow of `profile`.
fn the_follow(profile: &Profile) -> Followed {
    let follows = Follows::load(profile).unwrap();
    assert_eq!(follows.follows.len(), 1, "{follows:?}");
    follows.follows[0].clone()
}

/// The follow of `profile` on request `id`.
fn follow_of(profile: &Profile, id: &str) -> Followed {
    let follows = Follows::load(profile).unwrap();
    follows.of_request(id)[0].clone()
}

/// A handler of the kind `kind` that takes `action` at `policy` and follows as `follow` says.
fn following(kind: &str, action: ActionKind, policy: Policy, follow: Follow) -> Handler {
    Handler {
        actions: BTreeMap::from([(action, ActionPolicy::of(policy))]),
        auto: AutoWhen::Always,
        follow: Some(follow),
        ..Handler::new(kind, &format!("Someone asks Alice for a {kind}"))
    }
}

/// A follow until `until`, looking every `every` minutes, for `hours` hours and `runs` runs.
fn bounded(until: Until, every: u32, hours: u32, runs: u32) -> Follow {
    Follow {
        every_mins: every,
        for_hours: hours,
        max_runs: runs,
        ..Follow::new(until)
    }
}

/// Sets each key of `set` in what Alice's fake gh serves.
fn github(alice: &Alice, set: Value) {
    let path = format!("{}.github.json", alice.gh_log.display());
    let mut kept: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}));
    for (key, value) in set.as_object().unwrap() {
        kept[key] = value.clone();
    }
    std::fs::write(path, kept.to_string()).unwrap();
}

/// Has the fake gh's subscription that waits for `name` print its events.
fn signal(alice: &Alice, name: &str) {
    std::fs::write(format!("{}.{name}", alice.gh_log.display()), "").unwrap();
}

/// The fake gh's calls: each one's arguments, and its token.
fn gh_log(alice: &Alice) -> Vec<(Vec<String>, Option<String>)> {
    let log = std::fs::read_to_string(&alice.gh_log).unwrap_or_default();
    log.lines()
        .map(|line| {
            let call: Value = serde_json::from_str(line).unwrap();
            let args = serde_json::from_value(call["args"].clone()).unwrap();
            (args, call["token"].as_str().map(str::to_owned))
        })
        .collect()
}

/// How many times the fake gh read `endpoint`.
fn reads(alice: &Alice, endpoint: &str) -> usize {
    let read = |args: &Vec<String>| {
        args.last().is_some_and(|last| last == endpoint) && args.iter().any(|arg| arg == "GET")
    };
    gh_log(alice).iter().filter(|(args, _)| read(args)).count()
}

/// `secs` (seconds since the Unix epoch) as Microsoft Graph gives a time.
fn graph_time(secs: u64) -> String {
    let at = chrono::DateTime::from_timestamp(i64::try_from(secs).unwrap(), 0).unwrap();
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The app repository's Azure Repos pull request 7 at `head`, with the reviewers' `votes`.
fn azure_pr(head: &str, votes: &[(&str, i64)]) -> Value {
    let reviewers: Vec<Value> = votes
        .iter()
        .map(|(who, vote)| json!({ "uniqueName": who, "displayName": who, "vote": vote }))
        .collect();
    json!({
        "pullRequestId": 7, "status": "active", "isDraft": false,
        "targetRefName": "refs/heads/main", "mergeStatus": "succeeded",
        "lastMergeSourceCommit": { "commitId": head },
        "repository": { "name": "app", "project": { "name": "app" } },
        "reviewers": reviewers,
    })
}

/// A pull request follow on Azure Repos looks every few minutes with the repository's account
/// (az): its first look is the baseline, it doesn't look before its next look, and a push that
/// moved the pull request's head is a change that runs the handler again on what changed, as
/// data, under its policy (a review, made on its own), and counts as one of its runs. Once a
/// reviewer approves, the follow is done, without the model, saying what showed it, and looks
/// no more.
#[tokio::test]
async fn a_pull_request_follow_looks_every_few_minutes_and_is_done_once_approved() {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.connect(APP, ada());
    alice.azure(json!({ "user": "ada@contoso.com", "prs": [azure_pr(&head(7, false), &[])] }));
    let set_pr = |pr: Value| {
        let mut state = acts.az_state();
        state["prs"] = json!([pr]);
        alice.azure(state);
    };
    let shows = || {
        let calls = acts.az_lines("calls.jsonl");
        let show = [
            "repos",
            "pr",
            "show",
            "--id=7",
            "--organization=https://dev.azure.com/acme",
        ];
        let shown = |call: &&Value| {
            show.iter()
                .enumerate()
                .all(|(n, arg)| call["args"][n] == *arg)
        };
        calls.iter().filter(shown).count()
    };
    let bounds = bounded(Until::PullRequestApproved, 10, 48, 5);
    let review = following("review", ActionKind::Review, Policy::Auto, bounds);
    handlers::add(&alice.profile, review, &[]).unwrap();
    let asked = azure_pull(7, "ben@contoso.com", NOW);
    let id = alice.ask(asked, Verdict::Act, Some("review"), Some(APP));
    let model = Model::new(vec![
        proposing(json!([propose("review", "T1", None, "It needs a test.")])),
        proposing(json!([propose(
            "review",
            "T1",
            None,
            "Thanks: the test covers it."
        )])),
    ]);

    // The run on its triage starts the follow, on the pull request the request names.
    let looked = acts.look(&model).await;
    assert_eq!((looked.runs, looked.followed), (1, 1), "{looked:?}");
    let started = the_follow(&alice.profile);
    let pull_request = Thing::PullRequest {
        repo: APP.into(),
        number: 7,
    };
    assert_eq!(started.thing, pull_request);
    assert_eq!(
        (started.handler.as_str(), started.request.as_str()),
        ("review", id.as_str())
    );
    assert_eq!(started.status, FollowStatus::Following);
    assert_eq!((started.deadline, started.max_runs), (NOW + 48 * HOUR, 5));
    assert_eq!((started.seen.clone(), started.next), (None, None));

    // Its first look reads the pull request with the repository's account: the baseline.
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!(
        (watched.looks, watched.ran, watched.done),
        (1, 0, 0),
        "{watched:?}"
    );
    let first = the_follow(&alice.profile);
    let seen = first.seen.clone().unwrap();
    assert_eq!(seen.fact("state"), Some("open"));
    assert_eq!(seen.fact("head"), Some(head(7, false).as_str()));
    assert_eq!(seen.fact("approved"), Some("no"));
    assert_eq!(seen.fact("conflict"), Some("no"));
    assert_eq!(
        (first.next, first.listening.clone()),
        (Some(NOW + 12 * MINUTE), None)
    );
    assert_eq!(shows(), 1);

    // Before its next look, it doesn't look.
    alice.at(NOW + 7 * MINUTE);
    assert_eq!(
        follow(&acts, &model, &mut listener).await,
        Watched::default()
    );
    assert_eq!(shows(), 1);

    // A push moved its head: a change, which runs the handler again on what changed.
    set_pr(azure_pr(&head(7, true), &[]));
    alice.at(NOW + 12 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!((watched.looks, watched.ran), (1, 1), "{watched:?}");
    assert_eq!(watched.acted.made, 1, "{watched:?}");
    let prompt = &model.prompts()[1];
    let moved = format!("head: {} → {}", head(7, false), head(7, true));
    let follows_up = format!(
        "## This run follows up\n\nProofkin follows pull request {APP}#7 for the handler until \
         its pull request is approved, and it changed since the handler last looked."
    );
    for part in [
        follows_up.as_str(),
        "since the handler last looked\">",
        &moved,
    ] {
        assert!(prompt.contains(part), "{part}: {prompt}");
    }
    let runs = alice.runs();
    let on = runs.of_request(&id);
    assert_eq!(on[0].follow.as_deref(), Some(started.id.as_str()));
    assert_eq!(on[1].follow, None, "the run on its triage");
    assert_eq!(did(on[0], 1).status, Status::Done);
    let ran = the_follow(&alice.profile);
    let head_now = ran.seen.as_ref().and_then(|seen| seen.fact("head"));
    assert_eq!((ran.runs, head_now), (1, Some(head(7, true).as_str())));

    // Ben approves: what it waited for came, so it is done, without the model.
    set_pr(azure_pr(&head(7, true), &[("ben@contoso.com", 10)]));
    alice.at(NOW + 22 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!(
        (watched.looks, watched.done, watched.ran),
        (1, 1, 0),
        "{watched:?}"
    );
    let done = the_follow(&alice.profile);
    assert_eq!(done.status, FollowStatus::Done);
    assert_eq!(done.why, "its pull request was approved");
    assert_eq!(done.evidence.as_deref(), Some("approved: yes"));
    assert_eq!(done.ended, Some(NOW + 22 * MINUTE));
    alice.at(NOW + 2 * HOUR);
    assert_eq!(
        follow(&acts, &model, &mut listener).await,
        Watched::default()
    );
    assert_eq!(shows(), 3);
    assert_eq!(model.prompts().len(), 2);
}

/// The Rule of Two (#2668) holds for what a follow runs too: a pull request follow of a handler
/// that takes requests everywhere, Teams and mail among them, uses Alice's skill and reviews at
/// `auto` runs it again once a push moved the pull request, and that run's review asks instead
/// of being made, as the review of the run on its triage did, the run saying why by the rule.
#[tokio::test]
async fn a_follows_run_asks_by_the_rule_of_two_as_the_run_on_its_triage_does() {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.connect(APP, ada());
    alice.azure(json!({ "user": "ada@contoso.com", "prs": [azure_pr(&head(7, false), &[])] }));
    let bounds = bounded(Until::PullRequestApproved, 10, 48, 5);
    let review = Handler {
        skills: vec!["release-notes".into()],
        ..following("review", ActionKind::Review, Policy::Auto, bounds)
    };
    handlers::add(&alice.profile, review, &[]).unwrap();
    let asked = azure_pull(7, "ben@contoso.com", NOW);
    let id = alice.ask(asked, Verdict::Act, Some("review"), Some(APP));
    let model = Model::new(vec![
        proposing(json!([propose("review", "T1", None, "It needs a test.")])),
        proposing(json!([propose(
            "review",
            "T1",
            None,
            "The test covers it."
        )])),
    ]);
    let looked = acts.look(&model).await;
    assert_eq!((looked.runs, looked.followed), (1, 1), "{looked:?}");
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    follow(&acts, &model, &mut listener).await;

    let mut state = acts.az_state();
    state["prs"] = json!([azure_pr(&head(7, true), &[])]);
    alice.azure(state);
    alice.at(NOW + 12 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!((watched.looks, watched.ran), (1, 1), "{watched:?}");
    let asking = Tally {
        asking: 1,
        ..Tally::default()
    };
    assert_eq!(watched.acted, asking, "{watched:?}");
    let runs = alice.runs();
    let on = runs.of_request(&id);
    assert!(on[0].follow.is_some() && on[1].follow.is_none(), "{on:?}");
    for run in on {
        let acted = did(run, 1);
        assert_eq!((acted.status, acted.policy), (Status::Asking, Policy::Ask));
        assert!(acted.why.starts_with("the Rule of Two: "), "{}", acted.why);
        let drop = "untick Teams and Mail; or remove the skill release-notes; or Review → Practice";
        assert!(acted.why.ends_with(drop), "{}", acted.why);
    }
}

/// A Teams thread follow until a condition of Alice's: the model checks it on the first look
/// and on each change, with what Proofkin read of the thread through Work IQ in envelopes, as
/// data; a new message from Ada is a change the handler runs on, its reply made under its
/// policy. Alice extends the follow by an hour, but not past 14 days from its start, nor by
/// nothing. Past its deadline, it stops, tells Ada in one short note, with the AI label, that
/// Alice takes over, and hands the request over to her: the handler doesn't run on it again,
/// even triaged again, until she has it triaged again.
#[tokio::test]
async fn a_follow_past_its_time_bound_tells_the_people_it_acted_with_and_hands_the_request_over() {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let me = json!({ "id": OWNER, "displayName": "Alice Smith" });
    alice.work_iq.serve(ME, ok(me));
    let condition = "Ada says the release is out";
    let bounds = bounded(Until::Custom(condition.into()), 15, 1, 5);
    let deploy = following("deploy", ActionKind::Reply, Policy::Auto, bounds);
    handlers::add(&alice.profile, deploy, &[]).unwrap();
    let asked = teams("t1", ADA, CHAT, "Can you ship the release today?", NOW);
    let id = alice.ask(asked, Verdict::Act, Some("deploy"), None);
    let not_met = says(json!({ "met": false, "evidence": "" }));
    let model = Model::new(vec![
        proposing(json!([propose(
            "reply",
            "T1",
            None,
            "I'll ship it this afternoon."
        )])),
        not_met.clone(),
        not_met,
        proposing(json!([propose(
            "reply",
            "T1",
            None,
            "Not yet: it goes out at 5."
        )])),
    ]);
    let looked = acts.look(&model).await;
    assert_eq!((looked.runs, looked.followed), (1, 1), "{looked:?}");
    assert_eq!(looked.acted.made, 1, "{looked:?}");
    let started = the_follow(&alice.profile);
    let thread = Thing::Teams {
        place: CHAT.into(),
        message: "t1".into(),
        team: None,
        at: NOW,
    };
    assert_eq!(
        (started.thing.clone(), started.deadline),
        (thread, NOW + HOUR)
    );
    let messages = crate::standin::chats::messages(CHAT);
    let ada = || user(ADA, "Ada Lovelace");
    let asked = message(
        "t1",
        ada(),
        "2027-01-15 12:00",
        "Can you ship it today?",
        &[],
    );
    let said = format!("{LABEL}: I'll ship it this afternoon.");
    let replied = message(
        "r1",
        user(OWNER, "Alice Smith"),
        "2027-01-15 12:01",
        &said,
        &[],
    );
    let thread = vec![asked.clone(), replied.clone()];
    alice.work_iq.serve(&messages, list(thread, None));

    // Its first look reads the thread through Work IQ, and the model checks Alice's condition
    // on what it read: not met.
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!(
        (watched.looks, watched.done, watched.ran),
        (1, 0, 0),
        "{watched:?}"
    );
    let checked = &model.prompts()[1];
    for part in [
        "whether a condition Alice Smith set is met",
        "> Ada says the release is out\n",
        "<external_content source=\"what Proofkin read of the Teams thread it was asked in\">\
         \nreplies: 0\nyou wrote: yes\n</external_content>",
    ] {
        assert!(checked.contains(part), "{part}: {checked}");
    }
    let facts = the_follow(&alice.profile).seen.unwrap().facts;
    let read = [("replies", "0"), ("you wrote", "yes")];
    let read = read.map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(facts, BTreeMap::from(read));

    // Alice extends it by an hour: not past 14 days from its start, nor by nothing.
    let profile = &alice.profile;
    let field = |result: anyhow::Result<Followed>| match result.unwrap_err().downcast() {
        Ok(Refusal::Bad(field, _)) => field,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        field(follows::extend(profile, &started.id, 14 * 24, 0)),
        "hours"
    );
    assert_eq!(field(follows::extend(profile, &started.id, 0, 0)), "hours");
    assert_eq!(field(follows::extend(profile, &started.id, 0, 100)), "runs");
    let extended = follows::extend(profile, &started.id, 1, 0).unwrap();
    assert_eq!(extended.deadline, NOW + 2 * HOUR);

    // Ada asks again: a change, which the model checks (not met), then the handler runs on,
    // with what changed and her message as data, and replies in the thread.
    let again = message("m2", ada(), "2027-01-15 12:10", "Is it out yet?", &[]);
    alice
        .work_iq
        .serve(&messages, list(vec![asked, replied, again], None));
    alice.at(NOW + 17 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!((watched.looks, watched.ran), (1, 1), "{watched:?}");
    assert_eq!(watched.acted.made, 1, "{watched:?}");
    let prompts = model.prompts();
    let news = "<external_content source=\"new in the Teams thread it was asked in: message 1\">\n\
                From Ada Lovelace:\nIs it out yet?\n</external_content>";
    assert!(prompts[2].contains(news), "{}", prompts[2]);
    assert!(prompts[2].contains("replies: 0 → 1"), "{}", prompts[2]);
    assert!(
        prompts[3].contains("## This run follows up"),
        "{}",
        prompts[3]
    );
    assert!(prompts[3].contains("From Ada Lovelace:\nIs it out yet?"));
    assert_eq!(acts.posts().len(), 2);

    // Past its deadline, it stops, tells Ada in one short note that Alice takes over, and
    // hands the request over to Alice.
    alice.at(NOW + 2 * HOUR);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!((watched.looks, watched.handed_over), (0, 1), "{watched:?}");
    assert_eq!(watched.acted.made, 1, "{watched:?}");
    let note = json!({
        "messageIds": ["t1"],
        "replyMessage": { "body": {
            "contentType": "text",
            "content": format!("{LABEL}: {TAKES_OVER}"),
        }},
    });
    let posts = acts.posts();
    let quoted = format!("/chats/{CHAT}/messages/replyWithQuote");
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[2], (ACTION_TOOL.to_owned(), quoted, note));
    let ended = the_follow(&alice.profile);
    let why = "it reached its time bound, 2 hours after it started";
    assert_eq!(
        (ended.status, ended.why.as_str()),
        (FollowStatus::TimedOut, why)
    );
    let runs = alice.runs();
    let noted = runs.of_request(&id)[0];
    assert_eq!(noted.follow.as_deref(), Some(ended.id.as_str()));
    assert_eq!((noted.model.clone(), noted.model_calls), (None, 0));
    assert_eq!(did(noted, 1).status, Status::Done);
    let said = format!(
        "its note to the people it was acting with is run {}",
        noted.id
    );
    assert_eq!(ended.note, Some(said));
    let request = Requests::load(&alice.profile)
        .unwrap()
        .get(&id)
        .cloned()
        .unwrap();
    assert_eq!(request.state, State::Waiting);
    let held = request.held.unwrap();
    let held = (held.handler.as_str(), held.at, held.why.as_str());
    assert_eq!(held, ("deploy", NOW + 2 * HOUR, why));

    // While Alice has it, the handler doesn't run on it, even triaged again; once she has it
    // triaged again herself, it is the handlers' again.
    let now = alice.now();
    Requests::update(&alice.profile, |requests| {
        let revision = requests.get(&id).unwrap().revision;
        let again = triaged(Verdict::Act, Some("deploy"), None, revision, now);
        requests.record_triage(&id, again)
    })
    .unwrap();
    assert_eq!(acts.look(&model).await.runs, 0);
    Requests::update(&alice.profile, |requests| requests.retriage(&id)).unwrap();
    let request = Requests::load(&alice.profile)
        .unwrap()
        .get(&id)
        .cloned()
        .unwrap();
    assert_eq!((request.held, request.state), (None, State::New));
    assert_eq!(
        follow(&acts, &model, &mut listener).await,
        Watched::default()
    );
    assert_eq!(model.prompts().len(), 4);
}

/// A work item follow on Azure Boards reads the work item and its state's category with the
/// repository's account (az): a change runs the handler once, its one run; a change after it
/// stops the follow, past its max runs, which tells the people it was acting with, in one short
/// comment on the work item with the AI label, that Alice takes over, and hands the request
/// over to her.
#[tokio::test]
async fn a_follow_past_its_max_runs_hands_the_request_over_with_a_note_where_it_acted() {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.connect(APP, ada());
    let item = json!({
        "id": 77, "type": "User Story", "title": "Task 77", "description": "", "state": "New",
        "comments": [],
    });
    alice.azure(json!({ "user": "ada@contoso.com", "boards": { "items": [item] } }));
    let set_state = |state: &str| {
        let mut az = acts.az_state();
        az["boards"]["items"][0]["state"] = json!(state);
        alice.azure(az);
    };
    let bounds = bounded(Until::WorkItemResolved, 15, 72, 1);
    let task = following("task", ActionKind::Comment, Policy::Auto, bounds);
    handlers::add(&alice.profile, task, &[]).unwrap();
    let asked = work_item(77, "eve@contoso.com", NOW);
    let id = alice.ask(asked, Verdict::Act, Some("task"), Some(APP));
    let model = Model::new(vec![
        proposing(json!([propose(
            "comment",
            "T1",
            None,
            "I'll look at it today."
        )])),
        proposing(json!([propose(
            "comment",
            "T1",
            None,
            "Thanks for starting it."
        )])),
    ]);
    let looked = acts.look(&model).await;
    assert_eq!((looked.runs, looked.followed), (1, 1), "{looked:?}");
    let started = the_follow(&alice.profile);
    let work = Thing::WorkItem {
        repo: APP.into(),
        id: 77,
    };
    assert_eq!((started.thing, started.max_runs), (work, 1));
    // While it follows, the agent keeps Work IQ at hand, though it reads the work item with
    // az: its note when it hands the request over may go where its handler last replied.
    assert!(follows::wants_workiq(&alice.profile).unwrap());

    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    assert_eq!(follow(&acts, &model, &mut listener).await.looks, 1);
    let seen = the_follow(&alice.profile).seen.unwrap();
    let read = (seen.fact("state"), seen.fact("category"));
    assert_eq!(read, (Some("New"), Some("Proposed")));

    // Eve starts it: a change, and the handler's one run.
    set_state("Active");
    alice.at(NOW + 17 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!((watched.ran, watched.acted.made), (1, 1), "{watched:?}");
    let prompt = &model.prompts()[1];
    assert!(
        prompt.contains("category: Proposed → InProgress"),
        "{prompt}"
    );
    assert!(prompt.contains("state: New → Active"), "{prompt}");

    // Eve puts it back: a change after its last run, so it stops and hands the request over.
    set_state("New");
    alice.at(NOW + 32 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    let did_now = (watched.looks, watched.ran, watched.handed_over);
    assert_eq!(did_now, (1, 0, 1), "{watched:?}");
    assert_eq!(watched.acted.made, 1, "{watched:?}");
    let ended = the_follow(&alice.profile);
    let why = "what it follows changed after its last run, of 1 at most";
    let ending = (ended.status, ended.runs, ended.why.as_str());
    assert_eq!(ending, (FollowStatus::RunsSpent, 1, why));
    let comments: Vec<String> = acts
        .az_lines("invoked.jsonl")
        .iter()
        .filter(|call| call["resource"] == "comments" && call["method"] == "POST")
        .map(|call| call["body"]["text"].as_str().unwrap().to_owned())
        .collect();
    let labeled = |text: &str| format!("{LABEL}: {text}");
    let said = [
        labeled("I'll look at it today."),
        labeled("Thanks for starting it."),
        labeled(TAKES_OVER),
    ];
    assert_eq!(comments, said);
    let request = Requests::load(&alice.profile)
        .unwrap()
        .get(&id)
        .cloned()
        .unwrap();
    assert_eq!(
        request.held.map(|held| held.handler),
        Some("task".to_owned())
    );
    assert_eq!(model.prompts().len(), 2);
    assert!(!follows::wants_workiq(&alice.profile).unwrap());
}

/// Follows are kept across a restart of the agent: their state, what they last saw (a mail's
/// conversation too), their next look and their deadline. A pull request follow on a GHE.com
/// host looks with the repository's account there, as a mail follow does through Work IQ;
/// before their next look, neither looks; at it, the merged pull request and the mail Alice
/// answered end both, done, without the model.
#[tokio::test]
async fn follows_resume_after_a_restart_with_their_next_look_and_deadline() {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.connect(TOOLS, octo());
    github(
        alice,
        json!({
            "signedIn": { "fabrikam.ghe.com": { "octo": "ghe-octo-token" } },
            "repos": { "team/tools": { "private": true } },
            "pulls": { "team/tools#3": { "head": head(3, false) } },
        }),
    );
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let bounds = bounded(Until::PullRequestMerged, 10, 72, 3);
    let review = following("review", ActionKind::Review, Policy::Practice, bounds);
    let bounds = bounded(Until::MailAnswered, 15, 24, 3);
    let question = following("question", ActionKind::ReplyMail, Policy::Practice, bounds);
    handlers::add(&alice.profile, review, &[]).unwrap();
    handlers::add(&alice.profile, question, &[]).unwrap();
    let pr = format!("Can you review https://{TOOLS}/pull/3?");
    let asked = teams("t1", ADA, CHAT, &pr, NOW);
    let reviewing = alice.ask(asked, Verdict::Act, Some("review"), Some(TOOLS));
    let mailed = mail("m1", "ben@contoso.com", "Can you send the spec?", NOW);
    let asking = alice.ask(mailed, Verdict::Act, Some("question"), None);
    let model = Model::new(vec![
        proposing(json!([propose("review", "T1", None, "It needs a test.")])),
        proposing(json!([propose(
            "reply-mail",
            "T1",
            None,
            "I'll send it Friday."
        )])),
    ]);
    let looked = acts.look(&model).await;
    assert_eq!((looked.runs, looked.followed), (2, 2), "{looked:?}");
    let conversation_of = "/me/messages/m1?$select=conversationId,receivedDateTime";
    let of_m1 = json!({ "id": "m1", "conversationId": "conv-1" });
    alice.work_iq.serve(conversation_of, ok(of_m1));
    let conversation = "/me/messages?$filter=conversationId%20eq%20'conv-1'&$select=id,from,\
                        receivedDateTime,sentDateTime,bodyPreview&$top=50";
    let sent = |id: &str, address: &str, at: u64, text: &str| {
        json!({
            "id": id, "from": { "emailAddress": { "address": address, "name": address } },
            "receivedDateTime": graph_time(at), "sentDateTime": graph_time(at),
            "bodyPreview": text,
        })
    };
    let ben = sent("m1", "ben@contoso.com", NOW, "Can you send the spec?");
    alice
        .work_iq
        .serve(conversation, list(vec![ben.clone()], None));
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!((watched.looks, watched.done), (2, 0), "{watched:?}");
    let before = Follows::load(&alice.profile).unwrap();

    // The agent restarts: its follows are as they were, with their next look and deadline.
    drop(listener);
    let restarted = Profile::open_in(alice.root.path(), "alice").unwrap();
    assert_eq!(Follows::load(&restarted).unwrap(), before);
    let pr_follow = follow_of(&restarted, &reviewing);
    let mail_follow = follow_of(&restarted, &asking);
    let tools_pr = Thing::PullRequest {
        repo: TOOLS.into(),
        number: 3,
    };
    assert_eq!(pr_follow.thing, tools_pr);
    let pr_times = (pr_follow.next, pr_follow.deadline);
    assert_eq!(pr_times, (Some(NOW + 12 * MINUTE), NOW + 72 * HOUR));
    let mail_times = (mail_follow.next, mail_follow.deadline);
    assert_eq!(mail_times, (Some(NOW + 17 * MINUTE), NOW + 24 * HOUR));
    let mail_thread = Thing::Mail {
        id: "m1".into(),
        at: NOW,
        conversation: Some("conv-1".into()),
    };
    assert_eq!(mail_follow.thing, mail_thread);
    let mut listener = self::listener();
    let calls = (gh_log(alice).len(), alice.work_iq.batches().len());
    alice.at(NOW + 7 * MINUTE);
    let watched = follow_on(&acts, &restarted, &model, &mut listener).await;
    assert_eq!(watched, Watched::default());
    let now = (gh_log(alice).len(), alice.work_iq.batches().len());
    assert_eq!(now, calls, "before their next look, neither looks");

    // The pull request merges, and Alice answers the mail herself.
    let merged = json!({ "head": head(3, false), "state": "closed", "merged": true });
    github(alice, json!({ "pulls": { "team/tools#3": merged } }));
    let answer = sent("a1", "alice@contoso.com", NOW + 10 * MINUTE, "Here it is.");
    alice
        .work_iq
        .serve(conversation, list(vec![ben, answer], None));
    alice.at(NOW + 17 * MINUTE);
    let watched = follow_on(&acts, &restarted, &model, &mut listener).await;
    let did_now = (watched.looks, watched.done, watched.ran);
    assert_eq!(did_now, (2, 2, 0), "{watched:?}");
    let pr_done = follow_of(&restarted, &reviewing);
    let pr_end = (
        pr_done.status,
        pr_done.why.as_str(),
        pr_done.evidence.as_deref(),
    );
    let merged_why = "its pull request was merged";
    assert_eq!(
        pr_end,
        (FollowStatus::Done, merged_why, Some("state: merged"))
    );
    let mail_done = follow_of(&restarted, &asking);
    let mail_end = (
        mail_done.status,
        mail_done.why.as_str(),
        mail_done.evidence.as_deref(),
    );
    let answered = "its mail was answered";
    assert_eq!(
        mail_end,
        (FollowStatus::Done, answered, Some("answered: yes"))
    );
    let pulls_read: Vec<(Vec<String>, Option<String>)> = gh_log(alice)
        .into_iter()
        .filter(|(args, _)| {
            args.last()
                .is_some_and(|last| last == "repos/team/tools/pulls/3")
        })
        .collect();
    assert_eq!(pulls_read.len(), 2);
    for (args, token) in &pulls_read {
        assert_eq!(args[..3], ["api", "--hostname", "fabrikam.ghe.com"]);
        assert_eq!(token.as_deref(), Some("ghe-octo-token"));
    }
    assert_eq!(model.prompts().len(), 2);
}

/// A pull request follow on github.com listens to the pull request's events through the agent's
/// subscription instead of looking: the subscription runs one `gh webhook forward` for its
/// repository with the repository's account, for every event any part listens to, and the
/// follow reads the pull request once subscribed; an hour on, it hasn't looked. A review's
/// event wakes it: it reads the pull request again and runs the handler on what changed. When
/// the connection drops, the subscription connects again by itself, and the follow reads the
/// pull request again. The pull request's merge ends it, done, and its hold on the
/// subscription with it.
#[tokio::test]
async fn a_github_pull_request_follow_listens_through_the_agents_subscription_and_reads_it_after_each_reconnect()
 {
    let acts = Acts::new();
    let alice = &acts.alice;
    alice.connect(WIDGETS, octo());
    let ben = json!([{ "user": { "login": "ben" }, "state": "COMMENTED" }]);
    let pr = |merged: bool, reviews: &Value| {
        let state = if merged { "closed" } else { "open" };
        json!({ "contoso-labs/widgets#12": {
            "head": head(12, false), "state": state, "merged": merged, "reviews": reviews,
        }})
    };
    let submitted = |number: u64| {
        json!({
            "action": "submitted",
            "review": { "state": "commented", "user": { "login": "ben" } },
            "pull_request": { "number": number },
        })
    };
    let closed = json!({ "action": "closed", "number": 12, "pull_request": { "number": 12 } });
    github(
        alice,
        json!({
            "repos": { "contoso-labs/widgets": { "private": true } },
            "pulls": pr(false, &json!([])),
            "webhooks": { "contoso-labs/widgets": [
                {
                    "after": "reviewed", "events": [submitted(99), submitted(12)],
                    "until": "dropped", "extension": true,
                },
                { "after": "merged", "events": [closed], "stay": true },
            ]},
        }),
    );
    let bounds = bounded(Until::PullRequestMerged, 10, 72, 5);
    let review = following("review", ActionKind::Review, Policy::Practice, bounds);
    handlers::add(&alice.profile, review, &[]).unwrap();
    let asked = notified(WIDGETS, 12, NOW);
    alice.ask(asked, Verdict::Act, Some("review"), Some(WIDGETS));
    let model = Model::new(vec![
        proposing(json!([propose("review", "T1", None, "It needs a test.")])),
        proposing(json!([propose(
            "review",
            "T1",
            None,
            "Thanks for the review, Ben."
        )])),
    ]);
    assert_eq!(acts.look(&model).await.followed, 1);
    let pull = "repos/contoso-labs/widgets/pulls/12";
    let forwards = || {
        let log = gh_log(alice);
        let forward = |args: &Vec<String>| args.first().is_some_and(|first| first == "webhook");
        log.into_iter()
            .filter(|(args, _)| forward(args))
            .collect::<Vec<_>>()
    };
    let subscribed = (
        [
            "webhook".to_owned(),
            "forward".to_owned(),
            "--repo=contoso-labs/widgets".to_owned(),
            format!(
                "--events={}",
                crate::github_events::forward::EVENTS.join(",")
            ),
        ]
        .to_vec(),
        Some("gh-octo-token".to_owned()),
    );

    // It subscribes with the repository's account, then reads the pull request.
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!(watched.looks, 1, "{watched:?}");
    assert_eq!(forwards(), std::slice::from_ref(&subscribed));
    assert_eq!(reads(alice, pull), 1);
    let listening = the_follow(&alice.profile).listening.unwrap();
    let on = (listening.on, listening.since.is_some(), listening.connects);
    assert_eq!(on, (true, true, 1));

    // It listens instead of looking: an hour on, it hasn't looked.
    alice.at(NOW + HOUR);
    assert_eq!(
        follow(&acts, &model, &mut listener).await,
        Watched::default()
    );
    assert_eq!(reads(alice, pull), 1);

    // Ben's review comes as an event (with one about another pull request): the follow reads
    // the pull request again, and runs the handler on what changed.
    github(alice, json!({ "pulls": pr(false, &ben) }));
    signal(alice, "reviewed");
    let watched = until(&acts, &model, &mut listener, |watched, _| watched.looks > 0).await;
    assert_eq!((watched.looks, watched.ran), (1, 1), "{watched:?}");
    assert_eq!(reads(alice, pull), 2);
    let prompt = &model.prompts()[1];
    assert!(prompt.contains("reviews: 0 → 1"), "{prompt}");

    // Its connection drops; the subscription connects again by itself, and the follow reads
    // the pull request again.
    signal(alice, "dropped");
    let watched = until(&acts, &model, &mut listener, |watched, _| watched.looks > 0).await;
    assert_eq!((watched.looks, watched.ran), (1, 0), "{watched:?}");
    assert_eq!(forwards(), [subscribed.clone(), subscribed.clone()]);
    assert_eq!(reads(alice, pull), 3);
    let back = the_follow(&alice.profile).listening.unwrap();
    assert_eq!((back.on, back.connects), (true, 2));

    // It merges: its event ends the follow, done, and then its hold on the subscription.
    github(alice, json!({ "pulls": pr(true, &ben) }));
    signal(alice, "merged");
    let watched = until(&acts, &model, &mut listener, |watched, _| watched.done > 0).await;
    assert_eq!(watched.looks, 1, "{watched:?}");
    let done = the_follow(&alice.profile);
    let ended = (done.status, done.why.as_str());
    assert_eq!(ended, (FollowStatus::Done, "its pull request was merged"));
    assert_eq!(reads(alice, pull), 4);
    assert_eq!(
        follow(&acts, &model, &mut listener).await,
        Watched::default()
    );
    assert!(!listener.listening(&done.id));
    assert!(listener.state(&done.id).is_none());
    assert_eq!(model.prompts().len(), 2);
}

/// Alice's review handler, following until a pull request merges, and her requests to review
/// widgets' pull requests `numbers`, each run once: what the fake gh serves of widgets, its
/// open pull requests `numbers` and its forward's `webhooks`, then the requests' follows.
async fn widgets_followed(acts: &Acts, numbers: &[u64], webhooks: Value) -> Vec<Followed> {
    let alice = &acts.alice;
    alice.connect(WIDGETS, octo());
    let pulls: serde_json::Map<String, Value> = numbers
        .iter()
        .map(|&number| {
            let pull = json!({ "head": head(number, false), "state": "open", "merged": false });
            (format!("contoso-labs/widgets#{number}"), pull)
        })
        .collect();
    github(
        alice,
        json!({
            "repos": { "contoso-labs/widgets": { "private": true } },
            "pulls": pulls,
            "webhooks": { "contoso-labs/widgets": webhooks },
        }),
    );
    let bounds = bounded(Until::PullRequestMerged, 10, 72, 5);
    let review = following("review", ActionKind::Review, Policy::Practice, bounds);
    handlers::add(&alice.profile, review, &[]).unwrap();
    let requests: Vec<String> = numbers
        .iter()
        .map(|&number| {
            let asked = notified(WIDGETS, number, NOW + number);
            alice.ask(asked, Verdict::Act, Some("review"), Some(WIDGETS))
        })
        .collect();
    let proposed = json!([propose("review", "T1", None, "It needs a test.")]);
    let model = Model::new(
        numbers
            .iter()
            .map(|_| proposing(proposed.clone()))
            .collect(),
    );
    let looked = acts.look(&model).await;
    assert_eq!(looked.followed, numbers.len(), "{looked:?}");
    requests
        .iter()
        .map(|id| follow_of(&alice.profile, id))
        .collect()
}

/// The follow `id` of `profile`, as kept.
fn kept(profile: &Profile, id: &str) -> Followed {
    Follows::load(profile).unwrap().get(id).unwrap().clone()
}

#[tokio::test]
async fn marking_a_request_done_stops_its_follow_before_another_look() {
    let acts = Acts::new();
    let profile = &acts.alice.profile;
    let followed = widgets_followed(&acts, &[12], json!([])).await;
    Requests::update(profile, |requests| {
        requests.done_at(&followed[0].request, NOW + MINUTE, &profile.name)
    })
    .unwrap();
    acts.alice.at(NOW + 2 * MINUTE);
    let watched = follow(&acts, &Model::new(Vec::new()), &mut listener()).await;
    assert_eq!((watched.stopped, watched.looks, watched.ran), (1, 0, 0));
    let stopped = the_follow(profile);
    assert_eq!(stopped.status, FollowStatus::Stopped);
    assert_eq!(stopped.why, "you marked its request done");
}

/// How many times the fake gh ran `gh webhook forward`.
fn forwards(alice: &Alice) -> usize {
    let forward = |args: &Vec<String>| args.first().is_some_and(|first| first == "webhook");
    gh_log(alice)
        .iter()
        .filter(|(args, _)| forward(args))
        .count()
}

/// The process IDs of the extensions the fake gh's forwards ran, as gh runs its webhook
/// extension: a process of its own, which shares gh's output.
fn extensions(alice: &Alice) -> Vec<u32> {
    let file = format!("{}.extensions.json", alice.gh_log.display());
    serde_json::from_str(&std::fs::read_to_string(file).unwrap_or_default()).unwrap_or_default()
}

/// Whether process `pid` ended, within 5 seconds.
async fn ended(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    for _ in 0..100 {
        let mut system = System::new().unwrap();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        let process = system.process(pid);
        if process.is_none_or(|process| process.status() == ProcessStatus::Zombie) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// FWD-1 (#2384): GitHub may let a repository have only one webhook forward, so the follows of
/// one repository's pull requests share one `gh webhook forward`, which counts them: both
/// subscribe through it and read their pull requests, and an event it prints wakes only the
/// follow it is about. Once one stops, the other listens on through it, with no new forward;
/// once the last stops, it ends, with the extension it ran.
#[tokio::test]
async fn two_follows_on_one_repository_share_one_webhook_forward_until_the_last_stops() {
    let acts = Acts::new();
    let alice = &acts.alice;
    let submitted = json!({
        "action": "submitted",
        "review": { "state": "commented", "user": { "login": "ben" } },
        "pull_request": { "number": 13 },
    });
    let webhooks = json!([{
        "after": "reviewed", "events": [submitted], "stay": true, "extension": true,
    }]);
    let followed = widgets_followed(&acts, &[12, 13], webhooks).await;
    let (first, second) = (followed[0].id.clone(), followed[1].id.clone());
    let pulls = || {
        let pull =
            |number: u64| reads(alice, &format!("repos/contoso-labs/widgets/pulls/{number}"));
        (pull(12), pull(13))
    };
    let shared = |id: &str| {
        let listening = kept(&alice.profile, id).listening.unwrap();
        (listening.on, listening.connects, listening.shared)
    };
    let model = Model::new(Vec::new());

    // Both subscribe through one forward, which counts them both, and read their pull requests.
    let mut listener = listener();
    alice.at(NOW + 2 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!(watched.looks, 2, "{watched:?}");
    assert_eq!(forwards(alice), 1);
    assert_eq!(pulls(), (1, 1));
    assert_eq!(
        (shared(&first), shared(&second)),
        ((true, 1, 2), (true, 1, 2))
    );

    // A review of pull request 13 comes: only its follow reads its pull request again.
    signal(alice, "reviewed");
    let mut heard = Watched::default();
    for _ in 0..400 {
        heard = follow(&acts, &model, &mut listener).await;
        if heard.looks > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(heard.looks, 1, "{heard:?}");
    assert_eq!(pulls(), (1, 2));

    // The first stops: the other listens on through the same forward, which counts it alone.
    follows::stop(&alice.profile, &first, NOW + 3 * MINUTE).unwrap();
    alice.at(NOW + 3 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!(watched, Watched::default());
    assert_eq!(forwards(alice), 1);
    assert!(!listener.listening(&first));
    assert!(listener.listening(&second));
    assert_eq!(shared(&second), (true, 1, 1));

    // The last stops: the forward ends with it, and so does the extension it ran.
    follows::stop(&alice.profile, &second, NOW + 4 * MINUTE).unwrap();
    alice.at(NOW + 4 * MINUTE);
    let watched = follow(&acts, &model, &mut listener).await;
    assert_eq!(watched, Watched::default());
    assert!(listener.state(&second).is_none());
    assert_eq!(forwards(alice), 1);
    let extension = extensions(alice)[0];
    assert!(ended(extension).await, "the extension {extension} runs on");
    assert!(model.prompts().is_empty());
}

/// FWD-2 (#2384): a follow whose forward can't run falls back to looking, and says so and why:
/// gh without its webhook extension ends `gh webhook forward` at once, so the follow looks
/// every 10 minutes instead, and the web UI's API (its card) and `proofkin inbox action follows
/// list` say that it does, and that gh has no webhook extension. The subscription checks again
/// by itself every few minutes, past the connects in a row that make another failure wait a
/// day, as a person may install the extension meanwhile; it goes on saying the same.
#[tokio::test]
async fn a_follow_whose_forward_fails_says_it_looks_instead_and_why() {
    let acts = Acts::new();
    let alice = &acts.alice;
    widgets_followed(&acts, &[12], json!([{ "fail": true }])).await;
    let model = Model::new(Vec::new());
    let mut listener = listener_retrying(Duration::from_secs(1));
    let no_extension = "gh has no webhook extension (gh extension install cli/gh-webhook)";
    let instead = |why: &str| {
        format!(
            "It looks every 10 minutes instead of listening to its pull request's events: {why}"
        )
    };
    let says = |said: String| {
        move |_: &Watched, follow: &Followed| follow.looks_instead().as_deref() == Some(&said)
    };

    // It subscribes, and gh ends at once: it looks instead, and says why.
    alice.at(NOW + 2 * MINUTE);
    let said = instead(no_extension);
    until(&acts, &model, &mut listener, says(said.clone())).await;
    let fell_back = the_follow(&alice.profile);
    let json = crate::inbox::view::follow_json(&fell_back);
    assert_eq!(json["looks_instead"], json!(said));
    let listed = crate::inbox::view::describe_follow(&fell_back, NOW, &chrono::Utc);
    assert!(listed.contains(&format!("listening  {said}\n")), "{listed}");

    // It subscribes again by itself, past the tries that would make another failure wait a
    // day, and gh ends each time: without the extension, it goes on checking every few minutes
    // (here every 2 s), saying the same, so it listens soon once a person installs it.
    let tries = follows::listen::MAX_TRIES as usize + 1;
    let checked = |_: &Watched, follow: &Followed| {
        forwards(alice) >= tries && follow.looks_instead().as_deref() == Some(&said)
    };
    until(&acts, &model, &mut listener, checked).await;
    let json = crate::inbox::view::follow_json(&the_follow(&alice.profile));
    assert_eq!(json["looks_instead"], json!(said));
    assert!(model.prompts().is_empty());
}
