//! Narrow standing approvals (#2623, see [`crate::inbox::actions::standing`]) at work against
//! the policies' fake actions: granted with a sign-off, used at `ask` for their handler's
//! action in their repository only, until revoked or 30 days on, and never offered nor granted
//! for a merge, a new audience or wider access.

use super::*;
use crate::inbox::actions::policies::ASKS;
use crate::inbox::actions::standing::{self, LASTS_SECS, Never, StandingApprovals};

/// Signs off proposal `n` (from 1) of run `id` as it is now, with `tools`.
async fn sign(alice: &Alice, tools: &Tools<'_>, id: &str, n: usize) -> Proposal {
    let runs = alice.runs();
    let run = runs.runs.iter().find(|run| run.id == id).unwrap();
    let change = acted(run, n).change.unwrap();
    let client = Some(&alice.client);
    by_policy::sign_off(&alice.profile, client, tools, id, n, &change.digest())
        .await
        .unwrap()
}

/// A standing approval, granted with the owner's own sign-off, makes its handler's action in
/// its repository at once, without asking, marked as signed off by it in the run and the audit
/// log, and counts each use. It stands for nothing else: another action or another repository
/// still waits. Each use reads it again: revoked, the very next change waits for the owner,
/// and so does one 30 days after it was granted, when it ended.
#[tokio::test]
async fn a_standing_approval_makes_its_action_in_its_repository_until_revoked_or_it_ends() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    alice.github(json!({ "contoso-labs/widgets": { "private": true } }));
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let mut handler = reviewing(
        Policy::Practice,
        Policy::Ask,
        auto_in(&[]),
        AutoWhen::Always,
    );
    let ask = ActionPolicy::of(Policy::Ask);
    handler.actions.insert(ActionKind::Comment, ask);
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let review = Fake::new(ActionKind::Review);
    let actions = actions_of(&[&review]);
    let env = Vars::default().reader();
    let tools = alice.tools(&[], &actions, &env);
    let texts = [
        "It needs a test.",
        "Rebase.",
        "Looks off.",
        "Again.",
        "Late.",
    ];
    let model = Model::new(
        texts
            .iter()
            .map(|text| proposes("review", &["T2"], text))
            .collect(),
    );
    let handlers_now = || Handlers::load(&alice.profile).unwrap();

    // It waits for the owner, and its card offers a standing approval with the sign-off.
    let pr12 = format!("Can you review {}?", widgets_pr(12));
    let first = look_on(&alice, &model, &actions, &env, "t1", &pr12).await;
    assert_eq!(acted(&first, 1).status, Status::Asking);
    let offered = standing::offer(handlers_now().get("review"), &first.proposals[0]);
    let label = format!("Approve and always allow review in {WIDGETS} for 30 days");
    assert_eq!(
        (&offered["offer"], &offered["repo"], &offered["label"]),
        (&json!(true), &json!(WIDGETS), &json!(label))
    );
    let shown = acted(&first, 1).change.as_ref().unwrap().digest();
    standing::grantable(&alice.profile, &first.id, 1, &shown).unwrap();
    let unsigned = refusal(standing::grant(&alice.profile, &first.id, 1, NOW));
    assert!(matches!(unsigned, Refusal::Conflict(_)), "{unsigned:?}");
    assert!(standing::list(&alice.profile, NOW).unwrap().is_empty());

    // Signed off by the owner, it grants one of review in widgets, for 30 days.
    sign(&alice, &tools, &first.id, 1).await;
    let granted = standing::grant(&alice.profile, &first.id, 1, NOW).unwrap();
    assert_eq!(
        (
            granted.handler.as_str(),
            granted.action,
            granted.repo.as_str()
        ),
        ("review", ActionKind::Review, WIDGETS)
    );
    assert_eq!((granted.granted, granted.expires), (NOW, NOW + LASTS_SECS));
    assert_eq!(automatic(&review), [false]);

    // The next review in widgets is made at once, signed off by it.
    let pr13 = format!("And {}?", widgets_pr(13));
    let second = look_on(&alice, &model, &actions, &env, "t2", &pr13).await;
    let made = acted(&second, 1);
    assert_eq!((made.status, made.policy), (Status::Done, Policy::Ask));
    let by = made.signed_off.as_ref().and_then(|s| s.standing.as_deref());
    assert_eq!(by, Some(granted.id.as_str()));
    assert!(made.why.contains("standing approval"), "{}", made.why);
    assert_eq!(automatic(&review), [false, true]);
    let audited = acts(&alice);
    let last = audited.last().unwrap();
    assert_eq!(last.standing.as_deref(), Some(granted.id.as_str()));
    let standing_by = format!("signed off by your standing approval {}", granted.id);
    assert!(
        last.describe().contains(&standing_by),
        "{}",
        last.describe()
    );
    let listed = standing::list(&alice.profile, NOW).unwrap();
    assert_eq!((listed.len(), listed[0].used), (1, 1));
    // A change it made can't grant another one.
    let again = refusal(standing::grant(&alice.profile, &second.id, 1, NOW));
    assert!(matches!(again, Refusal::Conflict(_)), "{again:?}");

    // Another action, or another repository, isn't what it stands for.
    let handler = handlers_now().get("review").unwrap().clone();
    let reviewed = made.change.unwrap();
    let reviewed_again = reviewed.clone();
    let comment = Change {
        action: ActionKind::Comment,
        ..reviewed.clone()
    };
    let gadgets = Change {
        repo: Some(GADGETS.into()),
        ..reviewed
    };
    for other in [&comment, &gadgets] {
        let taken = standing::find(&alice.profile, &handler, &second.proposals[0], other, NOW);
        assert_eq!(taken.unwrap(), None, "{other:?}");
    }

    // Found before a change is kept as made by it, it is checked again then, under its lock:
    // a use whose change wasn't kept isn't counted, and once it is revoked meanwhile, the change
    // asks instead and nothing is kept.
    let next = &second.proposals[0];
    let found = standing::find(&alice.profile, &handler, next, &reviewed_again, NOW).unwrap();
    assert_eq!(
        found.as_ref().map(|f| f.id.as_str()),
        Some(granted.id.as_str())
    );
    let budget = || Ok(Some("the budget is spent".to_owned()));
    let use_it = |reserve: &dyn Fn() -> anyhow::Result<Option<String>>| {
        standing::use_with(
            &alice.profile,
            "review",
            next,
            &reviewed_again,
            &granted.id,
            NOW,
            reserve,
        )
        .unwrap()
    };
    assert_eq!(use_it(&budget).as_deref(), Some("the budget is spent"));
    let listed = standing::list(&alice.profile, NOW).unwrap();
    assert_eq!(listed[0].used, 1, "a use that kept nothing isn't counted");

    // Revoked, the very next review waits for the owner.
    let revoked = standing::revoke(&alice.profile, &granted.id, NOW).unwrap();
    assert_eq!(revoked.id, granted.id);
    let unkept = use_it(&|| panic!("a revoked standing approval keeps nothing"));
    assert!(unkept.is_some_and(|why| why.contains("revoked")));
    let gone = refusal(standing::revoke(&alice.profile, &granted.id, NOW));
    assert!(matches!(gone, Refusal::Unknown(_)), "{gone:?}");
    let pr14 = format!("And {}?", widgets_pr(14));
    let third = look_on(&alice, &model, &actions, &env, "t3", &pr14).await;
    assert_eq!(acted(&third, 1).status, Status::Asking);
    assert_eq!(review.made().len(), 2);

    // Granted again, it ends 30 days later: the next review then waits again.
    sign(&alice, &tools, &third.id, 1).await;
    standing::grant(&alice.profile, &third.id, 1, NOW).unwrap();
    alice.at(NOW + LASTS_SECS - 60);
    let pr15 = format!("And {}?", widgets_pr(15));
    let fourth = look_on(&alice, &model, &actions, &env, "t4", &pr15).await;
    assert_eq!(acted(&fourth, 1).status, Status::Done);
    alice.at(NOW + LASTS_SECS);
    let pr16 = format!("And {}?", widgets_pr(16));
    let fifth = look_on(&alice, &model, &actions, &env, "t5", &pr16).await;
    assert_eq!(acted(&fifth, 1).status, Status::Asking);
    assert!(
        standing::list(&alice.profile, alice.now())
            .unwrap()
            .is_empty()
    );
    assert_eq!(automatic(&review), [false, true, false, true]);
}

