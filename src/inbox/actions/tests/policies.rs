//! The policies at work (see [`crate::inbox::actions::policies`]) against fake actions, with
//! the fake model, Work IQ (Teams), gh and az of the engine's tests: each policy, approving at
//! `ask` by default, a repository the owner didn't opt in, each setting that forbids automatic
//! approvals, and the away rule. #2623's standing approvals are in [`standing`].

use super::*;
use crate::audit::InboxActRecord;
use crate::inbox::actions::policies::{self as by_policy, CHANGED, NOT_AWAY};
use crate::standin::away::{self as replies, Replies};
use crate::standin::practice::Grade;

mod standing;

/// What a fake action does while it makes a change, before it says how that ended.
type Meanwhile = Box<dyn FnOnce() + Send>;

/// An action for the tests, of the kind it is given: it drafts where it acts from what the
/// proposal names, makes nothing anywhere, and notes each change it is asked to make, with
/// whether no person signed it off. While it makes one, it first does what the test gave it to
/// (see [`Fake::meanwhile`]), then says it is done, with a link, unless the test gave it how
/// its next change ends (see [`Fake::ends`]).
struct Fake {
    kind: ActionKind,
    workiq: u32,
    drafted: Mutex<Vec<String>>,
    made: Mutex<Vec<(Change, bool)>>,
    meanwhile: Mutex<Option<Meanwhile>>,
    ends: Mutex<Option<Made>>,
    moves: Mutex<Option<Made>>,
}

impl Fake {
    fn new(kind: ActionKind) -> Arc<Self> {
        Self::taking(kind, 0)
    }

    /// One whose changes each take `workiq` Work IQ calls.
    fn taking(kind: ActionKind, workiq: u32) -> Arc<Self> {
        Arc::new(Self {
            kind,
            workiq,
            drafted: Mutex::default(),
            made: Mutex::default(),
            meanwhile: Mutex::default(),
            ends: Mutex::default(),
            moves: Mutex::default(),
        })
    }

    /// Does `then` while it makes its next change.
    fn meanwhile(&self, then: impl FnOnce() + Send + 'static) {
        *self.meanwhile.lock().unwrap() = Some(Box::new(then));
    }

    /// Says its next change ended as `made`.
    fn ends(&self, made: Made) {
        *self.ends.lock().unwrap() = Some(made);
    }

    /// Says, as a host would, that what the next change it is asked about acts on moved since
    /// it was drafted, making it come to `made` (see [`Action::moved`]).
    fn moves(&self, made: Made) {
        *self.moves.lock().unwrap() = Some(made);
    }

    /// The texts of the proposals it drafted.
    fn drafted(&self) -> Vec<String> {
        self.drafted.lock().unwrap().clone()
    }

