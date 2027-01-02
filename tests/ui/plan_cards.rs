// The tests of the cards of plans and their steps in Tasks: what they say and the buttons they
// offer.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Issue #1093, #1198: a queued pull request's plan card shows its place in its repository's
/// merge queue while it runs, and the Merging card's One at a time switch shows its state,
/// "Saving…" while it saves, a refusal inline, and is disabled, saying why, while automatic
/// merges are off (tests/merge_queue.test.cjs, run in node).
#[test]
fn the_plan_card_shows_the_place_in_the_merge_queue() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/merge_queue.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge queue card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2496: a pull request step's card names the base branch's unmet merge rules, GitHub's
/// and Azure Repos', instead of GitHub's required reviews or checks, each conversation a link
/// named with its host; the approvals and code owners still needed; GitHub's merge queue; and
/// the merge method the boss uses, with no bypass button (tests/merge_rules_card.test.cjs).
#[test]
fn the_step_card_names_the_unmet_merge_rules_and_the_merge_method() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/merge_rules_card.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge rules card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1094: a waiting plan's card says what it waits for (and, when it failed, that the
/// plan waits for its owner and why) with Start without waiting; the running plans and open
/// pull requests that change the same files are listed with Run after it, which adds the
/// wait, "Adding…" while it does; the plan check's Run after it fix adds the `wait:` line
/// once, and its Run without waiting fix replaces the `wait:` lines with `wait: off`; an urgent
/// plan that waits for overlapping work says so in its first line, with Start without waiting
/// (#2577) (tests/plan_waits.test.cjs, run in node).
#[test]
fn the_plan_card_shows_its_waits_and_overlaps_with_run_after_it() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_waits.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan wait card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one case of tests/not_a_real_overlap.test.cjs (#2346) in node.
fn not_a_real_overlap_case(case: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/not_a_real_overlap.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(case)
        .output()
        .expect("node must be installed to run the Not a real overlap card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2346: on a waiting plan's card, a wait for an overlap shows under its line the
/// sentence of each step that made it, with its step, this plan's ("Step fix says “…”") or the
/// plan's it waits for ("Plan 1824's step tools says “…”"); a `wait:` line of the plan's own
/// shows none, nor does an overlap of files that both sides' commits change
/// (tests/not_a_real_overlap.test.cjs `sentences`, run in node).
#[test]
fn the_plan_card_shows_under_a_wait_the_sentences_that_made_it() {
    not_a_real_overlap_case("sentences");
}

/// Issue #2346: on a waiting plan's card, each wait for an overlap offers Not a real overlap,
/// the last one beside Start without waiting. It asks the agent to stop that wait alone (POST
/// /api/plans/{id}/waits/not-overlap with that wait), "Clearing…" while it does, and the
/// plan's other buttons stay as they were; once the agent has dropped it, the card still shows
/// the plan's other wait with its sentence, Not a real overlap and Start without waiting, which
/// still stops every wait. A refusal shows in the agent's words
/// (tests/not_a_real_overlap.test.cjs `clear`, run in node).
#[test]
fn not_a_real_overlap_on_the_plan_card_clears_only_that_wait_and_start_without_waiting_stays() {
    not_a_real_overlap_case("clear");
}

/// Runs one case of tests/plan_card.test.cjs (#1171) in node.
fn plan_card_case(case: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_card.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(case)
        .output()
        .expect("node must be installed to run the plan card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1171: several overlaps show on a plan card as one warning line, saying both plans
/// run; its Details say what Run after it does and list each overlap with its Run after it
/// button. Issue #2739: with eleven plans and two pull requests, long paths and files shared
/// with several, the line only counts them and names no file, and View shared files lists each
/// plan or pull request with its files as code, those changed for sure first.
#[test]
fn several_overlaps_show_as_one_line_and_details_list_each_with_run_after_it() {
    plan_card_case("overlaps");
}

/// Issue #5226: a running plan's card offers each action only while the boss says it changes
/// something (two steps left or one, a pull request step or another that runs, one that may wait
/// for room again, a plan that waits, is paused or ended), and each step keeps its own Move….
/// As its last step starts, its overlaps become one line naming what its pull request may
/// conflict with, gone with the last of them.
#[test]
fn a_plans_card_offers_only_the_actions_that_change_something_now() {
    plan_card_case("actions");
}

/// Issue #5226: when the action that has the focus goes from a plan's card, also while its request
/// is being sent, the card's heading has it; a control that stays, or one the person went on to,
/// keeps it, and with no focus on the card none is taken.
#[test]
fn an_action_that_goes_from_a_plans_card_gives_the_focus_to_its_heading() {
    plan_card_case("focus");
}

/// Issue #1171: a plan card's Issue button names the plan's own issue (a step's `issue=`), and
/// the issue the boss keeps its record in (`track:`) shows apart as Plan record #N.
#[test]
fn a_plan_card_names_its_own_issue_and_its_plan_record_apart() {
    plan_card_case("issue");
}

/// Issue #1158: a project plan's card groups its pull requests by repository, in the order
/// the project's changes land, each with how it stands, its pull request and its turn.
#[test]
fn a_project_plans_card_groups_its_pull_requests_by_repository_in_merge_order() {
    plan_card_case("project");
}

/// Issue #4359: the paused line of a plan's card and of a step's says where the pause came from
/// after who paused it, in the agent's words and as plain text even when they hold HTML, and
/// reads as before when the agent doesn't say.
#[test]
fn a_paused_plan_and_step_say_where_the_pause_came_from_as_plain_text() {
    plan_card_case("paused");
}

/// Issue #4359: pausing and resuming a plan or a step from its card in Tasks name the Tasks page
/// in the request (`page`), and a merge hold's request stays as it was.
#[test]
fn pausing_and_resuming_from_tasks_name_the_tasks_page() {
    plan_card_case("page");
}

/// Issue #4569: the card of a step that failed on its answer says why before its details open,
/// and its details give the whole error, both as plain text even when they hold HTML or Markdown.
#[test]
fn a_failed_steps_card_says_why_as_plain_text() {
    plan_card_case("failed");
}

/// Issue #4837: the card of a resumed step says what unfinished work it goes on from, or why it
/// starts over, as plain text even when it holds HTML, and nothing for a step without any.
#[test]
fn a_resumed_steps_card_says_what_kept_work_it_goes_on_from() {
    plan_card_case("kept");
}

/// Issue #4825: a plan's card draws one line from each step to each that waits for it, of a
/// fan-out, a fan-in and a step on its own, and none that others imply, one path a state, behind
/// the chips and hidden from screen readers; so do a team run, a resumed run and its resume.
#[test]
fn a_plans_card_joins_each_step_to_those_that_wait_for_it_and_no_other() {
    plan_card_case("lines");
}

/// Issue #4825: nine columns in a 700 px card stay in one row, scrolled to the running step; an
/// update leaves the card where the person scrolled it, and a step that starts comes into view.
#[test]
fn a_wide_plans_card_is_one_row_scrolled_to_the_step_that_runs() {
    plan_card_case("row");
}

/// Issue #4825: a chip that grows to three lines moves its card's lines, and none crosses a chip.
#[test]
fn a_chip_that_grows_moves_its_cards_lines_and_none_crosses_a_chip() {
    plan_card_case("grows");
}

/// Issue #4825: a chip pointed at or focused brings out its own lines, the rest dimmed in one
/// path more, and keeps the focus and them as its card is made again.
#[test]
fn a_chip_pointed_at_or_focused_brings_out_its_own_lines() {
    plan_card_case("point");
}

/// Issue #4825: of 50 plans of 12 steps only the cards in view are measured and drawn, an update
/// that changes no step, state or size draws nothing, and cards that go are observed no more.
#[test]
fn only_plan_cards_in_view_draw_lines_and_an_unchanged_update_draws_none() {
    plan_card_case("many");
}

/// Issue #4825: at 390 px a plan's card lists its steps in the order they run, each with the steps
/// it waits for in visible words, with no drawing and nothing to scroll sideways; its pane made
/// wider and narrower again changes the form, keeps the focus and leaves no old drawing.
#[test]
fn a_narrow_plans_card_lists_its_steps_with_what_each_waits_for() {
    plan_card_case("narrow");
}

/// Issue #4825: by keyboard only, Tab goes through a plan's steps in the order they run; each
/// chip shows its focus ring clear of the card's edges and brings out its lines, and its actions
/// follow it.
#[test]
fn tab_goes_through_a_plans_card_in_the_order_its_steps_run() {
    plan_card_case("keyboard");
}

/// Issue #4825: a chip's name says the steps it waits for, those its lines come from and none
/// they imply, and a step that waits for none says nothing about it.
#[test]
fn a_plans_chip_says_the_steps_it_waits_for_to_a_screen_reader() {
    plan_card_case("words");
}

/// Issue #1309: a running step's card offers Move to…, whose dialog says its peer stops it
/// first (and that a pull request step's open pull request is taken over where it goes) and
/// sends the reason given; Pause step while a pull request step's round runs asks first and
/// says that round stops, and Resume step goes on (tests/step_move.test.cjs, run in node).
#[test]
fn a_running_steps_card_moves_it_and_pausing_a_round_asks_first() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_move.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step move card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1309: a plan's card offers Move to… for its steps that haven't ended, and a peer's
/// card Move its steps to… for every plan step on it; the Move dialog says running steps stop
/// first, leaves out the peer itself, sends where to and why to the API, and shows a refusal
/// in the server's words (tests/group_move.test.cjs, run in node).
#[test]
fn a_plans_and_a_peers_cards_move_their_steps() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/group_move.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the group move card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1600: the Move dialog for a running step asks the boss how far it got and says so
/// (its attempt or a pull request step's round, the model's tool calls and edits, the check it
/// runs), what moving it now drops (a review or CI-fix round's uncommitted changes go with it,
/// a conflict round's don't) and what waiting does; its primary button moves it when its
/// attempt (or round) ends, beside Move now, and between rounds it only moves now. A refusal
/// shows in the server's words, and an answer for a dialog opened since is dropped
/// (tests/move_so_far.test.cjs, run in node).
#[test]
fn the_move_dialog_says_how_far_a_running_step_got_and_moves_it_now_or_when_its_attempt_ends() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/move_so_far.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Move dialog tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1125, #1198: a pull request step's card says its merge is held, by whom and since
/// when, and whether it is ready; it offers Hold merge ("Holding…" while it asks) next to Pause
/// step, and once held, Release hold… in the notice of the hold, not in Hold merge's place: it
/// asks first, Cancel releases nothing, and it says "Releasing…" while it asks. With every merge
/// held each card says so (tests/merge_holds.test.cjs, run in node).
#[test]
fn a_step_card_holds_its_merge_and_releases_it_from_the_hold_notice_after_asking() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/merge_holds.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge hold card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn a_review_wait_shows_its_threads_and_actions_until_the_step_reports_them_handled() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/review-needs.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .output()
        .expect("node must be installed to run the review wait tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #3040: a pull request step whose `.proofkin/` change the boss left to its owner shows
/// the files and the diff on its card as plain text, counts under Needs you, and offers Merge as
/// owner…, which names the files and asks first: Cancel and Escape send nothing, and OK posts
/// the files and the diff's hash. A refusal shows on the card in the server's words until the
/// diff changes; once approved, the card says the pull request waits its turn in the merge
/// queue (tests/owner-merge.test.cjs, run in node).
#[test]
fn a_proofkin_change_left_to_its_owner_shows_its_diff_and_merges_as_owner_after_asking() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/owner-merge.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge as owner card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2540: a plan card's step buttons say "step" once in their accessible names ("Hold
/// step review", "Pause step ship", "Stop step fix", "Resume step docs"), and Hold merge stays
/// "Hold merge step ship" (tests/step_button_names.test.cjs, run in node).
#[test]
fn the_plan_cards_step_buttons_say_step_once_in_their_accessible_names() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_button_names.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step button name tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan's resumes show inside its card (a second resume inside the first), titled with how
/// they started; the outer card sums up the newest run; an earlier run's failed step shows
/// resumed, linking to the run that took it up; an earlier run has no Resume…, only one
/// "Resumed in plan N" link to the run that resumed it, running or done, and only the newest
/// offers Resume… once it stopped; a pending automatic resume says when,
/// which try and why, with Resume now, which two quick clicks start once. Before the evidence
/// runs are read (#3182), the state's run links keep a resumed run from offering Resume…
/// (tests/plan_family.test.cjs, run in node).
#[test]
fn a_plans_resumes_nest_in_its_card_and_only_the_newest_run_offers_resume() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_family.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan family tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs section `section` of tests/plan_goes_on.test.cjs in node (#2785).
fn plan_goes_on_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_goes_on.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), format!("ok: {section}"));
}

/// Issue #2785: a stopped plan whose work goes on in another plan leads its card with that
/// plan, linked: "Its work goes on in plan 20" for the run that resumed it, and "Its work was
/// done in plan 41 · pull request #9" for the plan the tracker says superseded its run, linked
/// to that plan's card, or to its run once it isn't listed. How it stopped is history under it
/// ("Earlier, b was cancelled by you at …"), never a "Cancelled by you." line of its own.
#[test]
fn a_stopped_plans_card_leads_with_the_plan_its_work_goes_on_in() {
    plan_goes_on_cases("goes-on");
}

/// Issue #2785: a stopped plan whose work goes on nowhere still says "Cancelled by you." under
/// its summary, and nothing about another plan, even with other runs superseded.
#[test]
fn a_stopped_plan_with_no_successor_still_says_it_was_cancelled() {
    plan_goes_on_cases("nowhere");
}

/// Issue #2785: a failed plan whose issue a later plan's pull request fixed leads its card with
/// "No longer needed: #2698 fixed by plan 90 (#2707)", each linked, isn't counted in Needs you,
/// and its Resume… asks first, naming the plan that did the work. Issue #2975: one with an
/// issue still to do says "#2698 finished by plan 90 (#2707); still to do: #2699", stays in
/// Needs you, and its Resume… doesn't ask.
#[test]
fn a_failed_plan_another_plan_fixed_is_no_longer_needed_and_leaves_needs_you() {
    plan_goes_on_cases("unneeded");
}

/// Issue #2534: a plan that builds on a run's work, started with base= or with Build on it…,
/// shows on the run's card as "Continued in plan N" with its state and a link, its own card
/// says which run it builds on, linked back, and while it runs Resume… and Try again on the
/// run's card ask first, and Clear finished keeps the run's family until it ends
/// (tests/plan_builds_on.test.cjs, run in node).
#[test]
fn a_plan_built_on_a_runs_work_shows_on_the_runs_card_linked_both_ways() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_builds_on.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan builds-on tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Plan step badges and chips name and color waits, with text contrast in both themes.
/// Pull request cards show when the wait began and the last maintenance round's report, and
/// list the review threads their rounds leave for a person (#1213); a model's activity shows
/// only while one works (tests/step_waits.test.cjs, run in node).
#[test]
fn pull_request_step_cards_say_whether_they_run_or_wait_and_since_when() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_waits.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A step card's progress line says how long its text has gone on and, for a check, how long
/// it usually takes on its member, the whole check again for the fails-without-the-change
/// phase; past twice that and 10 minutes over, it warns in the warning style; without history
/// only the elapsed time shows (tests/progress_time.test.cjs, run in node).
#[test]
fn step_progress_lines_say_how_long_a_check_runs_and_warn_when_it_runs_long() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/progress_time.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of tests/plan_priority.test.cjs (#1839) in node: a plan's priority and its
/// steps' places in line in Tasks (ui/plan-priority.js), on app.js's own Tasks pane.
fn plan_priority_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_priority.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan priority tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1839: the page reads a plan's priority from its steps' tasks (normal when they say
/// none, or one it doesn't know) and where a step waits for room: in the boss's line, as its
/// card's `line` says, or queued at a peer, as that peer's queue says, above its plan's priority
/// once it waited past the limit; and says each place as the agent does.
#[test]
fn the_page_reads_a_plans_priority_and_where_its_steps_wait_for_room() {
    plan_priority_cases("helpers");
}

/// Issue #1839: a plan's card in Tasks shows its priority beside its title while it runs or
/// waits, urgent and high on a badge, and offers Priority, a menu of the four with the plan's
/// checked, which sends POST /api/plans/{id}/priority: "Saving…" while it does, the answer in a
/// toast, a refusal under the card's head, the focus back on the menu; the list isn't drawn again
/// under the open menu.
#[test]
fn a_plans_card_in_tasks_shows_its_priority_and_its_priority_menu_changes_it() {
    plan_priority_cases("card");
}

/// Issue #1839: a step's card in Tasks says where it waits for room and its place ("3rd in line on
/// belton-devbox", "1st in line for #devs", "1st of your steps in line on old-peer"), and that it
/// moved up a priority for waiting long; nothing once it runs.
#[test]
fn a_queued_steps_card_in_tasks_shows_its_place_and_that_it_moved_up_for_waiting_long() {
    plan_priority_cases("line");
}

#[test]
fn step_cards_offer_the_right_retry_or_link_to_the_resumed_run() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_retry.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step retry tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A pull request step's card offers **Address review comments** while its handling of the
/// review threads doesn't go on by itself (#1388), beside its other action, and the button
/// asks the step through `POST /api/pr/address-reviews`, saying "Asking…" meanwhile, the
/// server's answer as a toast and its refusal inline. The cases
/// (tests/address_reviews.test.cjs) run in node on ui/app.js's own functions.
#[test]
fn the_pull_request_card_offers_address_review_comments_while_its_review_handling_stopped() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/address_reviews.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Address review comments tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A pull request step's card offers **Try the merge again** only while the boss left its
/// merge to its owner, and the button asks the boss through `POST /api/pr/merge`, saying
/// "Merging…" meanwhile and the server's refusal inline (#1132). The cases
/// (tests/merge_retry.test.cjs) run in node on ui/app.js's own functions.
#[test]
fn try_the_merge_again_shows_only_on_a_merge_left_to_its_owner() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/merge_retry.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge retry tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A running pull request step's card says what its pull request still needs approved and
/// by whom (#1126): the approvals required and given, each code-owned path's owners or who
/// approved it, when they were asked (a time titled with its stamp), stale approvals, the
/// last push, who couldn't be asked and what couldn't be read, or GitHub's decision. The
/// cases (tests/approvals.test.cjs) run in node on ui/app.js's own functions.
#[test]
fn the_pull_request_card_shows_what_it_still_needs_approved_and_by_whom() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/approvals.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the approvals line tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A step's activity log (#2783): its card shows its latest 3 events, newest last, while it
/// runs and once it ended, with an Activity… button; the dialog shows the log by round and
/// attempt, newest first and only it open, with its newest 20 lines and the earlier ones folded
/// behind a control that counts them and the lines left out over the 200-line cap, an older
/// attempt folded to its summary. Drawn again as the log grows, it keeps the folds you opened
/// and the one you were on, has no live region, and closed gives the focus back to the button,
/// found again on its redrawn card. The cases (tests/step_activity.test.cjs) run in node on
/// the small fake page of tests/fake-page.cjs.
#[test]
fn a_steps_card_shows_its_latest_events_and_activity_shows_its_log_by_round() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_activity.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step activity tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A failed step while its run goes on (#2961): its card says when an automatic resume tries
/// it again, with no action; offers Try again when the run stops, whose Resume… dialog in
/// queue mode sends the step, how it goes on and its time to POST /api/runs/ID/queued-resume;
/// and once queued names the steps it waits for and what runs then, with Cancel retry
/// (DELETE). Its plan leaves Needs you, and its count, while an automatic or queued resume
/// follows each failed step. The cases (tests/queued_retry.test.cjs) run in node on the small
/// fake page of tests/fake-page.cjs.
#[test]
fn a_failed_step_says_how_it_goes_on_while_its_run_goes_on_and_leaves_needs_you() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/queued_retry.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the queued retry tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Try again now (#2962): a failed step whose run goes on, which its timeout cancelled after
/// it made progress (`retry.now`), offers Try again now, with twice its time, next to Try
/// again when the run stops; it POSTs /api/runs/ID/steps/STEP/retry-now, busy meanwhile, and
/// shows the agent's refusal on the card in its words. A step that failed its check doesn't
/// offer it. The page waits for a late answer (#4431); when the run hasn't taken the ask yet,
/// or the page stopped waiting or lost the connection, the card says so, without the button,
/// until the step's state changes. The cases (tests/retry_now.test.cjs) run in node on the small
/// fake page of tests/fake-page.cjs, with a fake clock.
#[test]
fn try_again_now_shows_for_a_timed_out_step_asks_the_agent_and_shows_its_refusal() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/retry_now.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Try again now tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A step's card in Tasks and on the plan graph says why the boss sent it where it runs or
/// ran (#1943), once its peer's progress says other things: a queued step moved off a member
/// whose connection dropped, a pinned step moved to a squad after its grace, a member skipped
/// before its usual absence, and a step run again with more time after its timeout cancelled
/// it while it merged; never what its progress or note says already. A fan-in that timed out
/// (#3830) says on a line of its own which model it runs again on, or why it stays on its light
/// one, and how many files its merge left conflicted. A running step's progress
/// line says each fact once (#2783): #2704's CI fix 3 after its move says moved by you once,
/// with its round, attempt, checks in short and peer in one line. The cases
/// (tests/step_placed.test.cjs) run in node on the small fake page of tests/fake-page.cjs.
#[test]
fn a_steps_card_says_why_the_boss_sent_it_where_it_runs() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_placed.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step placement tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan step's card in Tasks and on the plan graph says what became of it when the boss
/// restarted while its run waited for it at a peer (#1991): sent again to that peer; resumed
/// automatically as new work after its peer stopped it with "no longer waits for it"; or not
/// sent again, as a warning, and why. Neither says what its progress or note says already. The
/// cases (tests/step-restart.test.cjs) run in node on the small fake page of
/// tests/fake-page.cjs.
#[test]
fn a_steps_card_says_what_became_of_it_when_the_boss_restarted() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step-restart.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step restart tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
