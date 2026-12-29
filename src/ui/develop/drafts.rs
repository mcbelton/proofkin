//! The plans a lead asks to draft (#2326). The drafter takes 10 to 30 minutes or more for a
//! plan of several steps at high reasoning: longer than a turn may run, and than the model's
//! MCP client waits for one tool call. So `draft_plan` starts the draft in the background,
//! with the profile's own model as the Plan box's `POST /api/plans/draft` drafts it, and
//! answers with its id at once: no turn is held open and no tool call waits while it runs.
//! The session keeps it meanwhile (see [`develop::Drafting`]; the page says "Drafting a plan
//! for #N (started HH:MM)"), and its end wakes the lead at once (see [`follow::drafted`]) with
//! the plan and its check's problems, to ask the owner to run it or to draft it again as they
//! asked, or with why it wasn't drafted. Deleting the session stops its drafts (see
//! [`session_deleted`]). A draft that ended unseen (the agent stopped while it was drafted, or
//! the session was deleted meanwhile) wakes the lead as not drafted (see [`settle`]).

use super::*;
use crate::develop::{Drafting, EventKind};
use crate::plan_draft::{Ask, Drafted, Subject};
use crate::tracker::IssueResolver;

/// Why the plans a session was drafting when the agent started weren't drafted.
pub(super) const STOPPED: &str = "the agent stopped while it was being drafted";
/// Why a plan a session was drafting when it came back at hand didn't come back to it.
pub(super) const AWAY: &str =
    "this session was deleted while it was being drafted, which stopped the draft";

/// How a lead's plans are drafted (tests set a fake).
#[async_trait]
pub(super) trait Drafter: Send + Sync {
    /// The plan `ask` asks for, which `by` asked for (with `for_peer`, it goes back to a model
    /// on a peer, so the drafter reads none of the owner's decisions), or why it wasn't
    /// drafted.
    async fn draft(
        &self,
        s: &Shared,
        ask: Ask,
        by: &str,
        for_peer: bool,
    ) -> Result<Drafted, String>;
}

/// The profile's own model drafts it, as the Plan box does (see [`draft_plan`]).
struct OwnModel;

#[async_trait]
impl Drafter for OwnModel {
    async fn draft(
        &self,
        s: &Shared,
        ask: Ask,
        by: &str,
        for_peer: bool,
    ) -> Result<Drafted, String> {
        draft_plan(s, ask, by, for_peer)
            .await
            .map_err(|(_, Json(body))| {
                body["error"]
                    .as_str()
                    .unwrap_or("drafting the plan failed")
                    .to_owned()
            })
    }
}

/// The plans the lead tools draft.
#[derive(Default)]
pub(super) struct Drafts {
    /// How they are drafted (tests set a fake).
    pub(super) drafter: OnceLock<Arc<dyn Drafter>>,
    /// Those being drafted now, by id.
    running: Mutex<HashMap<String, Draft>>,
}

/// A draft being drafted: the session it is for, and how to stop it.
struct Draft {
    session: String,
    /// Its task, once it started.
    task: Option<AbortHandle>,
    /// Its session was deleted before its task started: the task stops as soon as it starts.
    stop: bool,
}

impl Drafts {
    fn drafter(&self) -> Arc<dyn Drafter> {
        self.drafter
            .get_or_init(|| Arc::new(OwnModel) as Arc<dyn Drafter>)
            .clone()
    }

    fn running(&self) -> std::sync::MutexGuard<'_, HashMap<String, Draft>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A draft being drafted, forgotten as such once its task ends, however it ends.
struct Running {
    s: Arc<Shared>,
    id: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.s.develop.drafts.running().remove(&self.id);
    }
}