    /// The changes it made, each with whether no person signed it off.
    fn made(&self) -> Vec<(Change, bool)> {
        self.made.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Action for Fake {
    fn kind(&self) -> ActionKind {
        self.kind
    }

    fn workiq_calls(&self, _change: &Change) -> u32 {
        self.workiq
    }

    async fn draft(
        &self,
        acting: &Acting<'_>,
        proposal: &Proposal,
    ) -> std::result::Result<Draft, String> {
        self.drafted.lock().unwrap().push(proposal.text.clone());
        Ok(Draft {
            at: json!({ "on": proposal.target, "run": acting.run.id }),
            title: proposal.title.clone(),
            text: proposal.text.clone(),
        })
    }

    async fn moved(&self, _acting: &Acting<'_>, _change: &Change) -> Option<Made> {
        self.moves.lock().unwrap().take()
    }

    async fn make(&self, _acting: &Acting<'_>, change: &Change, automatic: bool) -> Made {
        let made = {
            let mut made = self.made.lock().unwrap();
            made.push((change.clone(), automatic));
            made.len()
        };
        let meanwhile = self.meanwhile.lock().unwrap().take();
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        let ends = self.ends.lock().unwrap().take();
        ends.unwrap_or_else(|| {
            Made::done(Some(format!("https://example.test/{}/{made}", self.kind)))
        })
    }
}

/// The fake actions `fakes`, as Proofkin takes them.
fn actions_of(fakes: &[&Arc<Fake>]) -> Vec<Arc<dyn Action>> {
    let mut actions: Vec<Arc<dyn Action>> = Vec::new();
    for fake in fakes {
        let fake: Arc<Fake> = Arc::clone(fake);
        actions.push(fake);
    }
    actions
}

/// Whether each change `fake` made was made with no person's sign-off, in order.
fn automatic(fake: &Fake) -> Vec<bool> {
    let made = fake.made().into_iter();
    made.map(|(_, automatic)| automatic).collect()
}

/// An environment the test changes as it goes, the enterprise's settings read in it.
#[derive(Clone, Default)]
struct Vars(Arc<Mutex<BTreeMap<String, OsString>>>);

impl Vars {
    fn set(&self, name: &str, value: impl Into<OsString>) {
        self.0.lock().unwrap().insert(name.to_owned(), value.into());
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    /// It, as Proofkin reads an environment.
    fn reader(&self) -> impl Fn(&str) -> Option<OsString> + Send + Sync + 'static {
        let vars = self.0.clone();
        move |name: &str| vars.lock().unwrap().get(name).cloned()
    }
}

/// Keeps at `path` that the stand-in read Alice's Outlook automatic replies at `at`, on or
/// off.
fn read_replies(path: &Path, at: u64, on: bool) {
    let read = if on {
        Replies::AlwaysEnabled
    } else {
        Replies::Disabled
    };
    let mut state = replies::State::default();
    state.record(i64::try_from(at).unwrap(), Ok(read));
    state.save(path).unwrap();
}

/// Has Alice away, or back, as the stand-in reads her Outlook automatic replies now.
fn replies_on(alice: &Alice, on: bool) {
    read_replies(&replies::path(&alice.profile), alice.now(), on);
}

/// A link to pull request `number` of gadgets.
fn gadgets_pr(number: u64) -> String {
    format!("https://{GADGETS}/pull/{number}")
}

/// Ada asks Alice `text` in their chat now, as message `id`: a request triage says needs a
/// review in widgets. Returns its ID.
fn asks(alice: &Alice, id: &str, text: &str) -> String {
    let item = teams(id, ADA, CHAT, text, alice.now());
    alice.ask(item, Verdict::Act, Some("review"), Some(WIDGETS))
}

/// Ada asks Alice `text` as message `id`, then one look of the engine with `actions`, the
/// enterprise's settings read in `env`: the run on her request.
async fn look_on(
    alice: &Alice,
    model: &Model,
    actions: &[Arc<dyn Action>],
    env: &Env,
    id: &str,
    text: &str,
) -> Run {
    let request = asks(alice, id, text);
    alice.look_acting(model, &[], actions, env).await;
    run_on(alice, &request)
}

/// The latest run on request `id`.
fn run_on(alice: &Alice, id: &str) -> Run {
    alice.runs().of_request(id)[0].clone()
}

/// What Proofkin did with proposal `n` (from 1) of `run`.
fn acted(run: &Run, n: usize) -> Acted {
    let acted = run.proposals[n - 1].acted.clone();
    acted.unwrap_or_else(|| panic!("Proofkin didn't act on proposal {n}: {run:?}"))
}

/// The refusal `result` is.
fn refusal<T: std::fmt::Debug>(result: anyhow::Result<T>) -> Refusal {
    let error = result.expect_err("it is refused");
    match error.downcast_ref::<Refusal>() {
        Some(refusal) => refusal.clone(),
        None => panic!("{error:#} isn't a refusal"),
    }
}

/// The changes the handlers made, or tried, in the agent's audit log, oldest first.
fn acts(alice: &Alice) -> Vec<InboxActRecord> {
    let records = AuditLog::read_records(&alice.profile.audit_path(), 1000).unwrap();
    records
        .into_iter()
        .filter_map(|record| match record {
            AuditRecord::InboxAct(act) => Some(*act),
            _ => None,
        })
        .collect()
}

/// Alice's review handler: replying, reviewing and approving as `reply`, `review` and
/// `approve` say, its `auto` acting as `when` says.
fn reviewing(reply: Policy, review: Policy, approve: ActionPolicy, when: AutoWhen) -> Handler {
    Handler {
        actions: BTreeMap::from([
            (ActionKind::Reply, ActionPolicy::of(reply)),
            (ActionKind::Review, ActionPolicy::of(review)),
            (ActionKind::Approve, approve),
        ]),
        auto: when,
        ..Handler::new("review", REVIEW_ABOUT)
    }
}

/// Approving that asks, but acts on its own in `repos`.
fn auto_in(repos: &[&str]) -> ActionPolicy {
    let repos = repos.iter().map(|repo| ((*repo).to_owned(), Policy::Auto));
    ActionPolicy {
        policy: Policy::Ask,
        repos: repos.collect(),
    }
}

/// The model's answer that proposes `action` on each of `targets`, saying `text`.
fn proposes(action: &str, targets: &[&str], text: &str) -> String {
    let proposals: Vec<Value> = targets
        .iter()
        .map(|target| json!({ "action": action, "target": target, "title": null, "text": text }))
        .collect();
    proposing(Value::Array(proposals))
}

/// Each policy at work, its action against fakes: `practice` drafts the exact change its action
/// would make, which waits for the owner's grade, as places practice does (good, small edits
/// with the text edited, or wrong with a note), and nothing is made. `ask` waits as a sign-off
/// on the exact change, which the owner may edit; only a sign-off of the change as it is now
/// makes it, exactly, once, as the owner's own, and a declined one is never made. `auto` makes
/// it at once, marked automatic. Each change made is in the agent's audit log by its SHA-256,
/// never with what it says.
#[tokio::test]
async fn practice_drafts_for_a_grade_ask_waits_for_a_sign_off_and_auto_makes_the_exact_change() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    alice.github(json!({ "contoso-labs/widgets": { "private": true } }));
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let handler = reviewing(
        Policy::Practice,
        Policy::Ask,
        auto_in(&[WIDGETS]),
        AutoWhen::Always,
    );
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let reply = Fake::new(ActionKind::Reply);
    let review = Fake::new(ActionKind::Review);
    let approve = Fake::new(ActionKind::Approve);
    let actions = actions_of(&[&reply, &review, &approve]);
    let env = Vars::default().reader();
    let tools = alice.tools(&[], &actions, &env);
    let model = Model::new(vec![
        proposing(json!([
            { "action": "reply", "target": "T1", "title": null, "text": "I'll look today." },
            { "action": "review", "target": "T2", "title": null, "text": "It needs a test." },
            { "action": "approve", "target": "T2", "title": null, "text": "Approved." },
        ])),
        proposes("review", &["T2"], "Please rebase."),
    ]);

    let id = asks(&alice, "t1", &format!("Can you review {}?", widgets_pr(12)));
    let looked = alice.look_acting(&model, &[], &actions, &env).await;
    let tally = Tally {
        practiced: 1,
        asking: 1,
        made: 1,
        ..Tally::default()
    };
    assert_eq!((looked.runs, looked.acted), (1, tally), "{looked:?}");
    let run = run_on(&alice, &id);
    let pr12 = format!("pull request {WIDGETS}#12");
    let change = |action, target: &str, text: &str| Change {
        action,
        target: target.into(),
        repo: Some(WIDGETS.into()),
        at: json!({ "on": target, "run": run.id }),
        title: None,
        text: text.into(),
    };
    let practiced = acted(&run, 1);
    let thread = "the Teams thread of item 1";
    let draft = change(ActionKind::Reply, thread, "I'll look today.");
    assert_eq!(
        (practiced.status, practiced.policy, practiced.change),
        (Status::Practice, Policy::Practice, Some(draft))
    );
    let asking = acted(&run, 2);
    let drafted = change(ActionKind::Review, &pr12, "It needs a test.");
    assert_eq!(
        (asking.status, asking.policy, asking.why.as_str()),
        (Status::Asking, Policy::Ask, "")
    );
    assert_eq!(asking.change.as_ref(), Some(&drafted));
    let auto = acted(&run, 3);
    let approved = change(ActionKind::Approve, &pr12, "Approved.");
    assert_eq!((auto.status, auto.policy), (Status::Done, Policy::Auto));
    assert_eq!(auto.change.as_ref(), Some(&approved));
    let link = "https://example.test/approve/1";
    let ended = auto.ended.unwrap();
    assert_eq!((ended.link.as_deref(), ended.at), (Some(link), NOW));
    assert_eq!(approve.made(), [(approved.clone(), true)]);
    assert_eq!((reply.drafted().len(), review.drafted().len()), (1, 1));
    assert!(reply.made().is_empty() && review.made().is_empty());

    // The owner grades the practice draft, as places practice takes a grade.
    let grading = |grade, text: Option<&str>, note: Option<&str>| Grading {
        grade,
        text: text.map(str::to_owned),
        note: note.map(str::to_owned),
    };
    for (given, field) in [
        (grading(Grade::SmallEdits, None, None), "text"),
        (grading(Grade::Good, Some("I'll look now."), None), "text"),
        (
            grading(Grade::SmallEdits, Some(" I'll look today. "), None),
            "text",
        ),
        (grading(Grade::Good, None, Some("Too slow")), "note"),
    ] {
        let refused = refusal(by_policy::grade(&alice.profile, &run.id, 1, &given, NOW));
        assert!(
            matches!(&refused, Refusal::Bad(named, _) if *named == field),
            "{refused:?}"
        );
    }
    let edited = grading(Grade::SmallEdits, Some("I'll look at it today."), None);
    let graded = by_policy::grade(&alice.profile, &run.id, 1, &edited, NOW).unwrap();
    let graded = graded.acted.unwrap().graded.unwrap();
    assert_eq!(
        (graded.grade, graded.text.as_deref()),
        (Grade::SmallEdits, Some("I'll look at it today."))
    );
    let wrong = grading(Grade::Wrong, None, Some("Don't promise a day."));
    let regraded = by_policy::grade(&alice.profile, &run.id, 1, &wrong, NOW + 60).unwrap();
    let regraded = regraded.acted.unwrap().graded.unwrap();
    assert_eq!(
        (regraded.grade, regraded.note.as_deref(), regraded.at),
        (Grade::Wrong, Some("Don't promise a day."), NOW + 60)
    );
    let good = grading(Grade::Good, None, None);
    let asks_instead = refusal(by_policy::grade(&alice.profile, &run.id, 2, &good, NOW));
    let waits = Refusal::Conflict("it waits for your sign-off".into());
    assert_eq!(asks_instead, waits);
    assert!(reply.made().is_empty());

    // Signing off anything but the change as it is now is refused, and makes nothing.
    let (profile, client, tools) = (&alice.profile, Some(&alice.client), &tools);
    let sign = |id: String, n: usize, digest: String| async move {
        by_policy::sign_off(profile, client, tools, &id, n, &digest).await
    };
    let digest = drafted.digest();
    let unknown = refusal(sign(run.id.clone(), 2, "0123".into()).await);
    assert_eq!(unknown, Refusal::Changed(CHANGED.into()));
    let text = Edit {
        title: None,
        text: Some("It needs a test of the cache.".into()),
    };
    let edited = by_policy::edit(&alice.profile, &run.id, 2, &text).unwrap();
    let edited = edited.acted.unwrap().change.unwrap();
    let expected = Change {
        text: "It needs a test of the cache.".into(),
        ..drafted.clone()
    };
    assert_eq!(edited, expected);
    assert_ne!(edited.digest(), digest);
    let stale = refusal(sign(run.id.clone(), 2, digest.clone()).await);
    assert_eq!(stale, Refusal::Changed(CHANGED.into()));
    let titled = Edit {
        title: Some("Tests".into()),
        text: None,
    };
    let no_title = refusal(by_policy::edit(&alice.profile, &run.id, 2, &titled));
    assert!(matches!(no_title, Refusal::Bad("title", _)), "{no_title:?}");
    let blank = Edit {
        title: None,
        text: Some("  ".into()),
    };
    let empty = refusal(by_policy::edit(&alice.profile, &run.id, 2, &blank));
    assert!(matches!(empty, Refusal::Bad("text", _)), "{empty:?}");
    assert!(review.made().is_empty());

    // Signed off as it is now, exactly that change is made, once, as the owner's own.
    let signed = sign(run.id.clone(), 2, edited.digest()).await.unwrap();
    let signed = signed.acted.unwrap();
    assert_eq!((signed.status, signed.policy), (Status::Done, Policy::Ask));
    let digests = signed.signed_off.map(|signed| signed.digest);
    assert_eq!(digests, Some(edited.digest()));
    assert_eq!(review.made(), [(edited.clone(), false)]);
    let again = refusal(sign(run.id.clone(), 2, edited.digest()).await);
    let once = "it was made, or tried, once already: it is never made again";
    assert_eq!(again, Refusal::Conflict(once.into()));
    let nowhere = refusal(sign("nope".into(), 1, digest.clone()).await);
    assert_eq!(nowhere, Refusal::Unknown("there is no run \"nope\"".into()));
    let fourth = refusal(sign(run.id.clone(), 4, digest.clone()).await);
    let none = format!("the run {} has no proposal 4", run.id);
    assert_eq!(fourth, Refusal::Unknown(none));
    assert_eq!(review.made().len(), 1);

    // A declined change is never made.
    let next = asks(&alice, "t2", &format!("And {}?", widgets_pr(13)));
    let looked = alice.look_acting(&model, &[], &actions, &env).await;
    let asked = Tally {
        asking: 1,
        ..Tally::default()
    };
    assert_eq!(looked.acted, asked, "{looked:?}");
    let waiting = run_on(&alice, &next);
    let declined = by_policy::decline(&alice.profile, &waiting.id, 1, NOW).unwrap();
    let declined = declined.acted.unwrap();
    assert_eq!(declined.status, Status::Declined);
    let digest = declined.change.unwrap().digest();
    let refused = refusal(sign(waiting.id.clone(), 1, digest).await);
    assert_eq!(refused, Refusal::Conflict("you declined it".into()));
    assert_eq!(review.made().len(), 1);

    // Each change made is in the audit log, by its SHA-256, never with what it says.
    let audited = acts(&alice);
    assert_eq!(audited.len(), 2, "{audited:?}");
    let first = &audited[0];
    assert_eq!(
        (first.action, first.policy, first.status, first.proposal),
        (ActionKind::Approve, Policy::Auto, Status::Done, 3)
    );
    assert_eq!((&first.run, &first.request), (&run.id, &id));
    assert_eq!(first.digest, approved.digest());
    assert_eq!(
        first.describe(),
        format!(
            "Inbox: the handler review's approve on {pr12}, on its own (request {id}, run {}, \
             proposal 3): done, {link}",
            run.id
        )
    );
    let second = &audited[1];
    assert_eq!(
        (second.action, second.policy, second.status, second.proposal),
        (ActionKind::Review, Policy::Ask, Status::Done, 2)
    );
    assert_eq!(second.digest, edited.digest());
    assert!(second.describe().contains(", signed off by you ("));
    let log = std::fs::read_to_string(alice.profile.audit_path()).unwrap();
    for said in ["Approved.", "It needs a test", "I'll look", "Please rebase"] {
        assert!(!log.contains(said), "{said}: {log}");
    }
}

/// `off` does nothing: a proposal whose action is off by the time Proofkin acts on it, or whose
/// handler is off, is kept as such, saying why, and its action drafts nothing. A proposal of an
/// action Proofkin can't take yet stays as it is. A change the agent stopped making is kept as
/// of unknown outcome when it starts again, in the audit log too, and is never made again.
#[tokio::test]
async fn off_does_nothing_and_a_change_the_agent_stopped_making_is_never_made_again() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    let mut handler = reviewing(
        Policy::Practice,
        Policy::Ask,
        auto_in(&[WIDGETS]),
        AutoWhen::Always,
    );
    let practice = ActionPolicy::of(Policy::Practice);
    handler.actions.insert(ActionKind::File, practice.clone());
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let review = Fake::new(ActionKind::Review);
    let actions = actions_of(&[&review]);
    let env = Vars::default().reader();
    let tools = alice.tools(&[], &actions, &env);
    let pr14 = format!("pull request {WIDGETS}#14");
    let proposed = |action, target: &str, policy| Proposal {
        action,
        target: target.into(),
        on: None,
        repo: Some(WIDGETS.into()),
        policy,
        title: None,
        text: "Proposed".into(),
        at: Value::Null,
        acted: None,
        context: None,
    };
    let record = |proposals: Vec<Proposal>| -> String {
        let run = Run {
            id: String::new(),
            handler: "review".into(),
            request: "3f9a1c07".into(),
            revision: 0,
            triaged: NOW,
            at: NOW,
            outcome: Outcome::Proposed,
            proposals,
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
        Runs::update(&alice.profile, |runs| Ok(runs.record(run))).unwrap()
    };
    let kept = |id: &str| alice.runs().get(id).cloned().unwrap();

    // The owner turned reviewing off before Proofkin acted on its proposal.
    let id = record(vec![
        proposed(ActionKind::Review, &pr14, Policy::Ask),
        proposed(
            ActionKind::File,
            &format!("repository {WIDGETS}"),
            Policy::Practice,
        ),
    ]);
    let reviews_off = HandlerChange {
        actions: Some(BTreeMap::from([
            (ActionKind::Review, ActionPolicy::of(Policy::Off)),
            (ActionKind::File, practice),
        ])),
        ..HandlerChange::default()
    };
    handlers::set(&alice.profile, "review", reviews_off, &[]).unwrap();
    let client = Some(&alice.client);
    let tally = by_policy::act(&alice.profile, client, &tools, &id)
        .await
        .unwrap();
    let one_off = Tally {
        off: 1,
        ..Tally::default()
    };
    assert_eq!(tally, one_off);
    let run = kept(&id);
    let off = acted(&run, 1);
    assert_eq!(
        (off.status, off.policy, off.change),
        (Status::Off, Policy::Off, None)
    );
    assert_eq!(
        off.why,
        format!("review is off in {WIDGETS}: nothing happened")
    );
    assert_eq!(
        run.proposals[1].acted, None,
        "Proofkin can't file anything yet"
    );
    assert!(review.drafted().is_empty() && review.made().is_empty());

    // With the handler off, nothing happens either.
    let handler_off = HandlerChange {
        on: Some(false),
        ..HandlerChange::default()
    };
    handlers::set(&alice.profile, "review", handler_off, &[]).unwrap();
    let id = record(vec![proposed(ActionKind::Review, &pr14, Policy::Ask)]);
    let tally = by_policy::act(&alice.profile, client, &tools, &id)
        .await
        .unwrap();
    assert_eq!(tally, one_off);
    let off = acted(&kept(&id), 1);
    let why = "the handler review is off, or was removed: nothing happened";
    assert_eq!((off.status, off.why.as_str()), (Status::Off, why));
    assert!(review.drafted().is_empty());

    // The agent stopped while it made a signed-off change: when it starts again, whether it was
    // made isn't known, so it is never made again.
    let change = Change {
        action: ActionKind::Review,
        target: pr14.clone(),
        repo: Some(WIDGETS.into()),
        at: json!({ "on": pr14 }),
        title: None,
        text: "Proposed".into(),
    };
    let signed = SignedOff {
        digest: change.digest(),
        at: NOW,
        standing: None,
    };
    let making = record(vec![Proposal {
        acted: Some(Acted {
            change: Some(change.clone()),
            signed_off: Some(signed),
            ..Acted::new(Status::Making, Policy::Ask, "", NOW)
        }),
        ..proposed(ActionKind::Review, &pr14, Policy::Ask)
    }]);
    let settled = by_policy::settle(&alice.profile, &alice.audit, NOW + 60).unwrap();
    assert_eq!(settled, 1);
    let uncertain = acted(&kept(&making), 1);
    assert_eq!(uncertain.status, Status::Uncertain);
    let ended = uncertain.ended.unwrap();
    assert_eq!(ended.at, NOW + 60);
    let stopped = "The agent stopped while making it";
    assert!(ended.text.starts_with(stopped), "{}", ended.text);
    let audited = acts(&alice);
    assert_eq!(audited.len(), 1, "{audited:?}");
    assert_eq!(
        (
            audited[0].status,
            audited[0].policy,
            audited[0].run.as_str()
        ),
        (Status::Uncertain, Policy::Ask, making.as_str())
    );
    assert_eq!(audited[0].digest, change.digest());
    let digest = change.digest();
    let sign = by_policy::sign_off(&alice.profile, client, &tools, &making, 1, &digest).await;
    let once = "it was made, or tried, once already: it is never made again";
    assert_eq!(refusal(sign), Refusal::Conflict(once.into()));
    let again = by_policy::settle(&alice.profile, &alice.audit, NOW + 120).unwrap();
    assert_eq!(again, 0);
    assert!(review.made().is_empty());
}

/// A sign-off of a review or an approval is bound to the head its card showed (#2623): its
/// card's `bound` names that head. Once its pull request moved since, as its host says now,
/// the sign-off of the digest the owner was shown is refused as changed, saying why: nothing
/// is made, and it ends as making it would have, its handler running on the request again for
/// the new head. It is refused so too when making it finds its pull request moved after its
/// host was asked. A digest that isn't the change's is refused as changed too, while the change
/// of a pull request that didn't move is made once signed off.
#[tokio::test]
async fn a_moved_head_refuses_the_sign_off_as_changed_and_makes_nothing() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    let handler = reviewing(
        Policy::Practice,
        Policy::Ask,
        auto_in(&[]),
        AutoWhen::Always,
    );
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let review = Fake::new(ActionKind::Review);
    let actions = actions_of(&[&review]);
    let env = Vars::default().reader();
    let tools = alice.tools(&[], &actions, &env);
    let pull = |n: u64| format!("pull request {WIDGETS}#{n}");
    let change = |n: u64, head: &str| Change {
        action: ActionKind::Review,
        target: pull(n),
        repo: Some(WIDGETS.into()),
        at: json!({ "repo": WIDGETS, "pull": n, "head": head }),
        title: None,
        text: "It needs a test.".into(),
    };
    let shown_head = "1".repeat(40);
    let (moving, still) = (change(14, &shown_head), change(15, &"3".repeat(40)));
    let racing = change(16, &shown_head);
    let bound = moving.bound();
    assert_eq!(
        (&bound["kind"], &bound["head"], &bound["digest"]),
        (&json!("head"), &json!(shown_head), &json!(moving.digest()))
    );
    let waiting = |change: &Change| Proposal {
        action: ActionKind::Review,
        target: change.target.clone(),
        on: None,
        repo: Some(WIDGETS.into()),
        policy: Policy::Ask,
        title: None,
        text: change.text.clone(),
        at: Value::Null,
        acted: Some(Acted {
            change: Some(change.clone()),
            ..Acted::new(Status::Asking, Policy::Ask, "", NOW)
        }),
        context: None,
    };
    let run = Run {
        id: String::new(),
        handler: "review".into(),
        request: "3f9a1c07".into(),
        revision: 0,
        triaged: NOW,
        at: NOW,
        outcome: Outcome::Proposed,
        proposals: vec![waiting(&moving), waiting(&still), waiting(&racing)],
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
    let client = Some(&alice.client);
    let sign = |n: usize, digest: String| {
        let (profile, tools, id) = (&alice.profile, &tools, id.clone());
        async move { by_policy::sign_off(profile, client, tools, &id, n, &digest).await }
    };

    // Its pull request moved since its card showed its head: refused as changed.
    let why = "the pull request moved since its review: its head is 222222222222, not \
               111111111111, so its review wasn't posted";
    review.moves(Made::Again(why.into()));
    let stale = refusal(sign(1, moving.digest()).await);
    let refused = format!("{why}; its handler runs on the request again");
    assert_eq!(stale, Refusal::Changed(refused.clone()));
    assert!(review.made().is_empty(), "nothing was made");
    let kept = alice.runs().get(&id).cloned().unwrap();
    let ended = acted(&kept, 1);
    assert_eq!(ended.status, Status::Failed);
    assert_eq!(ended.ended.unwrap().text, format!("Not made: {refused}"));
    assert!(
        kept.again.is_some(),
        "its handler runs on the request again"
    );
    let again = refusal(sign(1, moving.digest()).await);
    assert!(matches!(again, Refusal::Conflict(_)), "{again:?}");

    // A digest that isn't the change's is refused as changed; the one shown is made, once.
    let other = refusal(sign(2, moving.digest()).await);
    assert_eq!(other, Refusal::Changed(CHANGED.into()));
    let signed = sign(2, still.digest()).await.unwrap().acted.unwrap();
    assert_eq!(signed.status, Status::Done);
    assert_eq!(review.made(), [(still.clone(), false)]);

    // Its pull request moved after its host was asked, as making it finds: refused as changed
    // too, and it ends as making it came to.
    let mover = Arc::clone(&review);
    review.meanwhile(move || mover.moves(Made::Again(why.into())));
    review.ends(Made::Again(why.into()));
    let raced = refusal(sign(3, racing.digest()).await);
    assert_eq!(raced, Refusal::Changed(refused.clone()));
    let ended = acted(&alice.runs().get(&id).cloned().unwrap(), 3);
    assert_eq!(ended.ended.unwrap().text, format!("Not made: {refused}"));
}

/// Approving stays the owner's: given no policy, it asks, even while the owner is away and the
/// handler acts always. It approves on its own only in a repository the owner opted in, and
/// opting one in answers the notice that the organization may require a human reviewer; in a
/// repository not opted in, on GitHub or on Azure Repos (read with Azure Boards and az), it
/// asks, even where the handler's file was edited by hand to approve on its own everywhere,
/// saying why.
#[tokio::test]
async fn approving_asks_by_default_and_on_its_own_only_in_a_repository_the_owner_opted_in() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    alice.connect(GADGETS, octo());
    alice.connect(APP, ada());
    alice.github(json!({
        "contoso-labs/widgets": { "private": true },
        "contoso-labs/gadgets": { "private": true },
    }));
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    replies_on(&alice, true);
    let default = ActionPolicy::of(ActionKind::Approve.default_policy());
    let handler = reviewing(Policy::Off, Policy::Off, default, AutoWhen::Always);
    let saved = handlers::add(&alice.profile, handler, &[]).unwrap();
    let asks_everywhere = [Some(WIDGETS), Some(GADGETS), None]
        .into_iter()
        .all(|repo| saved.handler.policy(ActionKind::Approve, repo) == Policy::Ask);
    assert!(asks_everywhere, "{:?}", saved.handler);
    assert_eq!(saved.notice, None);
    let approve = Fake::new(ActionKind::Approve);
    let actions = actions_of(&[&approve]);
    let env = Vars::default().reader();
    let model = Model::new(vec![
        proposes("approve", &["T1", "T2"], "Approved."),
        proposes("approve", &["T1", "T2"], "Approved."),
        proposes("approve", &["T1"], "Approved."),
        proposes("approve", &["T1"], "Approved."),
    ]);
    let both = |widgets: u64, gadgets: u64| {
        format!(
            "Please approve {} and {}",
            widgets_pr(widgets),
            gadgets_pr(gadgets)
        )
    };

