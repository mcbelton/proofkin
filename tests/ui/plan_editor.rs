// The tests of writing a plan: the plan editor and its Builder, designer and text view, the check
// of a plan, and drafting one with a model.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Issue #2034: the plan check's overlaps only in shared docs, folded into one info note at the
/// end, show in its check list as an info line after the warnings, collapsed until opened, and
/// a check with only info notes says the plan is ready to run; an overlap warning's files fold
/// under it, collapsed, as Shared files (#2739); a wait's text, which names the
/// files that make the plan wait, is what its card says and its wait: line's tooltip
/// (tests/plan_check_notes.test.cjs, run in node).
#[test]
fn the_check_list_folds_shared_doc_overlaps_into_an_info_line_and_waits_name_their_files() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_check_notes.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan check notes tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2269: before a plan starts, the plan check shows under it, after what it found, the
/// plan's premium requests in all, then each model step's model, reasoning effort and premium
/// requests, as the check says them; so do the Develop screen's plan request and the first
/// stage's plan of New from an idea, and a plan without model steps shows none
/// (tests/plan_estimate.test.cjs, run in node).
#[test]
fn the_plan_check_shows_each_model_steps_model_effort_and_premium_requests_and_the_total() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_estimate.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan estimate tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #3048: the plan check shows each model step's recommended factory agent on its step,
/// with why it suits the step and what it needs; Accept writes agent=name@version, Change
/// agent… writes another agent that suits it, Decline writes nothing, and a refusal shows in the
/// agent's words and keeps the plan. A step nothing suits shows nothing, and a step with its own
/// agent= gets no actions but shows the release it runs or why that release is unavailable, in
/// the composer, the plan editor's builder and New from an idea's preview
/// (tests/plan_agents.test.cjs, run in node).
#[test]
fn plan_steps_offer_factory_agents_to_accept_change_or_decline_and_show_their_releases() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_agents.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan agents tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the cases for the questions a plan's draft leaves open
/// (tests/plan_draft_questions.test.cjs, #2277) in node: Plan › Draft with a model…'s Describe
/// view from ui/index.html, with app.js's own functions (tests/app-loader.cjs), on the small
/// fake page of tests/fake-page.cjs.
fn plan_draft_questions_case(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/plan_draft_questions.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan draft's questions' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), format!("ok: {section}"));
}

/// Issue #2277: Plan › Draft with a model… shows the questions POST /api/plans/draft answers
/// beside the drafted plan, in Describe above What should change?, each with a field for its
/// answer, the first one focused. Draft plan sends the plan with what the owner answered (each
/// with its question as the draft asked it) and any note, asking nothing before the plan
/// changes, and the questions the redraft leaves open show again. What was answered stays
/// through a refusal; another plan, or none, drops them. Every draft sends the session's earlier
/// answers again (#2728).
#[test]
fn plan_draft_shows_the_drafts_questions_and_sends_the_answers_with_the_redraft() {
    plan_draft_questions_case("questions");
}

/// Issue #2728: Plan › Draft with a model… keeps every question and answer of one drafting
/// session. After two rounds of questions, the second redraft carries every answer: those on
/// show in `answers`, the earlier ones in `earlier_answers`, oldest first, which Describe shows
/// folded under "Your earlier answers (N)", a question asked again once with its latest answer.
/// Closing the plan editor ends the session: opened again, the next redraft carries no earlier
/// answers, and no answer was ever written to the browser's storage or cookies. The problem for
/// a `// decision:` line a redraft dropped, in the session or after the editor opens again,
/// shows in the editor's check, before Run plan, until the plan has the line again.
#[test]
fn plan_draft_sends_every_answer_of_the_session_and_forgets_them_when_the_editor_closes() {
    plan_draft_questions_case("session");
}

/// Issue #2277: a draft that asks nothing, or an agent that answers no questions list, leaves
/// Plan › Draft with a model… as it was: no questions and no answers in the next request, the
/// plan shown in the view it is edited in, and Replace the plan in the editor? asked before a
/// draft without a note replaces it.
#[test]
fn plan_draft_with_no_questions_works_as_before() {
    plan_draft_questions_case("none");
}

/// Issue #2894: in Plan › Draft with a model…, a clear break starts a new drafting session:
/// another issue named, or the issue field cleared, the goal emptied before a new one is
/// typed, or Start over. The next Draft plan sends no `earlier_answers` and none of the answers
/// on show, and Describe says so ("Your answers to the draft for #1 aren't sent with this
/// one", or "… the earlier draft …" with no issue) until that draft finishes. Changing the
/// goal's words, or an issue field naming no issue, keeps the earlier answers; a break while a
/// draft runs leaves the answers to the questions it comes back with unsent.
#[test]
fn plan_draft_starts_a_new_session_when_the_issue_changes_the_goal_is_emptied_or_on_start_over() {
    plan_draft_questions_case("restart");
}

/// Issue #2894: drafted from Board items for #3, with an older draft kept in the browser naming
/// #2812, Discard changes puts Describe and the kept draft back to the editor as it opened, #3
/// named, and the editor opens again on #3, never on #2812.
#[test]
fn plan_draft_discard_after_a_board_item_draft_keeps_its_issue_not_an_older_kept_one() {
    plan_draft_questions_case("discard");
}

/// Issue #2459: the plan editor's Run plan starts the plan with the message box in Chat (new),
/// as it is after a page reload, or in Run task: it puts the box in Plan, then sends the plan.
/// A plan it can't run now (none, or the box still sending) keeps the editor open, saying why,
/// and sends nothing. Issue #2671: while it starts, Run plan is disabled and says so; started,
/// the editor's page closes and Tasks shows the plan's card.
#[test]
fn run_plan_in_the_plan_editor_starts_the_plan_when_the_composer_is_in_chat_mode() {
    plan_draft_questions_case("run");
}

/// Runs one section of the cases for the plan editor's page (tests/plan_editor_page.test.cjs,
/// #2671) in node.
fn plan_editor_page_case(section: &str) {
    plan_editor_case("tests/plan_editor_page.test.cjs", section);
}

/// Runs one section of the cases for the plan editor's keeping of unsaved work
/// (tests/plan_keep.test.cjs, #2671) in node.
fn plan_keep_case(section: &str) {
    plan_editor_case("tests/plan_keep.test.cjs", section);
}

#[test]
fn plan_mode_keeps_the_current_checks_problems_underlines_and_note() {
    plan_editor_case("tests/plan_check.test.cjs", "composer");
}

#[test]
fn the_plan_editors_text_view_keeps_the_current_checks_problems_underlines_and_note() {
    plan_editor_case("tests/plan_check.test.cjs", "text");
}

#[test]
fn the_plan_builder_keeps_the_current_checks_summary_and_card_fixes() {
    plan_editor_case("tests/plan_check.test.cjs", "builder");
}

#[test]
fn run_plan_uses_its_own_check_even_when_a_preview_answers_first() {
    plan_editor_case("tests/plan_check.test.cjs", "run");
}

/// Issue #2671: the plan editor's page has an address for each of its views
/// (#plan/edit/builder, text, describe and graph), and #plan/edit alone opens it on the view
/// used last; the Tasks pane's find and filters leave its addresses alone.
#[test]
fn the_plan_editor_page_has_an_address_for_each_view() {
    plan_editor_page_case("routes");
}

/// Issue #2671: Open editor, Draft with a model… and the page's address alone (a link, a
/// bookmark, a reload) open the plan editor as a page in place of the conversation, on its own
/// address after the main page's in the history, saying what it edits, its heading focused, with
/// the controls it had as a dialog.
#[test]
fn every_way_into_the_plan_editor_opens_its_page_with_the_heading_focused() {
    plan_editor_page_case("ways");
}