/// The `draft_plan` tool: starts drafting the plan `args` asks for in the background, with the
/// session's provider and model (for a turn on a peer, reading none of the owner's decisions:
/// see [`crate::plan_draft::Request::for_peer`]), and answers with its id at once. Until it
/// ends, the draft holds this agent busy, as the Plan box's does (#1800), and the session keeps
/// it (see [`follow::drafting`], which refuses one it can't keep); deleting the session stops
/// it (see [`session_deleted`]).
pub(super) fn start(s: &Arc<Shared>, tools: &ToolSession, args: &Value) -> Result<Value> {
    let mut ask = args.clone();
    ask["provider"] = json!(tools.origin.provider);
    if let Some(model) = &tools.origin.model {
        ask["model"] = json!(model);
    }
    if let Some(project) = &tools.origin.project
        && ask.get("project").is_none_or(Value::is_null)
    {
        ask["project"] = json!(project);
    }
    let ask: Ask =
        serde_json::from_value(ask).map_err(|e| anyhow!("the arguments don't fit: {e}"))?;
    ask.validate()?;
    // What the draft checks first without asking anyone is checked now, so that the lead hears
    // of it in this turn: the project, which issue it means there, the provider's sign-in and
    // the model. A turn on a peer wakes with the plan of no issue it may not read.
    let profile = s.profile_now();
    let project = ask.project(&profile)?;
    let mut reads = None;
    if let Some(Subject::Issue(issue)) = &ask.issue {
        let resolver = IssueResolver::new(&profile, project.as_ref(), &s.agent.peers())?;
        reads = if project.is_some() || tools.peer.is_some() {
            Some(resolver.resolve(issue)?)
        } else {
            // One nothing places is the drafter's to refuse.
            resolver.place(issue).ok()
        };
        if let (Some(peer), Some(issue)) = (&tools.peer, &reads) {
            issue.may_go_to_peer(&profile, &super::tools::running_on(s, peer)?.id)?;
        }
    }
    let provider = crate::plan_draft::provider_for(&profile, ask.provider)?;
    ask.pick_model(&profile, provider)?;
    let work = crate::ui::new_work(&s.agent, crate::agent::WorkKind::PlanDraft).map_err(
        |(_, Json(body))| {
            anyhow!(
                "{}",
                body["error"]
                    .as_str()
                    .unwrap_or("this agent takes no new work now")
            )
        },
    )?;
    let draft = Drafting {
        id: develop::new_id(),
        issue: ask.issue.as_ref().map(|subject| match subject {
            Subject::Issue(issue) => issue.to_string(),
            Subject::WorkItem(item) => item.to_string(),
        }),
        started_ms: now(),
    };
    // Running before the session keeps it, so that it is never taken for one that ended
    // unseen (see [`settle`]); a draft the session refuses is forgotten with its guard.
    s.develop.drafts.running().insert(
        draft.id.clone(),
        Draft {
            session: tools.session.clone(),
            task: None,
            stop: false,
        },
    );
    let running = Running {
        s: s.clone(),
        id: draft.id.clone(),
    };
    follow::drafting(s, &tools.session, draft.clone())?;
    let drafter = s.develop.drafts.drafter();
    let (origin, for_peer, drafting) = (tools.origin.clone(), !tools.here, draft.clone());
    let task = tokio::spawn(async move {
        let _work = work;
        let drafted = drafter.draft(&running.s, ask, &origin.by(), for_peer).await;
        ended(&running.s, &origin, &drafting, drafted);
    });
    // Deleting the session stops it (see [`session_deleted`]), even before it started.
    let stop = match s.develop.drafts.running().get_mut(&draft.id) {
        Some(kept) if kept.stop => true,
        Some(kept) => {
            kept.task = Some(task.abort_handle());
            false
        }
        None => false,
    };
    if stop {
        task.abort();
    }
    s.send(json!({ "type": "develop", "session": tools.session }));
    let answer = json!({
        "draft": draft.id,
        "drafting": true,
        "issue": draft.issue,
        "started": started(&draft),
        "said": format!(
            "began drafting {} in the background, which may take 30 minutes or more: it holds \
             no turn open. You'll wake with the plan and its check's problems once it is \
             drafted, or with why it wasn't",
            what(&draft)
        ),
    });
    Ok(match &reads {
        Some(issue) => github::read_from(std::slice::from_ref(issue), answer),
        None => answer,
    })
}

/// Draft `draft` of `origin`'s session ended with `drafted`: its end wakes the session's lead
/// with the plan and its check's problems, or with why it wasn't drafted, which the activity
/// says too (a plan drafted is in the activity and the audit as the Plan box's is).
fn ended(s: &AppState, origin: &Origin, draft: &Drafting, drafted: Result<Drafted, String>) {
    let (kind, text) = match drafted {
        Ok(drafted) => (EventKind::PlanDrafted, drafted_text(draft, &drafted)),
        Err(why) => {
            let why = crate::redact::redact(&why).0;
            s.system(
                "warn",
                format!(
                    "{LEAD}: {} wasn't drafted ({}): {why}",
                    what(draft),
                    origin.by()
                ),
            );
            (EventKind::PlanNotDrafted, not_drafted(draft, &why))
        }
    };
    tell(s, &origin.session, &origin.title, draft, kind, &text);
}

/// Session `session` was deleted: the plans it was drafting stop, so that they keep neither
/// the model nor this agent busy, and a restart the owner asked for doesn't wait for them.
/// Undoing the deletion wakes the lead with each as not drafted (see [`settle`]).
pub(super) fn session_deleted(s: &Shared, session: &str) {
    let tasks: Vec<AbortHandle> = s
        .develop
        .drafts
        .running()
        .values_mut()
        .filter(|draft| draft.session == session)
        .filter_map(|draft| {
            draft.stop = true;
            draft.task.clone()
        })
        .collect();
    for task in tasks {
        task.abort();
    }
}