    // Approving at its default, both ask, though Alice is away and the handler acts always.
    let run = look_on(&alice, &model, &actions, &env, "t1", &both(21, 22)).await;
    for n in [1, 2] {
        let asking = acted(&run, n);
        assert_eq!(
            (asking.status, asking.policy, asking.why.as_str()),
            (Status::Asking, Policy::Ask, ""),
            "{n}"
        );
    }
    assert!(approve.made().is_empty());

    // Alice opts widgets in: she is told her organization may require a human reviewer.
    let opted = HandlerChange {
        actions: Some(BTreeMap::from([(ActionKind::Approve, auto_in(&[WIDGETS]))])),
        ..HandlerChange::default()
    };
    let saved = handlers::set(&alice.profile, "review", opted, &[]).unwrap();
    let notice = format!(
        "The handler review now approves pull requests on its own, in your name, in {WIDGETS} \
         (always). {}",
        handlers::HUMAN_REVIEWER
    );
    assert_eq!(saved.notice, Some(notice));
    let human = "Your organization may require a human reviewer";
    assert!(handlers::HUMAN_REVIEWER.starts_with(human));
    let instructions = HandlerChange {
        instructions: Some("Read the diff first.".into()),
        ..HandlerChange::default()
    };
    let saved = handlers::set(&alice.profile, "review", instructions, &[]).unwrap();
    assert_eq!(saved.notice, None);