/// Issue #2671: each view chosen on the plan editor's page gets an entry in the history; the
/// browser's Back and Forward go through them, Back from the first view leaves the page with the
/// edited plan back in the message box and the focus on what opened it, and the page's Back
/// leaves at once from any view. Another page's address closes it.
#[test]
fn back_and_forward_go_through_the_plan_editors_views_and_leave_its_page() {
    plan_editor_page_case("history");
}

/// Issue #2671: Run plan on the plan editor's page leaves it as its Back does and shows Tasks,
/// expanded (its tab on a phone), with the started plan's card revealed once its steps come; a
/// plan that doesn't start keeps the page open, saying so, its Run plan focused.
#[test]
fn run_plan_on_the_editor_page_returns_to_tasks_with_the_plans_card_shown() {
    plan_editor_page_case("run");
}

/// Issue #2671: the plan editor keeps its plan, the view it is edited in and Describe's fields
/// in the browser's storage as they change, never in the address: after a reload the editor
/// opens on them again, as a dialog and as the routed page at #plan/edit, still unsaved.
#[test]
fn the_plan_editor_keeps_its_plan_view_and_describe_fields_through_a_reload() {
    plan_keep_case("reload");
}

/// Issue #2671: a second tab opens the plan editor on the unsaved plan; an open tab takes up
/// what another tab changes rather than writing its older copy over it, and the tabs stop
/// writing once they agree; opening another plan while one is unsaved asks Replace your unsaved
/// plan? first, and either answer is followed by every open tab.
#[test]
fn the_plan_editors_tabs_share_its_unsaved_plan_and_ask_before_replacing_it() {
    plan_keep_case("tabs");
}

/// Issue #2671: the plan editor's footer says when it has unsaved changes, and the browser's
/// question before the tab closes or reloads (beforeunload) is set only then; Run plan and
/// Schedule… forget the kept plan once it has started or been scheduled, and a run that fails
/// keeps it.
#[test]
fn the_plan_editor_says_when_its_plan_is_unsaved_until_it_runs_or_is_scheduled() {
    plan_keep_case("unsaved");
}

/// Issues #2671 and #2565: leaving the plan editor with unsaved changes, by Done or Escape, or
/// as the routed page by the browser's Back or another route, asks Discard your changes to the
/// plan? first: Keep editing stays (back at the editor's address), Discard puts the plan back
/// as it opened and forgets it. Leaving with nothing unsaved asks nothing.
#[test]
fn leaving_the_plan_editor_with_unsaved_changes_asks_before_discarding_them() {
    plan_keep_case("discard");
}

#[tokio::test]
async fn the_plan_editor_looks_up_tracking_repositories_and_issues_without_a_link() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let state = answer_until(port, &auth, "/api/tracker", "the trackers read", |s| {
        !s["state_at_ms"].is_null()
    })
    .await;
    assert_eq!(state["signed_in"], true);
    assert_eq!(state["linked"], false);
    assert!(state["tracker"].is_null());

    let repo_path = "/api/tracker/repo?name=acme%2Fdocs";
    let repo = call("GET", repo_path, Value::Null).await;
    assert_eq!(repo.status, 200, "{}", repo.body);
    let repo = repo.json();
    assert_eq!(repo["repo"], "acme/docs");
    assert_eq!(repo["visibility"], "public");
    assert_eq!(repo["login"], "alice");
    assert!(repo["board"].is_null());
    let invalid = call(
        "GET",
        "/api/tracker/repo?name=acme%2Fdocs%2Fmore",
        Value::Null,
    )
    .await;
    assert_eq!(invalid.status, 400);
    assert!(
        invalid.json()["error"]
            .as_str()
            .unwrap()
            .contains("owner/repo")
    );

    let issue = call(
        "GET",
        "/api/tracker/issues/12?repo=acme%2Fdocs",
        Value::Null,
    )
    .await;
    assert_eq!(issue.status, 200, "{}", issue.body);
    let issue = issue.json();
    assert_eq!(issue["repo"], "acme/docs");
    assert_eq!(issue["issue"]["title"], "acme/docs issue 12");

    let step = "review approve @me Accept the brief";
    let bare = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("track: #12\n{step}")}),
    )
    .await
    .json();
    assert_eq!(bare["ok"], false);
    assert!(bare["problems"].as_array().unwrap().iter().any(|problem| {
        problem["error"] == true
            && problem["message"]
                .as_str()
                .unwrap()
                .contains("add tracker: owner/repo")
    }));
    let explicit = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("tracker: acme/docs\ntrack: #12\nkind: task\n{step}")}),
    )
    .await
    .json();
    assert_eq!(explicit["ok"], true, "{explicit}");
    assert!(explicit["problems"].as_array().unwrap().iter().any(|problem| {
        problem["error"] == false && problem["message"].as_str().unwrap().contains("would be public in acme/docs: name a private repository with tracker: owner/repo")
    }));
    let qualified = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("track: acme/docs#12\n{step}")}),
    )
    .await
    .json();
    assert_eq!(qualified["ok"], true, "{qualified}");

    fixture
        .tracker(&["link", "acme/app", "--project", "alice/4"])
        .await;
    let repo = call("GET", repo_path, Value::Null).await.json();
    assert_eq!(repo["repo"], "acme/docs");
    assert_eq!(repo["board"]["title"], "Board 4");
    child.kill().await.unwrap();
}

/// The plan editor (ui/plan-text.js) keeps plans valid: its palette puts each part
/// where the plan syntax expects it, the plan check's fixes change the text as they
/// say, and the builder's model writes back the plan it read, each edit changing only
/// its own options (among them a step's Microsoft 365 sources, `workiq=`, and a
/// `@workiq` step's agent). The cases (tests/plan_text.test.cjs) run in node, which
/// loads the script as the page does.
#[test]
fn the_plan_editor_keeps_plans_valid() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_text.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan editor's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The plan editor's tokenizer (ui/plan-text.js tokenize) splits each plan line into the
/// parts the plan parser reads, with where each starts and ends, for the plan's colors:
/// headers and their values, claims and their ids, step names, after and the steps it
/// names, step kinds, targets, options (an unknown key marked, and what to do from it on),
/// issue references and comments; lines indented under a step or about: are its text.
/// typingAt says what is typed at the caret, for the suggestions: a target after @ or #,
/// an issue in issue= or track:, a known option's value, a step name in after or apply=,
/// an option key in a step's options, a header or step at a line's start, a step's kind.
/// The cases (tests/plan_tokens.test.cjs) run in node, which loads the script as the page
/// does.
#[test]
fn the_plan_editor_splits_plan_lines_into_their_parts_and_says_what_is_typed_at_the_caret() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_tokens.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan tokenizer's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2672: the plan editor's Builder removes a step or a claim at once, with no question,
/// and offers its Undo under the list it left, saying what went and for how long, the focus on
/// the list's Add button. Undo puts the plan's text back as it was and the focus on the card it
/// brought back; it stays as the cards are drawn again, refuses in words once the plan changed
/// since, rather than lose that change, and goes when the Builder draws another plan.
#[test]
fn the_plan_builder_removes_a_step_or_claim_at_once_and_offers_its_undo() {
    plan_view_places_cases("undo");
}

/// Runs one section of the workflow designer's cases (tests/plan_designer.test.cjs) in node,
/// which loads ui/plan-text.js, ui/plan-layout.js, ui/plan-graph.js and ui/plan-designer.js as
/// the page does, on the small fake page of tests/fake-page.cjs, with `input` on its stdin;
/// returns its output.
fn plan_designer_cases(section: &str, input: &str) -> String {
    use std::io::Write;
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_designer.test.cjs");
    let mut child = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("node must be installed to run the plan designer's tests");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().last() == Some(&format!("ok: {section}")),
        "{stdout}"
    );
    stdout.into_owned()
}