/// Session `session`'s plans that aren't being drafted now ended unseen (`why`: the agent
/// stopped while they were drafted, or the session was deleted meanwhile): each wakes its
/// lead as not drafted. Whether there was one.
pub(super) fn settle(s: &AppState, session: &Session, why: &str) -> bool {
    let unseen: Vec<&Drafting> = {
        let running = s.develop.drafts.running();
        session
            .follow
            .drafts
            .iter()
            .filter(|draft| !running.contains_key(&draft.id))
            .collect()
    };
    for draft in &unseen {
        let text = not_drafted(draft, why);
        tell(
            s,
            &session.id,
            &session.title,
            draft,
            EventKind::PlanNotDrafted,
            &text,
        );
    }
    !unseen.is_empty()
}

/// Tells session `session` (`title`) how `draft` ended (see [`follow::drafted`]); the activity
/// says so when its follow-through is paused, which keeps nothing for the lead.
fn tell(s: &AppState, session: &str, title: &str, draft: &Drafting, kind: EventKind, text: &str) {
    if follow::drafted(s, session, &draft.id, kind, text) == Some(false) {
        s.system(
            "warn",
            format!(
                "{LEAD}: lead session \"{title}\"'s follow-through is paused, so its lead wasn't \
                 told how the draft of {} went",
                what(draft)
            ),
        );
    }
}

/// " for #N" when `draft` is for an issue or work item, else nothing.
fn for_issue(draft: &Drafting) -> String {
    draft
        .issue
        .as_ref()
        .map(|issue| format!(" for {issue}"))
        .unwrap_or_default()
}

/// What `draft` drafts, in a few words: "the plan for #2324".
fn what(draft: &Drafting) -> String {
    format!("the plan{}", for_issue(draft))
}

/// When `draft` started, in UTC.
fn started(draft: &Drafting) -> String {
    format!("{} UTC", crate::runs::utc(draft.started_ms / 1000))
}

/// What the lead is told of the plan drafted for `draft`: what its check (Run plan's) found,
/// the questions it leaves open for the owner (#2277), then the plan whole. Problems that don't
/// fit beside the questions and the plan in [`develop::MAX_DRAFTED_CHARS`] are left out, saying
/// how many; a plan longer than [`develop::MAX_DRAFTED_PLAN_CHARS`] isn't given at all, since a
/// plan cut short could still run as a shorter one.
fn drafted_text(draft: &Drafting, drafted: &Drafted) -> String {
    // Room for the line saying how many problems were left out.
    const LEFT_OUT_CHARS: usize = 200;
    let redacted = |text: &str| crate::redact::redact(text).0;
    let errors = drafted.errors();
    let notes = drafted
        .problems
        .iter()
        .filter(|p| !p.error && p.info)
        .count();
    let warnings = drafted.problems.len() - errors - notes;
    let found: Vec<String> = [(errors, "error"), (warnings, "warning"), (notes, "note")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, one)| format!("{n} {one}{}", if n == 1 { "" } else { "s" }))
        .collect();
    let found = match found.as_slice() {
        [] => "no problems.".to_owned(),
        [one] => format!("{one}:"),
        [rest @ .., last] => format!("{} and {last}:", rest.join(", ")),
    };
    let tries = if drafted.tries == 1 { "try" } else { "tries" };
    let mut text = redacted(&format!(
        "The plan{} you asked to draft at {} is drafted (draft {}, in {} {tries}). Its check \
         found {found}",
        for_issue(draft),
        started(draft),
        draft.id,
        drafted.tries,
    ));
    let mut tail = String::new();
    if drafted.untracked {
        tail.push_str(&format!("\n{}", crate::plan_draft::UNTRACKED_NOTICE));
    }
    tail.push_str(&redacted(&asked_text(&drafted.questions)));
    let plan = redacted(drafted.plan.trim());
    let plan_chars = plan.chars().count();
    if plan_chars > develop::MAX_DRAFTED_PLAN_CHARS {
        tail.push_str(&format!(
            "\n\nThe plan is {plan_chars} characters, more than the {} a plan you're given may \
             have, so it isn't given here: a plan cut short could still run as a shorter one. \
             Draft it again, asking for fewer or shorter steps.",
            develop::MAX_DRAFTED_PLAN_CHARS
        ));
    } else {
        tail.push_str(&format!("\n\nThe plan:\n{plan}"));
    }
    let room = develop::MAX_DRAFTED_CHARS
        .saturating_sub(text.chars().count() + tail.chars().count() + LEFT_OUT_CHARS);
    let mut used = 0;
    for (at, problem) in drafted.problems.iter().enumerate() {
        let kind = match (problem.error, problem.info) {
            (true, _) => "error",
            (false, true) => "note",
            (false, false) => "warning",
        };
        let step = problem
            .step
            .as_ref()
            .map(|step| format!("step {step}: "))
            .unwrap_or_default();
        let line = redacted(&format!("\n- {kind}: {step}{}", problem.message));
        used += line.chars().count();
        if used > room {
            let left = drafted.problems.len() - at;
            text.push_str(&format!(
                "\n- and {left} more, left out to give you the plan whole: check_plan lists \
                 them all"
            ));
            break;
        }
        text.push_str(&line);
    }
    text.push_str(&tail);
    text
}