    // It approves on its own in widgets; in gadgets, which she didn't opt in, it asks.
    let run = look_on(&alice, &model, &actions, &env, "t2", &both(23, 24)).await;
    let widgets = acted(&run, 1);
    assert_eq!(
        (widgets.status, widgets.policy),
        (Status::Done, Policy::Auto)
    );
    let gadgets = acted(&run, 2);
    assert_eq!(
        (gadgets.status, gadgets.policy, gadgets.why.as_str()),
        (Status::Asking, Policy::Ask, "")
    );
    let pr23 = format!("pull request {WIDGETS}#23");
    let targets = |made: Vec<(Change, bool)>| -> Vec<(String, bool)> {
        made.into_iter()
            .map(|(change, automatic)| (change.target, automatic))
            .collect()
    };
    assert_eq!(targets(approve.made()), [(pr23.clone(), true)]);

    // Edited by hand to approve on its own everywhere, it still asks in gadgets.
    let mut kept = Handlers::load(&alice.profile).unwrap();
    let everywhere = ActionPolicy {
        policy: Policy::Auto,
        ..auto_in(&[WIDGETS])
    };
    kept.handlers[0]
        .actions
        .insert(ActionKind::Approve, everywhere);
    let path = Handlers::path(&alice.profile);
    std::fs::write(&path, serde_json::to_string(&kept).unwrap()).unwrap();
    let text = format!("Please approve {}", gadgets_pr(25));
    let run = look_on(&alice, &model, &actions, &env, "t3", &text).await;
    let asked = acted(&run, 1);
    let why = |repo: &str| {
        format!(
            "approving on its own is only for the repositories you opt in, and {repo} isn't \
             one: it asks you"
        )
    };
    assert_eq!(
        (asked.status, asked.policy, asked.why),
        (Status::Asking, Policy::Ask, why(GADGETS))
    );