/// Each edit on the plan's graph rewrites its text as expected and keeps its comments and
/// the lines it didn't change: a step of each kind added or deleted, two steps connected
/// (after) or their arrow removed, what a step applies, and each option of the side panel
/// (where it runs, provider, model, effort, checks and attempts, timeout, issue, skills,
/// context, its Markdown instructions, its name); refused edits (a loop, a step after
/// itself, a name taken) say why. The plan check's problems go on their steps, and undo and
/// redo go back and forth through the edits.
#[test]
fn each_graph_edit_rewrites_the_plan_text_and_keeps_its_comments() {
    plan_designer_cases("edits", "");
}

/// Every playbook's plan, and a plan with comments, blank lines, odd spacing and an unnamed
/// step, goes from text to graph to text byte for byte unchanged; an arrow drawn and
/// removed again gives the same graph.
#[test]
fn a_plan_goes_from_text_to_graph_and_back_unchanged() {
    plan_designer_cases("roundtrip", "");
}

/// The designer from the keyboard: Enter on a step edits it in the side panel (each field
/// labelled, errors under their field keeping what was typed, Escape back to the step);
/// Add step adds one of the chosen kind after it; the panel's Runs after boxes draw and
/// remove arrows, and dragging from a step's handle is a shortcut for them; Delete deletes
/// a step and focus moves on; Ctrl+Z, Ctrl+Y and Ctrl+Shift+Z (and the buttons) undo and
/// redo; problems show on their nodes and in the panel; text typed draws it again.
#[test]
fn the_plan_designer_edits_steps_from_the_keyboard_with_undo_and_redo() {
    plan_designer_cases("editor", "");
}

/// An edit on the graph that breaks a plan the check accepts (a step on a peer that isn't
/// connected) gets the check's problem (POST /api/plans/check) on that step's node and in
/// the side panel, not on the others.
#[tokio::test]
async fn a_graph_edit_that_breaks_the_plan_shows_the_checks_problem_on_its_node() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let printed = plan_designer_cases("break", "");
    let edit: Value = serde_json::from_str(printed.lines().next().unwrap()).unwrap();
    let before = boss
        .call(
            "POST",
            "/api/plans/check",
            Some(json!({ "text": edit["before"] })),
        )
        .await;
    assert_eq!(before.status, 200, "{}", before.body);
    assert_eq!(before.json()["ok"], true, "{}", before.body);
    let after = boss
        .call(
            "POST",
            "/api/plans/check",
            Some(json!({ "text": edit["after"] })),
        )
        .await;
    assert_eq!(after.status, 200, "{}", after.body);
    let after = after.json();
    assert_eq!(after["ok"], false, "{after}");
    plan_designer_cases(
        "marks",
        &json!({ "text": edit["after"], "check": after }).to_string(),
    );
}