/// The server alone decides what may have a standing approval: never a change that could
/// merge into the default branch (an approval or a plan), never one that reaches a new
/// audience (a reply, a change that acts in another repository, goes to people by name, is on
/// an Azure Boards work item or mentions someone, even right after punctuation), and never one
/// that widens access (no repository or a pattern, a handler
/// that is off, removed, practices, not at `ask`, or has the Rule of Two's untrusted and
/// private legs, or a proposal its built-in says waits). Such a card offers none, saying why,
/// and granting one is refused even after the owner signed the change off.
#[test]
fn standing_approvals_are_never_offered_or_granted_for_a_merge_a_new_audience_or_wider_access() {
    let alice = Alice::new(600);
    let ask = ActionPolicy::of(Policy::Ask);
    let mut handler = reviewing(Policy::Ask, Policy::Ask, ask.clone(), AutoWhen::Always);
    for action in [ActionKind::Comment, ActionKind::Plan, ActionKind::ReplyMail] {
        handler.actions.insert(action, ask.clone());
    }
    let review = Change {
        action: ActionKind::Review,
        target: format!("pull request {WIDGETS}#12"),
        repo: Some(WIDGETS.into()),
        at: json!({ "repo": WIDGETS, "pull": 12 }),
        title: None,
        text: "It needs a test; mail ada@contoso.com or see types/node.".into(),
    };
    let proposal = |change: &Change, at: Value| Proposal {
        action: change.action,
        target: change.target.clone(),
        on: None,
        repo: change.repo.clone(),
        policy: Policy::Ask,
        title: None,
        text: change.text.clone(),
        at,
        acted: Some(Acted {
            change: Some(change.clone()),
            ..Acted::new(Status::Asking, Policy::Ask, "", NOW)
        }),
        context: None,
    };
    let never = |handler: Option<&Handler>, change: &Change, at: Value| {
        standing::never(handler, &proposal(change, at), change).map(|(never, _)| never)
    };
    assert_eq!(never(Some(&handler), &review, Value::Null), None);
    let in_repo = |repo: &str| Change {
        repo: Some(repo.into()),
        at: json!({ "repo": repo, "pull": 12 }),
        ..review.clone()
    };
    let azure = in_repo("dev.azure.com/contoso/Équipe Web/widgets");
    assert_eq!(never(Some(&handler), &azure, Value::Null), None);
    let azure_pattern = in_repo("dev.azure.com/contoso/Équipe Web/*");
    let found = never(Some(&handler), &azure_pattern, Value::Null);
    assert_eq!(found, Some(Never::WiderAccess));
    let with = |edit: &dyn Fn(&mut Change)| {
        let mut change = review.clone();
        edit(&mut change);
        change
    };

    let mut cases: Vec<(&str, Change, Never)> = Vec::new();
    for (action, never) in [
        (ActionKind::Approve, Never::Merge),
        (ActionKind::Plan, Never::Merge),
        (ActionKind::Reply, Never::NewAudience),
        (ActionKind::ReplyMail, Never::NewAudience),
    ] {
        cases.push((action.name(), with(&|c| c.action = action), never));
    }
    let (audience, wider) = (Never::NewAudience, Never::WiderAccess);
    let other_repo = with(&|c| c.at["repo"] = json!(GADGETS));
    let by_name = with(&|c| c.at["to"] = json!([ADA]));
    let mentions = with(&|c| c.text = "cc @ada, please".into());
    let azure_mention = with(&|c| c.text = "cc @<6A1E8D1A-0B3C-4D5E-8F90-123456789ABC>".into());
    let in_title = with(&|c| c.title = Some("For @contoso-labs/reviewers".into()));
    let in_thread = with(&|c| c.at["threads"] = json!([{ "path": "a.rs", "text": "@ada?" }]));
    let after_punctuation = ["Done.@ada", "see /@ada", "cc `@ada`", "x-@ada"]
        .map(|text| with(&|c| c.text = text.into()));
    let mut work_item = with(&|c| {
        c.at = json!({ "repo": WIDGETS, "file": "work-item", "label": "proofkin" });
    });
    work_item.action = ActionKind::File;
    let on_work_item = with(&|c| c.at = json!({ "repo": WIDGETS, "work_item": 7 }));
    let no_repo = with(&|c| c.repo = None);
    let pattern = with(&|c| c.repo = Some("github.com/contoso-labs/*".into()));
    for (n, change) in after_punctuation.into_iter().enumerate() {
        let case = [
            "after a period",
            "after a slash",
            "in a code span",
            "after a hyphen",
        ][n];
        cases.push((case, change, audience));
    }
    cases.extend([
        ("another repository", other_repo, audience),
        ("people by name", by_name, audience),
        ("a mention", mentions, audience),
        ("an Azure DevOps mention", azure_mention, audience),
        ("a mention in its title", in_title, audience),
        ("a mention in a thread", in_thread, audience),
        ("an Azure Boards work item filed", work_item, audience),
        (
            "a comment on an Azure Boards work item",
            on_work_item,
            audience,
        ),
        ("no repository", no_repo, wider),
        ("a pattern", pattern, wider),
    ]);
    for (case, change, expected) in &cases {
        let found = never(Some(&handler), change, Value::Null);
        assert_eq!(found, Some(*expected), "{case}");
    }

    let off = Handler {
        on: false,
        ..handler.clone()
    };
    let mut practice = handler.clone();
    let practicing = ActionPolicy::of(Policy::Practice);
    practice.actions.insert(ActionKind::Review, practicing);
    let mut auto = handler.clone();
    let automatic = ActionPolicy::of(Policy::Auto);
    auto.actions.insert(ActionKind::Review, automatic);
    let practicing_handler = Handler {
        mode: Mode::Practice,
        ..handler.clone()
    };
    let mut two_legs = handler.clone();
    two_legs.skills = vec!["release-notes".into()];
    let mut only_trusted = two_legs.clone();
    only_trusted.places = vec![Where::Github];
    assert_eq!(never(Some(&only_trusted), &review, Value::Null), None);
    for (case, handler) in [
        ("removed", None),
        ("off", Some(&off)),
        ("practice", Some(&practice)),
        ("a practicing handler", Some(&practicing_handler)),
        ("auto", Some(&auto)),
        ("the Rule of Two", Some(&two_legs)),
    ] {
        let found = never(handler, &review, Value::Null);
        assert_eq!(found, Some(wider), "{case}");
    }
    let mut asks = json!({});
    asks[ASKS] = json!("the head moved");
    assert_eq!(never(Some(&handler), &review, asks), Some(wider));

    // Its card offers none, saying why, and offers nothing once it doesn't wait.
    let approve = cases[0].1.clone();
    let offered = standing::offer(Some(&handler), &proposal(&approve, Value::Null));
    assert_eq!(
        (&offered["offer"], &offered["never"]),
        (&json!(false), &json!("merge"))
    );
    assert!(offered["why"].as_str().is_some_and(|why| !why.is_empty()));
    let mut done = proposal(&review, Value::Null);
    done.acted.as_mut().unwrap().status = Status::Done;
    assert_eq!(standing::offer(Some(&handler), &done), Value::Null);

    // Signed off by the owner, an approval still can't grant one, and nothing is kept.
    let mut signed = proposal(&approve, Value::Null);
    let acted = signed.acted.as_mut().unwrap();
    acted.status = Status::Done;
    acted.signed_off = Some(SignedOff {
        digest: approve.digest(),
        at: NOW,
        standing: None,
    });
    let run = Run {
        id: String::new(),
        handler: "review".into(),
        request: "3f9a1c07".into(),
        revision: 0,
        triaged: NOW,
        at: NOW,
        outcome: Outcome::Proposed,
        proposals: vec![proposal(&approve, Value::Null), signed],
        dropped: Vec::new(),
        left_out: Vec::new(),
        summary: String::new(),
        why: "Ada asks for a review".into(),
        model: Some("copilot".into()),
        model_calls: 1,
        workiq_calls: 0,
        follow: None,
        again: None,
    };
    let id = Runs::update(&alice.profile, |runs| Ok(runs.record(run))).unwrap();
    let not_offered = refusal(standing::grantable(
        &alice.profile,
        &id,
        1,
        &approve.digest(),
    ));
    let stale = refusal(standing::grantable(
        &alice.profile,
        &id,
        1,
        &review.digest(),
    ));
    assert_eq!(stale, Refusal::Changed(CHANGED.into()));
    let not_granted = refusal(standing::grant(&alice.profile, &id, 2, NOW));
    for refused in [not_offered, not_granted] {
        assert!(
            matches!(&refused, Refusal::Conflict(why) if why.starts_with("no standing approval")),
            "{refused:?}"
        );
    }
    assert!(!StandingApprovals::path(&alice.profile).exists());
}