    // So does an Azure Repos pull request, read with Azure Boards and az, in a repository she
    // didn't opt in.
    let pull = azure_pull(7, "ben@contoso.com", alice.now());
    let id = alice.ask(pull, Verdict::Act, Some("review"), Some(APP));
    alice.look_acting(&model, &[], &actions, &env).await;
    let asked = acted(&run_on(&alice, &id), 1);
    let change = asked.change.clone().unwrap();
    let pr7 = format!("pull request {APP}#7");
    assert_eq!((change.target, change.repo), (pr7, Some(APP.to_owned())));
    assert_eq!(
        (asked.status, asked.policy, asked.why),
        (Status::Asking, Policy::Ask, why(APP))
    );
    assert_eq!(targets(approve.made()), [(pr23, true)]);

    // Opting gadgets in too tells her of gadgets alone.
    let opted = HandlerChange {
        actions: Some(BTreeMap::from([(
            ActionKind::Approve,
            auto_in(&[WIDGETS, GADGETS]),
        )])),
        ..HandlerChange::default()
    };
    let saved = handlers::set(&alice.profile, "review", opted, &[]).unwrap();
    let notice = saved.notice.unwrap();
    let gadgets_alone = format!("in your name, in {GADGETS} (always)");
    assert!(notice.contains(&gadgets_alone), "{notice}");
}