/// A plan written by hand in folder app, whose repository acme/app keeps plan conventions
/// (`.proofkin/plan-conventions.md`: steps on #any, checks in CI, `verify=test,lint`, 3 to 4
/// steps a change), departs from each: the plan check (POST /api/plans/check) warns of each,
/// ending with the convention it is about, and refuses the plan for none. On the page
/// (tests/plan_conventions.test.cjs, on the fake page of tests/fake-page.cjs with app.js's
/// own checkPlan) the warnings show under the plan with their fixes, which add the checks a
/// step lacks and the `checks:` line, move the folder's steps to the conventions' squad, or
/// apply the conventions all at once, and check the plan again.
#[tokio::test]
async fn the_plan_check_warns_where_a_plan_departs_from_its_folders_plan_conventions() {
    use proofkin::github::{Repo, RepoStore};
    use std::io::Write;

    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let clone = tempfile::tempdir().unwrap();
    std::fs::create_dir(clone.path().join(".proofkin")).unwrap();
    std::fs::write(
        clone.path().join(".proofkin").join("plan-conventions.md"),
        "---\nsquad: any\nchecks: ci\nverify: test, lint\nsteps: 3-4\n---\n\
         A change gets a step for each area it changes, then its pull request.\n",
    )
    .unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone.path().to_path_buf(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();

    let text = "fix @w1:app verify=test Change src/parser.rs\nship after fix pr @w1:app";
    let checked = boss
        .call("POST", "/api/plans/check", Some(json!({ "text": text })))
        .await;
    assert_eq!(checked.status, 200, "{}", checked.body);
    let check = checked.json();
    let problems = check["problems"].as_array().unwrap();
    let warnings = problems_coded(problems, "plan_conventions");
    let warned: Vec<(Option<&str>, &str)> = warnings
        .iter()
        .map(|p| {
            let message = p["message"].as_str().unwrap();
            (p["step"].as_str(), message.rsplit_once(" (").unwrap().1)
        })
        .collect();
    assert_eq!(
        warned,
        [
            (Some("fix"), "squad: any)"),
            (Some("fix"), "verify: test, lint)"),
            (Some("ship"), "squad: any)"),
            (None, "checks: ci)"),
            (Some("ship"), "steps: 3-4)"),
        ],
        "{problems:#?}"
    );
    assert!(
        warnings.iter().all(|p| p["error"] == false),
        "{problems:#?}"
    );
    // Each fix the conventions resolve also offers to apply them all (#2890).
    let all = json!({
        "label": "Apply the conventions",
        "edits": [{
            "do": "set_text",
            "from": text,
            "text": warnings[0]["fixes"][1]["edits"][0]["text"],
        }],
    });
    assert!(
        warnings[0]["fixes"][1]["edits"][0]["text"]
            .as_str()
            .is_some_and(|applied| applied.contains("checks: ci")),
        "{problems:#?}"
    );
    assert_eq!(
        warnings[0]["fixes"],
        json!([{
            "label": "Run on #any:app",
            "edits": [
                { "do": "set_target", "step": "fix", "target": "#any:app" },
                { "do": "set_target", "step": "ship", "target": "#any:app" },
            ],
        }, all])
    );
    assert_eq!(
        warnings[1]["fixes"],
        json!([{
            "label": "Add verify=lint",
            "edits": [{ "do": "add", "step": "fix", "option": "verify=lint" }],
        }, all])
    );
    assert_eq!(
        warnings[3]["fixes"],
        json!([{
            "label": "Set checks: ci",
            "edits": [{ "do": "set_header", "header": "checks", "value": "ci" }],
        }, all])
    );
    assert!(
        warnings[4]["fixes"].as_array().is_none_or(Vec::is_empty),
        "{problems:#?}"
    );

    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_conventions.test.cjs");
    let mut child = std::process::Command::new("node")
        .arg(&cases)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("node must be installed to run the plan conventions page tests");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            json!({ "text": text, "check": check })
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the plan colors' cases (tests/plan_colors.test.cjs) in node, which
/// loads ui/plan-text.js and ui/plan-colors.js as the page does, on a small fake page.
fn plan_colors_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_colors.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan colors' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan is colored as it is typed, in the composer's Plan mode and the plan editor's Text
/// view: a layer behind the browser's own text box shows its text with each part the
/// tokenizer finds in its color, in the box's place, size, font, padding and wrapping,
/// scrolled and resized with it and redrawn however its text changes. An unknown option
/// key, a refused step name or claim id and each problem the plan check reports (on the
/// line of its step, claim, parse error or header) are underlined, and say what is wrong
/// at the caret, under the box, and in its tooltip on hover. Off, the box is as it was.
#[test]
fn plan_text_boxes_color_each_part_behind_the_text_box_and_underline_the_checks_problems() {
    plan_colors_cases("layer");
}

/// The plan's colors are the theme's variables, and each part's color, the caret, the
/// placeholder and what is said at the caret meet WCAG AA contrast on the text box in the
/// light theme, the dark theme and the system's dark theme; what is wrong is underlined
/// (meeting the 3:1 of a UI part), an error unlike a warning, so color never says it alone,
/// and the colors leave every letter's width as it is.
#[test]
fn plan_colors_come_from_the_theme_and_meet_wcag_aa_contrast_in_light_and_dark() {
    plan_colors_cases("contrast");
}

/// Without ui/plan-colors.js, without the tokenizer, or when the layer fails to draw or to
/// be placed, the plan's text box shows its own text and takes typing as before: only the
/// script's class makes its text transparent, the page's boxes are plain, app.js reaches
/// the colors only once their script loaded, and forced colors get the plain box.
#[test]
fn a_plan_text_box_stays_plain_and_works_without_the_plan_colors() {
    plan_colors_cases("fallback");
}

/// Hovering a colored part of a plan shows what it means in the box's tooltip, with what is
/// wrong there; with the focus, what the part at the caret means is said under the box (not
/// announced at each move, but read with the box through aria-describedby): a header, an
/// option key, a step kind, a step's name and those it waits for, who runs or signs off a
/// step, a claim and the issues. Off, it goes.
#[test]
fn hovering_or_focusing_a_plan_part_shows_what_it_means() {
    plan_colors_cases("meanings");
}

/// Runs one section of the plan suggestions' cases (tests/plan_suggest.test.cjs) in node,
/// which loads ui/plan-text.js, ui/models.js and ui/plan-suggest.js as the page does, on a
/// small fake page.
fn plan_suggest_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_suggest.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan suggestions' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// After @ where a step's who-runs-it goes, the suggestions are the peers (online ones
/// first), the folders the connected ones share with you, @workiq and @me, after # the
/// squads (#any also in each folder), each saying whether it is online; only those the
/// step's kind takes (a sign-off a person, a pull request a folder, online, pause and
/// offline a peer), narrowed by what is typed. Other kinds of suggestions (issues, option
/// values, step names) plug into the same list by what the tokenizer says is typed.
#[test]
fn typing_a_target_in_a_plan_suggests_the_peers_their_folders_and_the_squads() {
    plan_suggest_cases("choices");
}

/// The suggestions follow the ARIA combobox pattern: the text box is the combobox, the list
/// its listbox, the active choice its aria-activedescendant, their number said to screen
/// readers. Up and Down move, Enter or Tab inserts (and neither runs the plan, starts a
/// line or moves the focus), Esc closes the list but not the dialog, a click picks; the
/// choice is typed with the browser's editing, so undo takes it back; keys are left alone
/// while an IME composes; the list sits under the line being typed and closes when the
/// caret or the focus leaves; in the composer it is on only in Plan mode.
#[test]
fn plan_suggestions_take_up_down_enter_tab_and_esc_as_a_combobox_and_keep_undo() {
    plan_suggest_cases("keys");
}

/// The page loads the suggestions after the tokenizer and reaches them only once they
/// loaded, in the composer and the plan editor's Text view, from the peers, folders,
/// squads, issues of plans in Tasks, skills and models it knows (a step's folder as the plan
/// builder finds it); without the script or the tokenizer, or when the list fails, the text
/// box takes its keys as before; the list's colors meet WCAG AA in the light and dark
/// themes and the active choice is marked by more than its color.
#[test]
fn plan_suggestions_come_from_the_page_and_leave_a_plain_text_box_without_them() {
    plan_suggest_cases("page");
}

/// After # in issue= or track:, the suggestions are the issues of the plans in Tasks, the
/// newest plan first (its issue, then its steps'), each with its title as GitHub said it
/// or as the tracker titles it (the run's title, the step's text, "Sign-off: …", "Pull
/// request"), #N in the plan's repository and owner/repo#N in another, narrowed by the
/// number, the repository or words of the title; Enter or Tab inserts one, undo takes it
/// back.
#[test]
fn typing_an_issue_in_a_plan_suggests_the_issues_of_the_plans_in_tasks_with_their_titles() {
    plan_suggest_cases("issues");
}

/// After a known option key's =, the suggestions are its values for the step's target:
/// verify= the checks and mcp= the MCP servers of the folder it runs in, skill= and skills=
/// your skills, model= the models its peers let it pick for its provider, effort= the
/// levels they allow for the step's (or the plan's) model; not those the list has already.
/// A list's value is inserted without a space, so a comma may follow.
#[test]
fn typing_an_option_value_in_a_plan_suggests_the_folders_checks_skills_models_and_efforts() {
    plan_suggest_cases("values");
}

/// In after (and after each comma) the suggestions are the plan's other steps not listed
/// yet, each with who runs it and what it does; after apply= the steps with work to start
/// from that the step runs after, or for a @workiq step the earlier ones that can propose
/// changes, as the plan check takes them.
#[test]
fn typing_after_or_apply_in_a_plan_suggests_the_plans_step_names() {
    plan_suggest_cases("steps");
}

/// Typing a word in a step's options suggests the option keys that step takes, filtered by
/// what is typed and by its kind (a pr step only a pull request's keys, a sign-off no
/// model's) and leaving out those it has; at the start of a line a new step and the header
/// lines the plan may still have; after a step's name (and its after list) the step kinds.
/// Each choice says what it means, in words shared with the plan check's (GRAMMAR's
/// meanings), and choosing a key inserts key= and opens its values.
#[test]
fn typing_in_a_plan_suggests_option_keys_header_lines_and_step_kinds_with_their_meaning() {
    plan_suggest_cases("grammar");
}

/// Ctrl+Space opens the suggestions at the caret, even with nothing typed yet (where they
/// don't open by themselves), and says so when there are none; the box names the key in
/// aria-keyshortcuts, keeping the others, only while it suggests. With Shift, Alt or Meta,
/// or during IME composition, the key is left to the browser.
#[test]
fn ctrl_space_opens_the_plan_suggestions_at_the_caret() {
    plan_suggest_cases("ctrlspace");
}

/// In Plan mode a short window never squeezes "What is a plan?" to a sliver: in the composer's
/// column the explanation keeps its height (open, up to 280 px, then it scrolls in itself;
/// closed, its summary line), and the composer, a column with a maximum height, scrolls as a
/// whole to the plan's text box and Run plan. A box that scrolls in itself is the first a flex
/// column shrinks, down to its padding, so no rule that styles the explanation, in any window,
/// may let it shrink or set its height.
#[tokio::test]
async fn the_plan_explanation_keeps_its_height_and_the_composer_scrolls_instead() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let composer = page
        .split(r#"<form class="composer" id="composer""#)
        .nth(1)
        .and_then(|rest| rest.split("</form>").next())
        .expect("the page has the composer");
    for part in [
        r#"<div id="plan-explain" class="plan-explain""#,
        r#"<textarea id="composer-input""#,
        r#"<button type="submit" class="btn primary" id="send-btn""#,
    ] {
        assert!(composer.contains(part), "{part}");
    }
    let css = request(port, "GET", "/app.css", &host, None, None)
        .await
        .body;
    let column = styles_of(&css, "composer");
    for (property, value) in [
        ("display", "flex"),
        ("flex-direction", "column"),
        ("overflow-y", "auto"),
    ] {
        let always = (true, property.to_owned(), value.to_owned());
        assert!(
            column.contains(&always),
            "{property}: {value} in {column:?}"
        );
    }
    assert!(
        column
            .iter()
            .any(|(always, property, _)| *always && property == "max-height"),
        "{column:?}"
    );
    let explain = styles_of(&css, "plan-explain");
    for (property, value) in [("max-height", "280px"), ("overflow", "auto")] {
        let always = (true, property.to_owned(), value.to_owned());
        assert!(
            explain.contains(&always),
            "{property}: {value} in {explain:?}"
        );
    }
    let no_shrink = |property: &str, value: &str| {
        matches!(
            (property, value),
            ("flex", "none" | "0 0 auto") | ("flex-shrink", "0")
        )
    };
    assert!(
        explain
            .iter()
            .any(|(always, property, value)| *always && no_shrink(property, value)),
        "the explanation can shrink: {explain:?}"
    );
    for (_, property, value) in &explain {
        let keeps = match property.as_str() {
            "flex" | "flex-shrink" => no_shrink(property, value),
            "flex-basis" | "height" | "block-size" => false,
            "max-height" | "max-block-size" => value == "280px",
            _ => true,
        };
        assert!(keeps, "the explanation can shrink: {property}: {value}");
    }
    agent.shutdown().await;
}

/// The declarations of every rule in the stylesheet `css` that styles the element of class or
/// id `name` itself (not what is inside it, nor its pseudo-elements), media queries included,
/// in order: whether each applies in every window (outside any @media), its property and its
/// value.
fn styles_of(css: &str, name: &str) -> Vec<(bool, String, String)> {
    let css = regex::Regex::new(r"(?s)/\*.*?\*/")
        .unwrap()
        .replace_all(css, "")
        .into_owned();
    let rule = regex::Regex::new(r"([^{}]+)\{([^{}]*)\}").unwrap();
    let named = regex::Regex::new(&format!(r"[.#]{}(?:[^\w-]|$)", regex::escape(name))).unwrap();
    let (mut depth, mut end) = (0, 0);
    let mut styles = Vec::new();
    for found in rule.captures_iter(&css) {
        let whole = found.get(0).unwrap();
        // What lies between two rules opens and closes the @media blocks around them.
        let between = &css[end..whole.start()];
        depth += between.matches('{').count() as isize - between.matches('}').count() as isize;
        end = whole.end();
        let styled = selector_subjects(&found[1])
            .iter()
            .any(|subject| named.is_match(subject) && !subject.contains("::"));
        if styled {
            for (property, value) in found[2].split(';').filter_map(|d| d.split_once(':')) {
                let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
                styles.push((depth == 0, property.trim().to_owned(), value));
            }
        }
    }
    styles
}

/// What each selector of a CSS selector list styles: its last compound selector, without
/// attribute selectors and the arguments of pseudo-classes (`.a:has(.b) > .c, .d .e` styles
/// `.c` and `.e`).
fn selector_subjects(selectors: &str) -> Vec<String> {
    let (mut depth, mut combinator) = (0, false);
    let mut subjects = vec![String::new()];
    for c in selectors.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ if depth > 0 => {}
            ',' => {
                subjects.push(String::new());
                combinator = false;
            }
            ' ' | '\n' | '\r' | '\t' | '>' | '+' | '~' => combinator = true,
            _ => {
                let subject = subjects.last_mut().unwrap();
                if std::mem::take(&mut combinator) {
                    subject.clear();
                }
                subject.push(c);
            }
        }
    }
    subjects
}

/// The owner's model, as the Plan editor's Describe view has it draft a plan: it keeps each
/// prompt, and answers with prose around a plan whose first one has a step on a peer that
/// isn't connected.
#[derive(Default)]
struct Planner {
    prompts: std::sync::Mutex<Vec<String>>,
    listing: Option<DraftListing>,
}

const DRAFT_LIST_ERROR: &str = "the account's model list is unavailable";

struct DraftListing {
    calls: AtomicUsize,
    release: Semaphore,
    fail_first: bool,
}

impl Planner {
    fn with_listing(fail_first: bool) -> Arc<Self> {
        Arc::new(Self {
            listing: Some(DraftListing {
                calls: AtomicUsize::new(0),
                release: Semaphore::new(0),
                fail_first,
            }),
            ..Self::default()
        })
    }
}

#[async_trait]
impl Executor for Planner {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn list_models(&self, provider: Provider) -> anyhow::Result<Vec<Offered>> {
        assert_eq!(provider, Provider::Copilot);
        if let Some(listing) = &self.listing {
            let call = listing.calls.fetch_add(1, Ordering::Relaxed);
            listing.release.acquire().await.unwrap().forget();
            if listing.fail_first && call == 0 {
                anyhow::bail!(DRAFT_LIST_ERROR);
            }
        }
        Ok(["claude-opus-5.5", "planner-1"]
            .into_iter()
            .map(|id| Offered {
                id: id.into(),
                name: id.into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..Default::default()
            })
            .collect())
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        assert_eq!(ctx.access, Access::ReadOnly, "a draft only reads");
        let mut prompts = self.prompts.lock().unwrap();
        prompts.push(task.prompt.clone());
        let plan = if task.prompt.contains("Keep this run off GitHub") {
            "// Not tracked: the owner asked.\ntrack: off\nok approve @me Ship the fix?"
        } else if prompts.len() == 1 {
            "fix @ghost:app Fix the bug"
        } else {
            "ok approve @me Ship the fix?"
        };
        Ok(Ran::new(
            format!("Here is the plan.\n\n```plan\n{plan}\n```\n\nReview it first."),
            task.model.clone(),
        )
        .with_effort(task.effort.clone()))
    }
}

async fn plan_ui_get(port: u16, token: &str, path: &str) -> Value {
    let host = format!("127.0.0.1:{port}");
    // The UI must answer promptly even when the test holds model listing open.
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        request(port, "GET", path, &host, Some(token), None),
    )
    .await
    .expect("the request answers without waiting for a model list");
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()
}