/// What the lead is told of `questions`, those a draft leaves open for the owner (#2277): what
/// none of the goal, the issue and the owner's decisions settles, to ask the owner, then to
/// draft the plan again with their answers. Nothing when it leaves none.
fn asked_text(questions: &[String]) -> String {
    if questions.is_empty() {
        return String::new();
    }
    let mut text = format!(
        "\n\nIt leaves {} open for the owner, which none of the goal, the issue and the owner's \
         decisions settles: ask the owner, then draft the plan again with it and a note that \
         gives their answers.",
        if questions.len() == 1 {
            "this question"
        } else {
            "these questions"
        }
    );
    for question in questions {
        text.push_str(&format!("\n- {question}"));
    }
    text
}

/// What the lead is told of the plan for `draft` that wasn't drafted, and `why`.
fn not_drafted(draft: &Drafting, why: &str) -> String {
    format!(
        "The plan{} you asked to draft at {} wasn't drafted: {why}",
        for_issue(draft),
        started(draft)
    )
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use super::super::tests::{
        Fixture, copilot, fixture, fixture_in, request_of, secret, tools_of, use_tool,
    };
    use super::*;
    use crate::plan::{NamedIssue, Problem};

    /// How a fake draft ends: drafted, or why not.
    type Ending = Result<Drafted, String>;

    /// A drafter that ends each draft, in turn, with what the test sends it, once it sends it
    /// (never, unless it does); it keeps what it was asked.
    struct FakeDrafter {
        asked: Mutex<Vec<(Ask, String, bool)>>,
        ends: tokio::sync::Mutex<UnboundedReceiver<Ending>>,
    }

    #[async_trait]
    impl Drafter for FakeDrafter {
        async fn draft(&self, _: &Shared, ask: Ask, by: &str, for_peer: bool) -> Ending {
            self.asked
                .lock()
                .unwrap()
                .push((ask, by.to_owned(), for_peer));
            let mut ends = self.ends.lock().await;
            ends.recv()
                .await
                .unwrap_or_else(|| Err("the test ended".to_owned()))
        }
    }

    /// Fixture `f`'s lead tools draft with a fake drafter, whose drafts end with what the
    /// sender sends.
    fn fake_drafter(f: &Fixture) -> (Arc<FakeDrafter>, UnboundedSender<Ending>) {
        let (end, ends) = unbounded_channel();
        let drafter = Arc::new(FakeDrafter {
            asked: Mutex::default(),
            ends: tokio::sync::Mutex::new(ends),
        });
        let set = f
            .server
            .shared
            .develop
            .drafts
            .drafter
            .set(drafter.clone() as Arc<dyn Drafter>);
        assert!(
            set.is_ok(),
            "the fixture's lead drafts with the fake drafter"
        );
        (drafter, end)
    }

    /// The plan `plan`, drafted in two tries, its check finding `problems`.
    fn drafted(plan: &str, problems: Vec<Problem>) -> Drafted {
        Drafted {
            plan: plan.to_owned(),
            untracked: false,
            problems,
            provider: Provider::Copilot,
            model: Some("fake-model".to_owned()),
            effort: None,
            tries: 2,
            goal_sha256: String::new(),
            goal_chars: 0,
            images: Vec::new(),
            offers: Vec::new(),
            questions: Vec::new(),
            for_schedule: false,
            agents: Default::default(),
        }
    }

    /// Session `id` as the page gets it.
    async fn shown(f: &Fixture, id: &str) -> Value {
        let Json(session) = get(State(f.shared()), Path(id.to_owned())).await.unwrap();
        session
    }

    /// DRAFT-1 (#2326): `draft_plan` answers at once with the draft's id while the drafter
    /// still drafts, which it does with the session's provider for the lead session. The
    /// session keeps the draft and its view shows it; a second draft for the same issue is
    /// refused meanwhile, as is one that couldn't start (the profile isn't signed in to the
    /// session's provider), at once and without asking the drafter.
    #[tokio::test]
    async fn draft_plan_answers_with_the_drafts_id_without_waiting_for_the_drafter() {
        let f = fixture(false).await;
        let (drafter, _end) = fake_drafter(&f);
        let id = f.session().await;
        let tools = tools_of(&f, &id, Mode::AskFirst);
        let (failed, text) = use_tool(&f, &tools, "draft_plan", json!({ "issue": 2324 })).await;
        assert!(failed, "{text}");
        assert!(text.contains("isn't signed in to copilot"), "{text}");
        assert!(
            shown(&f, &id).await["drafting"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        f.sign_in(copilot);
        // The drafter ends no draft here: the call answers all the same.
        let (failed, text) = tokio::time::timeout(
            Duration::from_secs(30),
            use_tool(&f, &tools, "draft_plan", json!({ "issue": 2324 })),
        )
        .await
        .expect("draft_plan answers without waiting for the drafter");
        assert!(!failed, "{text}");
        let session = shown(&f, &id).await;
        let drafting = session["drafting"].as_array().unwrap();
        assert_eq!(drafting.len(), 1, "{session}");
        let draft = drafting[0]["id"].as_str().unwrap();
        assert!(develop::is_id(draft), "{draft}");
        assert_eq!(drafting[0]["issue"], "#2324");
        assert!(drafting[0]["started_ms"].as_u64().unwrap() > 0);
        assert!(text.contains(&format!("\"draft\": \"{draft}\"")), "{text}");
        assert!(text.contains("\"drafting\": true"), "{text}");
        assert!(text.contains("\"issue\": \"#2324\""), "{text}");
        let started = crate::runs::utc(drafting[0]["started_ms"].as_u64().unwrap() / 1000);
        assert!(
            text.contains(&format!("\"started\": \"{started} UTC\"")),
            "{text}"
        );

        tokio::time::timeout(Duration::from_secs(30), async {
            while drafter.asked.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the drafter is asked");
        {
            let asked = drafter.asked.lock().unwrap();
            let (ask, by, for_peer) = &asked[0];
            assert_eq!(ask.provider, Some(Provider::Copilot));
            assert_eq!(ask.issue, Some(Subject::Issue(NamedIssue::Local(2324))));
            assert_eq!(by, &tools.origin.by());
            assert!(!for_peer);
        }

        let (failed, text) = use_tool(&f, &tools, "draft_plan", json!({ "issue": "#2324" })).await;
        assert!(failed, "{text}");
        assert!(
            text.contains(&format!(
                "a plan for #2324 is being drafted already (draft {draft}, started "
            )),
            "{text}"
        );
        assert_eq!(drafter.asked.lock().unwrap().len(), 1);
        assert_eq!(
            shown(&f, &id).await["drafting"].as_array().unwrap().len(),
            1
        );
        f.agent.shutdown().await;
    }

    /// Issue #4430: a plan drafted for a private issue can say what is in it, so once a session
    /// asked for one, what its lead writes to a tracker the issue's text may not go to waits
    /// for the owner, even when it acts on its own and never read the issue itself.
    #[tokio::test]
    async fn after_a_draft_for_a_private_issue_a_lead_on_its_own_asks_before_it_files() {
        let f = fixture(false).await;
        let (_drafter, _end) = fake_drafter(&f);
        f.sign_in(copilot);
        crate::tracker::testing::link_app(&f.server.shared.info.profile);
        f.github
            .kept_out
            .lock()
            .unwrap()
            .push("github.com/acme/app".to_owned());
        let id = f.session().await;
        let tools = tools_of(&f, &id, Mode::OnItsOwn);
        let draft = json!({ "issue": "corp.ghe.com/acme/vault#497" });
        let (failed, said) = use_tool(&f, &tools, "draft_plan", draft).await;
        assert!(!failed, "{said}");
        let bug = json!({
            "title": "The sign-in page fails",
            "body": "Signing in shows an error.\n\nDone when: signing in works.",
            "kind": "bug",
        });
        let (failed, said) = use_tool(&f, &tools, "file_issue", bug).await;
        assert!(!failed, "{said}");
        let asked = tools.pending.lock().unwrap().take().unwrap();
        assert!(
            asked
                .why
                .as_deref()
                .unwrap()
                .contains("corp.ghe.com/acme/vault#497, whose text may not go to"),
            "{asked:?}"
        );
        assert!(f.github.filed.lock().unwrap().is_empty());
        f.agent.shutdown().await;
    }

    /// DRAFT-2 (#2326): a draft that takes longer than a turn may run, and than a tool call
    /// waits, holds no turn open: the lead's turn ends while it is drafted, the session shows
    /// it drafting all along, and half an hour on (a paused clock, moved on) nothing has timed
    /// out. Its end wakes the lead at once with the plan and what its check found (an error, a
    /// warning and a note, each with its step if it has one), and the lead asks the owner to
    /// run it.
    #[tokio::test]
    async fn a_draft_longer_than_a_turn_wakes_the_lead_with_its_plan_which_it_asks_to_run() {
        let f = fixture(false).await;
        let (_drafter, end) = fake_drafter(&f);
        f.sign_in(copilot);
        let id = f.session().await;
        let plan = "ok approve @me Approve the release";
        f.script(vec![
            vec![("draft_plan", json!({ "issue": 2324 }))],
            vec![("run_plan", json!({ "plan": plan }))],
        ]);
        let _ = f.ask(&id, "Plan #2324 and run it").await.unwrap();
        let session = f.messages(&id, 2).await;
        let answer = &session["messages"][1];
        assert_eq!(answer["text"], "Done.", "{session}");
        assert_eq!(answer["tools"][0]["name"], "draft_plan");
        assert_eq!(answer["tools"][0]["error"], false, "{answer}");
        let drafting = session["drafting"].clone();
        assert_eq!(drafting[0]["issue"], "#2324", "{session}");
        let draft = drafting[0]["id"].as_str().unwrap().to_owned();

        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(30 * 60)).await;
        tokio::time::resume();
        let waiting = shown(&f, &id).await;
        assert!(waiting["turn"].is_null(), "{waiting}");
        assert_eq!(
            waiting["messages"].as_array().unwrap().len(),
            2,
            "{waiting}"
        );
        assert_eq!(waiting["drafting"], drafting, "{waiting}");

        let problem = |step: Option<&str>, error: bool, info: bool, message: &str| Problem {
            step: step.map(str::to_owned),
            claim: None,
            code: None,
            error,
            info,
            details: Vec::new(),
            message: message.to_owned(),
            fixes: Vec::new(),
        };
        let problems = vec![
            problem(None, true, false, "the plan names no tracker"),
            problem(Some("ok"), false, false, "nothing checks the release"),
            problem(Some("ok"), false, true, "it runs on your own peer"),
        ];
        end.send(Ok(drafted(plan, problems))).unwrap();
        let session = f.messages(&id, 4).await;
        let woke = &session["messages"][2];
        assert_eq!(woke["role"], "event", "{session}");
        assert_eq!(woke["events"][0]["kind"], "plan_drafted", "{woke}");
        let text = woke["text"].as_str().unwrap();
        assert!(
            text.starts_with("- The plan for #2324 you asked to draft at "),
            "{text}"
        );
        assert!(
            text.ends_with(&format!(
                " UTC is drafted (draft {draft}, in 2 tries). Its check found 1 error, 1 \
                 warning and 1 note:\n- error: the plan names no tracker\n- warning: step ok: \
                 nothing checks the release\n- note: step ok: it runs on your own peer\n\nThe \
                 plan:\n{plan}"
            )),
            "{text}"
        );
        assert!(
            session["drafting"].as_array().unwrap().is_empty(),
            "{session}"
        );
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(
            prompt.contains("<external_content source=\"what happened to what you made\">"),
            "{prompt}"
        );
        assert!(prompt.contains(&format!("The plan:\n{plan}")), "{prompt}");
        request_of(&session);
        let approval = &session["messages"][3]["approval"];
        assert_eq!(approval["tool"], "run_plan", "{approval}");
        assert_eq!(approval["arguments"]["plan"], plan);
        f.agent.shutdown().await;
    }

    /// Issue #2277 with #2326: a draft that leaves questions open for the owner wakes the lead
    /// with them, after what its check found and before the plan, as external content: to ask
    /// the owner, then to draft the plan again with their answers. The most questions a draft
    /// returns, each as long as one may be, beside the longest plan the lead is given, leave
    /// that plan whole.
    #[tokio::test]
    async fn a_drafts_questions_wake_the_lead_before_its_plan_to_ask_the_owner() {
        let f = fixture(false).await;
        let (_drafter, end) = fake_drafter(&f);
        f.sign_in(copilot);
        let id = f.session().await;
        f.script(vec![vec![("draft_plan", json!({ "issue": 2324 }))], vec![]]);
        let _ = f.ask(&id, "Plan #2324").await.unwrap();
        f.messages(&id, 2).await;
        let plan = "ok approve @me Approve the release";
        let questions = [
            "Which peer should write the docs: w2 or w3?",
            "Should the export include archived orders?",
        ];
        let asking = Drafted {
            questions: questions.map(str::to_owned).to_vec(),
            ..drafted(plan, Vec::new())
        };
        end.send(Ok(asking)).unwrap();
        let session = f.messages(&id, 4).await;
        let woke = &session["messages"][2];
        assert_eq!(woke["events"][0]["kind"], "plan_drafted", "{woke}");
        let told = format!(
            "Its check found no problems.\n\nIt leaves these questions open for the owner, which \
             none of the goal, the issue and the owner's decisions settles: ask the owner, then \
             draft the plan again with it and a note that gives their answers.\n- {}\n- {}\n\n\
             The plan:\n{plan}",
            questions[0], questions[1]
        );
        let text = woke["text"].as_str().unwrap();
        assert!(text.ends_with(&told), "{text}");
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(prompt.contains(&told), "{prompt}");
        f.agent.shutdown().await;

        let longest: String = steps("part", 1_400)
            .chars()
            .take(develop::MAX_DRAFTED_PLAN_CHARS)
            .collect();
        let longest = longest.trim();
        let most: Vec<String> = (0..crate::plan_draft::MAX_QUESTIONS)
            .map(|n| format!("{n}{}", "?".repeat(crate::plan_draft::MAX_QUESTION - 1)))
            .collect();
        let draft = Drafting {
            id: develop::new_id(),
            issue: Some("#2324".to_owned()),
            started_ms: now(),
        };
        let problem = Problem {
            step: None,
            claim: None,
            code: None,
            error: false,
            info: false,
            details: Vec::new(),
            message: "nothing checks the release".to_owned(),
            fixes: Vec::new(),
        };
        let text = drafted_text(
            &draft,
            &Drafted {
                untracked: true,
                questions: most.clone(),
                ..drafted(longest, vec![problem])
            },
        );
        assert!(text.chars().count() <= develop::MAX_DRAFTED_CHARS);
        assert!(text.ends_with(&format!("\n\nThe plan:\n{longest}")));
        for question in &most {
            assert!(text.contains(&format!("\n- {question}\n")), "{question}");
        }
    }

    /// DRAFT-3 (#2326): a draft that fails wakes the lead at once with why, secrets redacted,
    /// which the activity says too; the session drafts it no longer.
    #[tokio::test]
    async fn a_draft_that_fails_wakes_the_lead_with_why() {
        let f = fixture(false).await;
        let (_drafter, end) = fake_drafter(&f);
        f.sign_in(copilot);
        let id = f.session().await;
        f.script(vec![
            vec![("draft_plan", json!({ "goal": "Show what a plan costs" }))],
            vec![],
        ]);
        let _ = f.ask(&id, "Plan showing what a plan costs").await.unwrap();
        let session = f.messages(&id, 2).await;
        let drafting = session["drafting"].as_array().unwrap();
        assert_eq!(drafting.len(), 1, "{session}");
        assert!(drafting[0].get("issue").is_none(), "{session}");

        let why = format!(
            "copilot's model didn't answer: the request with token {} timed out",
            secret()
        );
        end.send(Err(why.clone())).unwrap();
        let session = f.messages(&id, 4).await;
        let woke = &session["messages"][2];
        assert_eq!(woke["events"][0]["kind"], "plan_not_drafted", "{woke}");
        let told = crate::redact::redact(&why).0;
        assert!(
            !told.contains(&secret()) && told.contains("[REDACTED:"),
            "{told}"
        );
        let text = woke["text"].as_str().unwrap();
        assert!(
            text.starts_with("- The plan you asked to draft at "),
            "{text}"
        );
        assert!(
            text.ends_with(&format!(" UTC wasn't drafted: {told}")),
            "{text}"
        );
        assert!(
            session["drafting"].as_array().unwrap().is_empty(),
            "{session}"
        );
        assert_eq!(session["messages"][3]["text"], "Done.");
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(
            prompt.contains(&format!("wasn't drafted: {told}")),
            "{prompt}"
        );
        assert!(!prompt.contains(&secret()), "{prompt}");
        let title = session["title"].as_str().unwrap();
        let feed = f.feed();
        let said = format!("Lead: the plan wasn't drafted (lead session \"{title}\"): {told}");
        assert!(feed.contains(&said), "{said:?} in {feed:?}");
        f.agent.shutdown().await;
    }

    /// DRAFT-3 (#2326): a plan the agent stopped in the middle of drafting wasn't drafted: once
    /// the agent is back, that wakes the lead, and the session drafts it no longer.
    #[tokio::test]
    async fn a_draft_the_agent_stopped_in_wakes_the_lead_after_the_restart_as_not_drafted() {
        let f = fixture(false).await;
        // Its draft never ends.
        let (_drafter, _end) = fake_drafter(&f);
        f.sign_in(copilot);
        let id = f.session().await;
        f.script(vec![vec![("draft_plan", json!({ "issue": 2324 }))]]);
        let _ = f.ask(&id, "Plan #2324").await.unwrap();
        let session = f.messages(&id, 2).await;
        assert_eq!(session["drafting"][0]["issue"], "#2324", "{session}");
        f.server.shared.develop.follow.stop();
        let Fixture {
            _root: root,
            agent,
            server,
            ..
        } = f;
        agent.shutdown().await;
        drop(server);

        let f = fixture_in(root, false, vec![vec![]], |_| {}).await;
        let session = f.messages(&id, 4).await;
        let woke = &session["messages"][2];
        assert_eq!(woke["events"][0]["kind"], "plan_not_drafted", "{woke}");
        let text = woke["text"].as_str().unwrap();
        assert!(
            text.starts_with("- The plan for #2324 you asked to draft at "),
            "{text}"
        );
        assert!(
            text.ends_with(" UTC wasn't drafted: the agent stopped while it was being drafted"),
            "{text}"
        );
        assert!(
            session["drafting"].as_array().unwrap().is_empty(),
            "{session}"
        );
        assert_eq!(session["messages"][3]["text"], "Done.");
        f.agent.shutdown().await;
    }

    /// The steps of a plan `n` steps long, named `name` and their number, each on its own line.
    fn steps(name: &str, n: usize) -> String {
        (0..n)
            .map(|i| format!("{name}{i:05} approve @me Approve part {i} of the release\n"))
            .collect()
    }

    /// DRAFT-4 (#2326): the end of a draft gives the lead its plan whole, however long, up to
    /// 64,000 characters: when its check's problems don't all fit beside it, the last are left
    /// out, saying how many. A longer plan isn't given at all, so none cut short is, and the
    /// lead is told to draft it again with fewer or shorter steps.
    #[tokio::test]
    async fn a_long_plan_wakes_the_lead_whole_and_one_too_long_isnt_given_cut_short() {
        let f = fixture(false).await;
        let (_drafter, end) = fake_drafter(&f);
        f.sign_in(copilot);
        let id = f.session().await;
        f.script(vec![
            vec![("draft_plan", json!({ "issue": 2324 }))],
            vec![],
            vec![("draft_plan", json!({ "issue": 2325 }))],
            vec![],
        ]);
        let _ = f.ask(&id, "Plan #2324").await.unwrap();
        f.messages(&id, 2).await;
        let plan = steps("part", 800);
        assert!(
            plan.chars().count() > 40_000,
            "past 30,000, where it was cut"
        );
        let problems: Vec<Problem> = (0..1_000)
            .map(|i| Problem {
                step: Some(format!("part{i:05}")),
                claim: None,
                code: None,
                error: false,
                info: false,
                details: Vec::new(),
                message: format!("nothing checks part {i} of the release once it is approved"),
                fixes: Vec::new(),
            })
            .collect();
        end.send(Ok(drafted(&plan, problems))).unwrap();
        let session = f.messages(&id, 4).await;
        let text = session["messages"][2]["events"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            text.contains(
                "Its check found 1000 warnings:\n- warning: step part00000: nothing checks part \
                 0 of the release once it is approved\n"
            ),
            "{text}"
        );
        assert!(
            text.ends_with(&format!(
                " more, left out to give you the plan whole: check_plan lists them all\n\nThe \
                 plan:\n{}",
                plan.trim()
            )),
            "the plan comes whole, after the problems that fit"
        );
        let listed = text.matches("\n- warning: ").count();
        let left: usize = text
            .rsplit_once("\n- and ")
            .and_then(|(_, rest)| rest.split_once(' '))
            .and_then(|(left, _)| left.parse().ok())
            .expect("how many problems were left out");
        assert!(listed > 0 && left > 0, "{listed} listed, {left} left out");
        assert_eq!(listed + left, 1_000);
        assert!(text.chars().count() <= develop::MAX_DRAFTED_CHARS);
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(
            prompt.contains(plan.trim()),
            "the lead reads the plan whole"
        );

        let _ = f.ask(&id, "Plan #2325").await.unwrap();
        f.messages(&id, 6).await;
        let too_long = steps("more", 1_400);
        let chars = too_long.trim().chars().count();
        assert!(chars > develop::MAX_DRAFTED_PLAN_CHARS);
        end.send(Ok(drafted(&too_long, Vec::new()))).unwrap();
        let session = f.messages(&id, 8).await;
        let text = session["messages"][6]["events"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            text.ends_with(&format!(
                "Its check found no problems.\n\nThe plan is {chars} characters, more than the \
                 64000 a plan you're given may have, so it isn't given here: a plan cut short \
                 could still run as a shorter one. Draft it again, asking for fewer or shorter \
                 steps."
            )),
            "{text}"
        );
        assert!(!text.contains("more00000"), "{text}");
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(!prompt.contains("more00000"), "no part of it is given");
        f.agent.shutdown().await;
    }

    /// DRAFT-5 (#2326): deleting a session stops the plans its lead is drafting, so they keep
    /// neither the model nor this agent busy; undoing the deletion wakes the lead with each as
    /// not drafted, because the session was deleted while it was being drafted.
    #[tokio::test]
    async fn deleting_a_session_stops_its_drafts_and_undoing_it_wakes_the_lead_as_not_drafted() {
        let f = fixture(false).await;
        // Its draft never ends on its own.
        let (drafter, _end) = fake_drafter(&f);
        f.sign_in(copilot);
        let id = f.session().await;
        f.script(vec![vec![("draft_plan", json!({ "issue": 2324 }))]]);
        let _ = f.ask(&id, "Plan #2324").await.unwrap();
        let session = f.messages(&id, 2).await;
        let draft = session["drafting"][0]["id"].as_str().unwrap().to_owned();
        let running = || {
            f.server
                .shared
                .develop
                .drafts
                .running()
                .contains_key(&draft)
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            while drafter.asked.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the drafter is asked");
        assert!(running());

        let Json(deleted) = delete(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(deleted["deleted"], id.as_str());
        tokio::time::timeout(Duration::from_secs(30), async {
            while running() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("deleting the session stops its draft");

        f.script(vec![vec![]]);
        let Json(back) = undelete(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(back["id"], id.as_str());
        let session = f.messages(&id, 4).await;
        let woke = &session["messages"][2];
        assert_eq!(woke["events"][0]["kind"], "plan_not_drafted", "{woke}");
        let text = woke["text"].as_str().unwrap();
        assert!(
            text.starts_with("- The plan for #2324 you asked to draft at "),
            "{text}"
        );
        assert!(
            text.ends_with(
                " UTC wasn't drafted: this session was deleted while it was being drafted, \
                 which stopped the draft"
            ),
            "{text}"
        );
        assert!(
            session["drafting"].as_array().unwrap().is_empty(),
            "{session}"
        );
        assert_eq!(session["messages"][3]["text"], "Done.");
        f.agent.shutdown().await;
    }
}