/// Approving on its own stops while automatic approvals are forbidden, by each setting that
/// forbids them, read again just before each approval: this profile's (`proofkin share
/// approve-auto forbidden`), `PROOFKIN_APPROVE_AUTO`, a managed settings file that
/// `PROOFKIN_MANAGED_SETTINGS` names, and one that can't be read. Each approval then asks,
/// saying what forbids it, and the owner's own sign-off still approves. A setting that forbids
/// them while one approval is being made stops the next in the same run; once none forbids
/// them, it approves on its own again.
#[tokio::test]
async fn each_setting_that_forbids_automatic_approvals_makes_approving_ask_checked_before_each() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    alice.github(json!({ "contoso-labs/widgets": { "private": true } }));
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let handler = reviewing(
        Policy::Off,
        Policy::Off,
        auto_in(&[WIDGETS]),
        AutoWhen::Always,
    );
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let approve = Fake::new(ActionKind::Approve);
    let actions = actions_of(&[&approve]);
    let vars = Vars::default();
    let env = vars.reader();
    let tools = alice.tools(&[], &actions, &env);
    let one = || proposes("approve", &["T1"], "Approved.");
    let two = proposes("approve", &["T1", "T2"], "Approved.");
    let model = Model::new(vec![one(), one(), one(), one(), one(), two, one()]);
    let please = |n: u64| format!("Please approve {}", widgets_pr(n));
    let forbidden = |by: &str| format!("automatic approvals are forbidden by {by}: it asks you");
    let asks_why = |run: &Run, n: usize| -> String {
        let asked = acted(run, n);
        assert_eq!((asked.status, asked.policy), (Status::Asking, Policy::Ask));
        asked.why
    };

    // Allowed: it approves on its own.
    let run = look_on(&alice, &model, &actions, &env, "t31", &please(31)).await;
    assert_eq!(acted(&run, 1).status, Status::Done);

    // This profile's setting forbids them: it asks, and Alice's own sign-off still approves.
    let profile = &alice.profile;
    profile.set_approve_auto(AutoApprove::Forbidden).unwrap();
    let run = look_on(&alice, &model, &actions, &env, "t32", &please(32)).await;
    assert_eq!(asks_why(&run, 1), forbidden("this profile's setting"));
    let digest = acted(&run, 1).change.unwrap().digest();
    let client = Some(&alice.client);
    let signed = by_policy::sign_off(profile, client, &tools, &run.id, 1, &digest).await;
    assert_eq!(signed.unwrap().acted.unwrap().status, Status::Done);
    profile.set_approve_auto(AutoApprove::Allowed).unwrap();

    // So does PROOFKIN_APPROVE_AUTO.
    vars.set("PROOFKIN_APPROVE_AUTO", "forbidden");
    let run = look_on(&alice, &model, &actions, &env, "t33", &please(33)).await;
    assert_eq!(asks_why(&run, 1), forbidden("PROOFKIN_APPROVE_AUTO"));
    vars.clear();

    // So does a managed settings file, and one that can't be read.
    let managed = alice.root.path().join("managed-settings.json");
    std::fs::write(&managed, r#"{"approve_auto": "forbidden"}"#).unwrap();
    vars.set("PROOFKIN_MANAGED_SETTINGS", &managed);
    let run = look_on(&alice, &model, &actions, &env, "t34", &please(34)).await;
    let by = format!("the managed settings file {}", managed.display());
    assert_eq!(asks_why(&run, 1), forbidden(&by));
    std::fs::write(&managed, "approve_auto = forbidden").unwrap();
    let run = look_on(&alice, &model, &actions, &env, "t35", &please(35)).await;
    let why = asks_why(&run, 1);
    let unreadable = format!("automatic approvals are forbidden by {by}, which can't be read (");
    assert!(why.starts_with(&unreadable), "{why}");
    vars.clear();

    // Forbidden while the first approval of a run is being made, the next one asks.
    let forbidding = vars.clone();
    approve.meanwhile(move || forbidding.set("PROOFKIN_APPROVE_AUTO", "forbidden"));
    let both = format!("Please approve {} and {}", widgets_pr(36), widgets_pr(37));
    let run = look_on(&alice, &model, &actions, &env, "t36", &both).await;
    assert_eq!(acted(&run, 1).status, Status::Done);
    assert_eq!(asks_why(&run, 2), forbidden("PROOFKIN_APPROVE_AUTO"));
    vars.clear();

    // Once nothing forbids them, it approves on its own again.
    let run = look_on(&alice, &model, &actions, &env, "t38", &please(38)).await;
    assert_eq!(acted(&run, 1).status, Status::Done);
    let made: Vec<(String, bool)> = approve
        .made()
        .into_iter()
        .map(|(change, automatic)| (change.target, automatic))
        .collect();
    let pull = |n: u64| format!("pull request {WIDGETS}#{n}");
    let expected = [
        (pull(31), true),
        (pull(32), false),
        (pull(36), true),
        (pull(38), true),
    ];
    assert_eq!(made, expected);
}