async fn wait_for_draft_me(port: u16, token: &str, ready: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let me = plan_ui_get(port, token, "/api/state").await["me"].clone();
            if ready(&me) {
                return me;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the model listing reached the UI state")
}

#[tokio::test]
async fn describe_lists_models_in_the_background_once_on_a_delegating_agent() {
    let home = tempfile::tempdir().unwrap();
    let planner = Planner::with_listing(false);
    let listing = planner.listing.as_ref().unwrap();
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let options = || plan_ui_get(port, &token, "/api/plans/draft");

    let first = options().await;
    assert_eq!(first["listing"], serde_json::json!(["copilot"]));
    let me = plan_ui_get(port, &token, "/api/state").await["me"].clone();
    assert_eq!(me["providers"], serde_json::json!([]));
    assert_eq!(me["offers"], serde_json::json!({}));
    assert_eq!(options().await["listing"], first["listing"]);

    listing.release.add_permits(1);
    let me = wait_for_draft_me(port, &token, |me| me["offers"]["copilot"].is_array()).await;
    let ids: Vec<_> = me["offers"]["copilot"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["claude-opus-5.5", "planner-1"]);
    assert!(options().await.get("listing").is_none());
    assert_eq!(listing.calls.load(Ordering::Relaxed), 1);
    agent.shutdown().await;
}

#[tokio::test]
async fn describe_reports_failed_model_listings_and_retries_when_reopened() {
    let home = tempfile::tempdir().unwrap();
    let planner = Planner::with_listing(true);
    let listing = planner.listing.as_ref().unwrap();
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let options = || plan_ui_get(port, &token, "/api/plans/draft");

    assert_eq!(options().await["listing"], serde_json::json!(["copilot"]));
    listing.release.add_permits(1);
    let me = wait_for_draft_me(port, &token, |me| {
        me["model_lists"]["list_errors"]["copilot"].is_string()
    })
    .await;
    assert_eq!(
        me["model_lists"]["list_errors"]["copilot"],
        DRAFT_LIST_ERROR
    );
    assert!(me["model_lists"].get("listing").is_none());
    assert!(me["offers"]["copilot"].is_null());

    let retry = options().await;
    assert_eq!(retry["list_errors"]["copilot"], DRAFT_LIST_ERROR);
    assert_eq!(retry["listing"], serde_json::json!(["copilot"]));
    listing.release.add_permits(1);
    let me = wait_for_draft_me(port, &token, |me| me["offers"]["copilot"].is_array()).await;
    assert!(me["model_lists"].get("list_errors").is_none());
    let cached = options().await;
    assert!(cached.get("listing").is_none());
    assert!(cached.get("list_errors").is_none());
    assert_eq!(listing.calls.load(Ordering::Relaxed), 2);
    agent.shutdown().await;
}

/// `POST /api/plans/draft` has the chosen model write a plan: the model is told what
/// the check found wrong and writes it again. The answer has the plan with its problems,
/// provider, model, effort and tries, and the draft is recorded in the activity and audit
/// (with the goal's hash, not its text). Drafting starts no task and no run; a request
/// without a goal, or for a provider the profile isn't signed in to, is refused.
#[tokio::test]
async fn the_owner_drafts_a_plan_with_the_profiles_model_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let planner = Arc::new(Planner::default());
    let (profile, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(
                port,
                method,
                "/api/plans/draft",
                &host,
                Some(&token),
                body.as_deref(),
            )
            .await
        }
    };

    let options = call("GET", Value::Null).await;
    assert_eq!(options.status, 200, "{}", options.body);
    assert_eq!(options.json()["providers"][0]["provider"], "copilot");
    assert_eq!(options.json()["max_goal"], 4000);

    let goal = "Fix the login bug, then let me sign it off";
    let drafted = call(
        "POST",
        serde_json::json!({ "goal": goal, "model": "planner-1", "effort": "low" }),
    )
    .await;
    assert_eq!(drafted.status, 200, "{}", drafted.body);
    let drafted = drafted.json();
    assert_eq!(
        drafted["plan"],
        format!("// Drafted by copilot (planner-1): {goal}\nok approve @me Ship the fix?\n")
    );
    assert!(
        drafted["problems"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["error"] == false),
        "{drafted}"
    );
    assert_eq!(drafted["provider"], "copilot");
    assert_eq!(drafted["model"], "planner-1");
    assert_eq!(drafted["effort"], "low");
    assert_eq!(drafted["tries"], 2);
    assert!(drafted.get("goal_sha256").is_none(), "{drafted}");
    assert!(drafted.get("untracked").is_none(), "{drafted}");
    {
        let prompts = planner.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[0].contains(goal), "{}", prompts[0]);
        assert!(
            prompts[1].contains("ghost is not connected"),
            "{}",
            prompts[1]
        );
    }

    let state = request(port, "GET", "/api/state", &host, Some(&token), None)
        .await
        .json();
    assert_eq!(
        state["tasks"],
        serde_json::json!([]),
        "drafting starts no task"
    );
    assert!(
        state["feed"].as_array().unwrap().iter().any(|f| f["text"]
            .as_str()
            .unwrap_or_default()
            .starts_with(concat!(
                "Drafted a plan with copilot's model (planner-1) at low reasoning ",
                "in 2 tries for owner: 0 errors"
            ))),
        "{}",
        state["feed"]
    );
    assert!(
        !profile.runs_dir().exists()
            || std::fs::read_dir(profile.runs_dir())
                .unwrap()
                .next()
                .is_none(),
        "drafting starts no run"
    );
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    let entry = audit
        .iter()
        .find(|e| e.origin.as_deref() == Some("a plan draft"))
        .expect("the draft is in the audit");
    assert_eq!(entry.peer, "owner");
    assert_eq!(entry.model.as_deref(), Some("planner-1 (low reasoning)"));
    assert_eq!(entry.attempts, Some(2));
    assert_eq!(
        entry.prompt_sha256,
        proofkin::evidence::sha256_hex(goal.as_bytes())
    );

    let empty = call("POST", serde_json::json!({ "goal": "  " })).await;
    assert_eq!(empty.status, 400);
    assert!(
        empty.json()["error"]
            .as_str()
            .unwrap()
            .contains("say what the plan should do"),
        "{}",
        empty.body
    );
    let unsigned = call(
        "POST",
        serde_json::json!({ "goal": goal, "provider": "claude" }),
    )
    .await;
    assert_eq!(unsigned.status, 409);
    assert!(
        unsigned.json()["error"]
            .as_str()
            .unwrap()
            .contains("proofkin auth login claude --profile owner"),
        "{}",
        unsigned.body
    );
    assert_eq!(planner.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn an_untracked_draft_is_preserved_and_describe_shows_the_notice() {
    let home = tempfile::tempdir().unwrap();
    let (_, agent, port, token) = plan_draft_ui(home.path(), Arc::new(Planner::default())).await;
    let host = format!("127.0.0.1:{port}");
    let response = request(
        port,
        "POST",
        "/api/plans/draft",
        &host,
        Some(&token),
        Some(r#"{"goal":"Keep this run off GitHub","model":"planner-1"}"#),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let drafted = response.json();
    assert_eq!(drafted["untracked"], true, "{drafted}");
    assert_eq!(
        drafted["plan"],
        "// Drafted by copilot (planner-1): Keep this run off GitHub\n\
         // Not tracked: the owner asked.\ntrack: off\nok approve @me Ship the fix?\n"
    );

    let app = request(port, "GET", "/app.js", &host, None, None).await;
    assert_eq!(app.status, 200);
    assert!(app.body.contains("drafted.untracked"));
    assert!(app.body.contains(proofkin::plan_draft::UNTRACKED_NOTICE));
    assert!(app.body.contains("toast(result + tracking,"));
    agent.shutdown().await;
}

/// Calls the web UI's API at `port` with `token`: `method` on `path`, with `body` (none if
/// null).
async fn designer_call(port: u16, token: &str, method: &str, path: &str, body: Value) -> Response {
    let host = format!("127.0.0.1:{port}");
    let body = (!body.is_null()).then(|| body.to_string());
    request(port, method, path, &host, Some(token), body.as_deref()).await
}

/// Describe a workflow (README, "Designing a workflow"): in the graph view, what the owner
/// says goes to the profile's model as Draft with a model sends it (POST /api/plans/draft,
/// here a fake model that answers again once the check finds a problem), and the plan it
/// drafts replaces the one on the graph, drawn as its graph to review, edit and run, its
/// first step focused; Undo brings the old plan back, and a failed draft keeps what was
/// typed and says why.
#[tokio::test]
async fn describing_a_workflow_gives_a_plan_shown_as_its_graph() {
    let home = tempfile::tempdir().unwrap();
    let planner = Arc::new(Planner::default());
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let goal = "Fix the login bug, then let me sign it off";
    let drafted = designer_call(
        port,
        &token,
        "POST",
        "/api/plans/draft",
        json!({ "goal": goal, "model": "planner-1" }),
    )
    .await;
    assert_eq!(drafted.status, 200, "{}", drafted.body);
    let drafted = drafted.json();
    assert_eq!(drafted["tries"], 2);
    assert!(planner.prompts.lock().unwrap()[0].contains(goal));
    plan_designer_cases("describe", &json!({ "drafted": drafted }).to_string());

    // The graph view's form sends the owner's words to that same request.
    let host = format!("127.0.0.1:{port}");
    let builder = request(port, "GET", "/plan-builder.js", &host, None, None).await;
    assert!(
        builder
            .body
            .contains(r#"describe: (goal) => api("/api/plans/draft""#),
        "{}",
        builder.body
    );
    agent.shutdown().await;
}

/// The owner's model, as Improve this workflow asks it for changes: it keeps each prompt,
/// and first suggests changing a step the plan doesn't have, then a change, an addition and
/// a removal that fit.
#[derive(Default)]
struct Improver {
    prompts: std::sync::Mutex<Vec<String>>,
}

const IMPROVED_PLAN: &str = "claim: C-1 It works\n\
    build @alice:app verify=test claims=C-1 Build it\n\
    docs after build @alice:app Write the docs\n\
    notes after build @alice:app Write the release notes\n";

#[async_trait]
impl Executor for Improver {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn list_models(&self, _: Provider) -> anyhow::Result<Vec<Offered>> {
        Ok(Vec::new())
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        assert_eq!(ctx.access, Access::ReadOnly, "improving only reads");
        let mut prompts = self.prompts.lock().unwrap();
        prompts.push(task.prompt.clone());
        let answer = if prompts.len() == 1 {
            json!({ "suggestions": [
                { "kind": "change", "step": "ghost", "line": "ghost @alice:app Boo", "why": "?" },
            ] })
        } else {
            json!({ "suggestions": [
                {
                    "kind": "change",
                    "step": "docs",
                    "line": "docs @alice:app Write the docs",
                    "why": "It doesn't need the build: it can run beside it",
                },
                {
                    "kind": "add",
                    "step": "ok",
                    "line": "ok after build,docs approve @me Ship it?",
                    "why": "A sign-off before it ships",
                },
                { "kind": "remove", "step": "notes", "why": "The docs step writes them" },
            ] })
        };
        Ok(Ran::new(
            format!("Here is what I suggest.\n\n```json\n{answer:#}\n```\n"),
            task.model.clone(),
        )
        .with_effort(task.effort.clone()))
    }
}

/// Improve this workflow (README, "Designing a workflow"): the profile's model (a fake one)
/// reads the plan and suggests changes (POST /api/plans/improve); a suggestion that doesn't
/// fit the plan (a step it hasn't) goes back to the model, which answers again. Improving
/// changes nothing: on the graph view each suggestion shows marked (added, removed,
/// changed), and the plan changes only by the ones the owner accepts, one by one, each
/// undoable; rejected ones leave it as it was. A plan that doesn't read is refused.
#[tokio::test]
async fn improving_a_workflow_applies_only_the_suggestions_the_owner_accepts() {
    let home = tempfile::tempdir().unwrap();
    let improver = Arc::new(Improver::default());
    let (profile, agent, port, token) = plan_draft_ui(home.path(), improver.clone()).await;
    let improve = |body: Value| {
        let token = token.clone();
        async move { designer_call(port, &token, "POST", "/api/plans/improve", body).await }
    };

    let improved = improve(json!({ "plan": IMPROVED_PLAN, "model": "planner-1" })).await;
    assert_eq!(improved.status, 200, "{}", improved.body);
    let improved = improved.json();
    assert_eq!(improved["tries"], 2, "{improved}");
    assert_eq!(improved["provider"], "copilot");
    assert_eq!(improved["model"], "planner-1");
    assert_eq!(improved["run"], Value::Null, "the plan never ran");
    let kinds: Vec<&str> = improved["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["change", "add", "remove"]);
    {
        let prompts = improver.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(
            prompts[0].contains("notes after build @alice:app"),
            "{}",
            prompts[0]
        );
        assert!(prompts[0].contains("run in parallel"), "{}", prompts[0]);
        assert!(
            prompts[1].contains("the plan has no step ghost"),
            "{}",
            prompts[1]
        );
    }
    let state = designer_call(port, &token, "GET", "/api/state", Value::Null)
        .await
        .json();
    assert_eq!(state["tasks"], json!([]), "improving starts no task");
    assert!(
        state["feed"].as_array().unwrap().iter().any(|f| f["text"]
            == "copilot's model (planner-1) suggested 3 changes to a plan for owner in 2 \
                tries; nothing changes until they accept one"),
        "{}",
        state["feed"]
    );
    assert!(
        !profile.runs_dir().exists()
            || std::fs::read_dir(profile.runs_dir())
                .unwrap()
                .next()
                .is_none(),
        "improving starts no run"
    );

    plan_designer_cases(
        "improve",
        &json!({ "text": IMPROVED_PLAN, "improved": improved }).to_string(),
    );

    let broken = improve(json!({ "plan": "fix after nothing @alice:app Fix" })).await;
    assert_eq!(broken.status, 400);
    assert!(
        broken.body.contains("doesn't read as a plan"),
        "{}",
        broken.body
    );
    let empty = improve(json!({ "plan": " " })).await;
    assert_eq!(empty.status, 400);
    assert_eq!(improver.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

/// Save as a playbook (README, "Designing a workflow"): the graph view's form sends the plan
/// with its {{variables}}, a name and a description (POST /api/playbooks); the playbook is
/// kept in the profile and offered with the built-in ones (GET /api/playbooks) with its
/// variables, filled in like them (POST /api/playbooks/<name>). A name saved already is a
/// conflict unless replaced; a built-in name, a bad variable or a plan that doesn't read is
/// refused; a saved playbook can be removed, a built-in one can't.
#[tokio::test]
async fn a_plan_saved_as_a_playbook_is_offered_with_its_variables() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        plan_draft_ui(home.path(), Arc::new(Planner::default())).await;
    let call = |method: &'static str, path: &str, body: Value| {
        let path = path.to_owned();
        let token = token.clone();
        async move { designer_call(port, &token, method, &path, body).await }
    };
    let text =
        "// Fix it.\nfix @{{peer}}:app Fix {{change}}\nok after fix approve @me Ship {{change}}?\n";
    let printed = plan_designer_cases("save", &json!({ "text": text }).to_string());
    let sent: Value = serde_json::from_str(printed.lines().next().unwrap()).unwrap();
    assert_eq!(sent["text"], text);

    let saved = call("POST", "/api/playbooks", sent.clone()).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(
        saved.json(),
        json!({ "name": "fix-and-ship", "replaced": false })
    );
    assert!(profile.playbooks_path().exists());
    let offered = |books: Value| {
        books["playbooks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "fix-and-ship")
            .cloned()
    };
    let book = offered(call("GET", "/api/playbooks", Value::Null).await.json())
        .expect("offered with the built-in playbooks");
    assert_eq!(book["saved"], true);
    assert_eq!(book["description"], "Fix a bug and ship it");
    assert_eq!(book["text"], text);
    assert_eq!(
        book["vars"],
        json!([{ "name": "peer", "default": null }, { "name": "change", "default": null }])
    );
    assert_eq!(book["outline"]["steps"].as_array().unwrap().len(), 2);

    // Filled in like a built-in one.
    let vars = json!({ "vars": { "peer": "bob", "change": "login-bug" } });
    let filled = call("POST", "/api/playbooks/fix-and-ship", vars).await;
    assert_eq!(filled.status, 200, "{}", filled.body);
    assert_eq!(
        filled.json()["text"],
        "// Fix it.\nfix @bob:app Fix login-bug\nok after fix approve @me Ship login-bug?\n"
    );
    let missing = call("POST", "/api/playbooks/fix-and-ship", json!({ "vars": {} })).await;
    assert_eq!(missing.status, 400);
    assert!(missing.body.contains("change"), "{}", missing.body);

    // Saved again: a conflict, unless replaced.
    let again = call("POST", "/api/playbooks", sent.clone()).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(
        again.body.contains("already a playbook 'fix-and-ship'"),
        "{}",
        again.body
    );
    let mut replace = sent.clone();
    replace["replace"] = json!(true);
    replace["description"] = json!("Fix a bug, then ship it");
    let replaced = call("POST", "/api/playbooks", replace).await;
    assert_eq!(replaced.json()["replaced"], true, "{}", replaced.body);
    let book = offered(call("GET", "/api/playbooks", Value::Null).await.json()).unwrap();
    assert_eq!(book["description"], "Fix a bug, then ship it");
    for (body, says) in [
        (
            json!({ "name": "sdlc", "description": "x", "text": text }),
            "built-in",
        ),
        (
            json!({ "name": "odd", "description": "x", "text": "a @{{a b}}:app A" }),
            "isn't a variable",
        ),
        (
            json!({ "name": "odd", "description": "x", "text": "a after nothing @b A" }),
            "doesn't read as a plan",
        ),
        (
            json!({ "name": "odd", "description": " ", "text": text }),
            "description",
        ),
    ] {
        let refused = call("POST", "/api/playbooks", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert!(refused.body.contains(says), "{says}: {}", refused.body);
    }

    // Removed; a built-in one stays.
    let built_in = call("DELETE", "/api/playbooks/sdlc", Value::Null).await;
    assert_eq!(built_in.status, 400);
    let removed = call("DELETE", "/api/playbooks/fix-and-ship", Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(
        call("DELETE", "/api/playbooks/fix-and-ship", Value::Null)
            .await
            .status,
        404
    );
    assert!(offered(call("GET", "/api/playbooks", Value::Null).await.json()).is_none());

    // The page wires the form, and offers a saved playbook with a way to remove it.
    let host = format!("127.0.0.1:{port}");
    let app = request(port, "GET", "/app.js", &host, None, None).await;
    assert!(
        app.body
            .contains(r#"class: "badge neutral pick-saved", text: "Saved""#)
    );
    assert!(app.body.contains(r#"confirm: "Remove playbook""#));
    let builder = request(port, "GET", "/plan-builder.js", &host, None, None).await;
    assert!(
        builder
            .body
            .contains(r#"api("/api/playbooks", { method: "POST""#)
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn plan_draft_refuses_disallowed_models_and_efforts_before_reading_an_issue() {
    let home = tempfile::tempdir().unwrap();
    let planner = Arc::new(Planner::default());
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let host = format!("127.0.0.1:{port}");
    for (body, message) in [
        (
            serde_json::json!({ "issue": 42, "model": "gpt-5.5" }),
            "gpt-5.5 isn't a model allowed here: claude-opus-5.5, planner-1",
        ),
        (
            serde_json::json!({ "issue": 42, "effort": "turbo" }),
            r#""turbo" isn't a reasoning effort: use one of"#,
        ),
        (
            serde_json::json!({ "issue": 42, "effort": "high" }),
            "high isn't a reasoning effort allowed here: low, medium",
        ),
    ] {
        // There is no tracker: a later check would report that instead of the choice.
        let response = request(
            port,
            "POST",
            "/api/plans/draft",
            &host,
            Some(&token),
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(response.status, 400, "{}", response.body);
        assert!(
            response.json()["error"].as_str().unwrap().contains(message),
            "{}",
            response.body
        );
    }
    assert!(planner.prompts.lock().unwrap().is_empty());
    agent.shutdown().await;
}

/// Issue #1891: Plan › Draft takes an existing work item in Azure Boards
/// (`ado:<organization>/<project>#N`) where it takes an issue. One it can't read is refused
/// before a model is asked, by its field (`"field": "issue"`, for the page to say it there),
/// saying plainly why: here no repository of its Azure DevOps project is connected, so no
/// account reaches its Azure Boards. An issue it can't read is refused by the same field.
#[tokio::test]
async fn plan_draft_refuses_a_work_item_it_cant_read_by_its_field_saying_why() {
    let home = tempfile::tempdir().unwrap();
    let planner = Arc::new(Planner::default());
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let host = format!("127.0.0.1:{port}");
    for (issue, why) in [
        (
            serde_json::json!("ado:acme/app#4"),
            "no repository of Azure DevOps project acme/app is connected on profile 'owner', so \
             no account can reach its Azure Boards: connect one of its repositories",
        ),
        (
            serde_json::json!(42),
            "#42 names no repository, and no tracker says which: write ",
        ),
    ] {
        let body = serde_json::json!({ "goal": "Export", "issue": issue, "model": "planner-1" });
        let response = request(
            port,
            "POST",
            "/api/plans/draft",
            &host,
            Some(&token),
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(response.status, 400, "{}", response.body);
        let refused = response.json();
        assert_eq!(refused["field"], "issue", "{refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(why),
            "{refused}"
        );
    }
    assert!(planner.prompts.lock().unwrap().is_empty());
    agent.shutdown().await;
}

const SPEC_DOCUMENT: &str = "# Albums\n\nFR-001: Users can share an album.\n";

/// A Work IQ whose every document is `SPEC_DOCUMENT`, a Markdown spec labelled General.
#[derive(Debug)]
struct SpecDocument;

/// A tool result whose structured content is `content`.
fn structured(content: Value) -> proofkin::workiq::ToolResult {
    proofkin::workiq::ToolResult {
        content: Vec::new(),
        structured_content: Some(content),
        is_error: false,
        ids: proofkin::workiq::RequestIds::default(),
    }
}

#[async_trait]
impl proofkin::workiq::context::WorkContext for SpecDocument {
    async fn retrieve(
        &self,
        _context: &proofkin::workiq::audit::CallContext,
        _query: &str,
        _strategy: &str,
        _capabilities: &[&str],
    ) -> anyhow::Result<proofkin::workiq::ToolResult> {
        anyhow::bail!("this Work IQ only has documents")
    }

    async fn fetch(
        &self,
        _context: &proofkin::workiq::audit::CallContext,
        _entity_urls: &[&str],
    ) -> anyhow::Result<proofkin::workiq::ToolResult> {
        let data = serde_json::json!({
            "name": "Albums.md", "size": SPEC_DOCUMENT.len(),
            "file": { "mimeType": "text/markdown" },
            "sensitivityLabel": { "displayName": "General" },
        });
        let item = serde_json::json!({ "statusCode": 200, "data": data });
        Ok(structured(serde_json::json!({ "results": [item] })))
    }

    async fn fetch_blob(
        &self,
        _context: &proofkin::workiq::audit::CallContext,
        _path: &str,
    ) -> anyhow::Result<proofkin::workiq::ToolResult> {
        let content = data_encoding::BASE64.encode(SPEC_DOCUMENT.as_bytes());
        Ok(structured(serde_json::json!({
            "statusCode": 200, "contentType": "text/markdown", "blobName": "Albums.md",
            "sizeBytes": SPEC_DOCUMENT.len(), "base64Content": content,
        })))
    }
}

#[tokio::test]
async fn plan_mode_imports_a_spec_document_from_sharepoint_through_work_iq() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work(home.path(), Arc::new(SpecDocument)).await;
    let host = format!("127.0.0.1:{port}");
    let path = "/api/playbooks/implement-speckit";
    let link = "https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Albums.md";
    let vars = serde_json::json!({ "spec": link, "peer": "alice" });
    let body = serde_json::json!({ "vars": vars }).to_string();
    let filled = request(port, "POST", path, &host, Some(&token), Some(&body)).await;
    assert_eq!(filled.status, 200, "{}", filled.body);

    // Its requirement is the plan's claim, and it is saved as a topic marked with its label.
    let filled = filled.json();
    let text = filled["text"].as_str().unwrap();
    let claim = "claim: FR-001 Users can share an album.\n";
    assert!(text.contains(claim), "{text}");
    let imported = format!("// Imported from {link}. ");
    assert!(text.contains(&imported), "{text}");
    assert_eq!(filled["knowledge"], serde_json::json!(["spec-albums"]));
    let topic = profile.knowledge().read("spec-albums").unwrap();
    assert_eq!(
        proofkin::knowledge::parse_mark(&topic),
        Some(vec!["General".to_owned()])
    );
    let summary = filled["notes"][0].as_str().unwrap();
    let label = "Its sensitivity label is General";
    assert!(summary.contains(label), "{summary}");

    // A link off SharePoint and OneDrive is refused, in the server's words.
    let vars = serde_json::json!({ "spec": "https://example.com/Albums.md", "peer": "alice" });
    let body = serde_json::json!({ "vars": vars }).to_string();
    let refused = request(port, "POST", path, &host, Some(&token), Some(&body)).await;
    assert_eq!(refused.status, 400);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    let off = "is not a SharePoint or OneDrive link";
    assert!(error.contains(off), "{error}");
    agent.shutdown().await;
}