/// The away rule: `auto` acts on its own only while the owner is away, as the stand-in reads
/// their Outlook automatic replies, and asks while they aren't, saying why. When they come back
/// while a change is being made, it goes on, and the next one asks. A handler that acts always
/// acts on its own whether they are away or not. Within the handler's limits: each change made
/// on its own takes its Work IQ calls from the handler's daily budget first, and with none
/// left, it asks.
#[tokio::test]
async fn auto_acts_only_while_the_owner_is_away_unless_always_and_a_change_under_way_goes_on() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    alice.github(json!({ "contoso-labs/widgets": { "private": true } }));
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let no_approving = ActionPolicy::of(Policy::Off);
    let handler = reviewing(Policy::Auto, Policy::Auto, no_approving, AutoWhen::Away);
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let reply = Fake::taking(ActionKind::Reply, 1);
    let review = Fake::new(ActionKind::Review);
    let actions = actions_of(&[&reply, &review]);
    let env = Vars::default().reader();
    let both = || {
        proposing(json!([
            { "action": "reply", "target": "T1", "title": null, "text": "Looking now." },
            { "action": "review", "target": "T2", "title": null, "text": "It needs a test." },
        ]))
    };
    let replying = || proposes("reply", &["T1"], "Looking now.");
    let model = Model::new(vec![both(), replying(), both(), replying(), replying()]);
    let review_pr = |n: u64| format!("Can you review {}?", widgets_pr(n));

    // Not away: neither is made on its own; each asks, saying why.
    let run = look_on(&alice, &model, &actions, &env, "t41", &review_pr(41)).await;
    for n in [1, 2] {
        let asking = acted(&run, n);
        assert_eq!(
            (asking.status, asking.policy, asking.why.as_str()),
            (Status::Asking, Policy::Ask, NOT_AWAY),
            "{n}"
        );
    }
    assert_eq!((reply.drafted().len(), review.drafted().len()), (1, 1));
    assert!(reply.made().is_empty() && review.made().is_empty());

    // Away, by her automatic replies: it replies on its own.
    replies_on(&alice, true);
    let run = look_on(&alice, &model, &actions, &env, "t42", &review_pr(42)).await;
    assert_eq!(acted(&run, 1).status, Status::Done);
    assert_eq!(automatic(&reply), [true]);

    // She comes back while the reply is being made: it goes on, and the review asks.
    let (path, at) = (replies::path(&alice.profile), alice.now());
    reply.meanwhile(move || read_replies(&path, at, false));
    let run = look_on(&alice, &model, &actions, &env, "t43", &review_pr(43)).await;
    assert_eq!(acted(&run, 1).status, Status::Done);
    let review_asks = acted(&run, 2);
    assert_eq!(
        (review_asks.status, review_asks.why.as_str()),
        (Status::Asking, NOT_AWAY)
    );
    assert_eq!(automatic(&reply), [true, true]);
    assert!(review.made().is_empty());

    // Acting always, it replies on its own though she is back.
    let always = HandlerChange {
        auto: Some(AutoWhen::Always),
        ..HandlerChange::default()
    };
    handlers::set(&alice.profile, "review", always, &[]).unwrap();
    let run = look_on(&alice, &model, &actions, &env, "t44", &review_pr(44)).await;
    assert_eq!(acted(&run, 1).status, Status::Done);
    assert_eq!(automatic(&reply), [true, true, true]);

    // Within its limits: each reply takes a Work IQ call from the handler's daily budget, and
    // with none left today, it asks.
    let today = alice.clock.now().date_naive().to_string();
    let spent = alice.runs().used("review").workiq_on(&today);
    let budget = Budget {
        model_calls_per_day: 50,
        workiq_calls_per_day: spent + 1,
        ..Budget::default()
    };
    let tight = HandlerChange {
        budget: Some(budget),
        ..HandlerChange::default()
    };
    handlers::set(&alice.profile, "review", tight, &[]).unwrap();
    let run = look_on(&alice, &model, &actions, &env, "t45", &review_pr(45)).await;
    let asked = acted(&run, 1);
    let why = format!(
        "its share of {} calls a day is spent, until midnight, so it can't act on its own: it \
         asks you",
        spent + 1
    );
    assert_eq!(
        (asked.status, asked.policy, asked.why),
        (Status::Asking, Policy::Ask, why)
    );
    assert_eq!(automatic(&reply).len(), 3);
}

/// Once a proposal its handler's built-in decided itself isn't made, the replies after it in
/// its run aren't sent: the model wrote them from what the built-in decided. Here the pull
/// request moved under the review a built-in decided, so the review isn't made and the handler
/// runs on the request again; the reply after it, though replying is at auto, is kept as not
/// sent, saying why, and its action drafts nothing.
#[tokio::test]
async fn a_reply_after_a_built_ins_proposal_that_wasnt_made_isnt_sent() {
    let alice = Alice::new(600);
    let handler = reviewing(Policy::Auto, Policy::Auto, auto_in(&[]), AutoWhen::Always);
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let review = Fake::new(ActionKind::Review);
    review.ends(Made::Again(
        "the pull request moved since its review".into(),
    ));
    let reply = Fake::new(ActionKind::Reply);
    let actions = actions_of(&[&review, &reply]);
    let env = Vars::default().reader();
    let tools = alice.tools(&[], &actions, &env);
    let pr12 = format!("pull request {WIDGETS}#12");
    let proposed = |action, target: &str, at: Value| Proposal {
        action,
        target: target.into(),
        on: None,
        repo: Some(WIDGETS.into()),
        policy: Policy::Auto,
        title: None,
        text: "Proposed".into(),
        at,
        acted: None,
        context: None,
    };
    let run = Run {
        id: String::new(),
        handler: "review".into(),
        request: "3f9a1c07".into(),
        revision: 0,
        triaged: NOW,
        at: NOW,
        outcome: Outcome::Proposed,
        proposals: vec![
            proposed(ActionKind::Review, &pr12, json!({ "head": "1".repeat(40) })),
            proposed(ActionKind::Reply, "the Teams thread of item 1", Value::Null),
        ],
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
    let client = Some(&alice.client);
    let tally = by_policy::act(&alice.profile, client, &tools, &id)
        .await
        .unwrap();
    let failed = Tally {
        failed: 2,
        ..Tally::default()
    };
    assert_eq!(tally, failed);
    let kept = alice.runs().get(&id).cloned().unwrap();
    assert_eq!(acted(&kept, 1).status, Status::Failed);
    assert!(
        kept.again.is_some(),
        "the handler runs on the request again"
    );
    let held = acted(&kept, 2);
    let why = format!(
        "not sent: the review on {pr12} before it in this run wasn't made, so what it says might \
         not hold"
    );
    assert_eq!(
        (held.status, held.policy, held.why),
        (Status::Failed, Policy::Auto, why)
    );
    assert!(reply.drafted().is_empty() && reply.made().is_empty());
}

/// The Rule of Two (#2668): a handler that takes requests everywhere, Teams and mail among
/// them (untrusted), uses Alice's skill and a tool of her tickets server (private), and replies,
/// reviews and plans at `auto` (outside) asks for every change, though it acts always; the run
/// keeps why, naming the rule, its three legs and how to drop each. Dropping any one leg lets
/// `auto` act on its own: taking requests only on GitHub, where a private repository's people
/// write; or removing the skill and the tool. A plan at `auto`, which may open a pull request,
/// keeps the outside leg on its own, so it asks until it too is set to practice.
#[tokio::test]
async fn auto_asks_by_the_rule_of_two_until_any_one_of_its_three_legs_is_dropped() {
    let alice = Alice::new(600);
    alice.connect(WIDGETS, octo());
    alice.github(json!({ "contoso-labs/widgets": { "private": true } }));
    alice.chat(CHAT, &[(OWNER, TENANT), (ADA, TENANT)]);
    let auto = ActionPolicy::of(Policy::Auto);
    let practice = ActionPolicy::of(Policy::Practice);
    let skills = || vec!["release-notes".to_owned()];
    let tools = || BTreeMap::from([("tickets".to_owned(), vec!["get_ticket".to_owned()])]);
    let handler = Handler {
        skills: skills(),
        mcp: tools(),
        actions: BTreeMap::from([
            (ActionKind::Reply, auto.clone()),
            (ActionKind::Review, auto.clone()),
            (ActionKind::Plan, auto.clone()),
        ]),
        auto: AutoWhen::Always,
        ..Handler::new("review", REVIEW_ABOUT)
    };
    handlers::add(&alice.profile, handler, &[]).unwrap();
    let reply = Fake::new(ActionKind::Reply);
    let review = Fake::new(ActionKind::Review);
    let plan = Fake::new(ActionKind::Plan);
    let actions = actions_of(&[&reply, &review, &plan]);
    let env = Vars::default().reader();
    let reply_and_plan = || {
        proposing(json!([
            { "action": "reply", "target": "T1", "title": null, "text": "Looking now." },
            { "action": "plan", "target": "T3", "title": null,
              "text": "fix widgets Add the missing test\nship after fix pr widgets\n" },
        ]))
    };
    let model = Model::new(vec![
        reply_and_plan(),
        proposes("review", &["T1"], "It needs a test."),
        proposes("reply", &["T1"], "Looking now."),
        reply_and_plan(),
        reply_and_plan(),
    ]);
    let review_pr = |number: u64| format!("Can you review {}?", widgets_pr(number));
    let set = |change: HandlerChange| {
        handlers::set(&alice.profile, "review", change, &[]).unwrap();
    };

    // All three legs: the reply and the plan each ask, saying why, and nothing is made.
    let run = look_on(&alice, &model, &actions, &env, "t61", &review_pr(61)).await;
    let why = |drop: &str| {
        format!(
            "the Rule of Two: this handler reads text someone untrusted wrote, reaches private \
             data and changes things outside Proofkin on its own, so auto asks you; to let it \
             act alone, drop one: untick Teams and Mail; or remove the skill release-notes, and \
             remove the MCP tools of tickets; or {drop}"
        )
    };
    let all = why("Reply → Practice and Review → Practice and Plan → Practice");
    for proposal in [1, 2] {
        let asking = acted(&run, proposal);
        assert_eq!(
            (asking.status, asking.policy, asking.why.as_str()),
            (Status::Asking, Policy::Ask, all.as_str()),
            "{proposal}"
        );
    }
    assert!(reply.made().is_empty() && plan.made().is_empty());

    // Untrusted dropped: taking requests only on GitHub, it reviews on its own.
    set(HandlerChange {
        places: Some(vec![Where::Github]),
        ..HandlerChange::default()
    });
    let notification = notified(WIDGETS, 62, alice.now());
    let request = alice.ask(notification, Verdict::Act, Some("review"), Some(WIDGETS));
    alice.look_acting(&model, &[], &actions, &env).await;
    let run = run_on(&alice, &request);
    assert_eq!(acted(&run, 1).status, Status::Done, "{run:?}");
    assert_eq!(automatic(&review), [true]);

    // Private dropped: everywhere again, but with no skill or tool, it replies on its own.
    set(HandlerChange {
        places: Some(Vec::new()),
        skills: Some(Vec::new()),
        mcp: Some(BTreeMap::new()),
        ..HandlerChange::default()
    });
    let run = look_on(&alice, &model, &actions, &env, "t63", &review_pr(63)).await;
    assert_eq!(acted(&run, 1).status, Status::Done, "{run:?}");
    assert_eq!(automatic(&reply), [true]);

    // A plan keeps the outside leg: with its skill and tool back and replying and reviewing in
    // practice, its plan at auto, which opens a pull request, still asks by the rule.
    set(HandlerChange {
        skills: Some(skills()),
        mcp: Some(tools()),
        actions: Some(BTreeMap::from([
            (ActionKind::Reply, practice.clone()),
            (ActionKind::Review, practice.clone()),
            (ActionKind::Plan, auto),
        ])),
        ..HandlerChange::default()
    });
    let run = look_on(&alice, &model, &actions, &env, "t64", &review_pr(64)).await;
    assert_eq!(acted(&run, 1).status, Status::Practice, "{run:?}");
    let asking = acted(&run, 2);
    assert_eq!(
        (asking.status, asking.policy, asking.why.as_str()),
        (Status::Asking, Policy::Ask, why("Plan → Practice").as_str()),
        "{run:?}"
    );

    // Outside dropped: with its plan in practice too, nothing asks by the rule.
    set(HandlerChange {
        actions: Some(BTreeMap::from([
            (ActionKind::Reply, practice.clone()),
            (ActionKind::Review, practice.clone()),
            (ActionKind::Plan, practice),
        ])),
        ..HandlerChange::default()
    });
    let run = look_on(&alice, &model, &actions, &env, "t65", &review_pr(65)).await;
    assert_eq!(acted(&run, 1).status, Status::Practice, "{run:?}");
    assert_eq!(acted(&run, 2).status, Status::Practice, "{run:?}");
    assert_eq!(automatic(&reply), [true]);
    assert!(plan.made().is_empty());
}
