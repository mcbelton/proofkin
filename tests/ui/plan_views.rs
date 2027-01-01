// The tests of the views that draw plans: a plan's graph, summary, timeline, table and layout, and
// the Plans view of them all.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Runs one section of the plan graph's cases (tests/plan_graph.test.cjs) in node, which
/// loads ui/plan-text.js, ui/plan-layout.js, ui/plan-summary.js and ui/plan-graph.js after
/// app.js's functions (tests/app-loader.cjs), as the page does, on the small fake page of
/// tests/fake-page.cjs.
fn plan_graph_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_graph.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan graph's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan's text gives its graph: a node per step with its kind (model, squad, approval,
/// pull request, team, availability, Microsoft 365), where it runs, its model (its own or
/// the plan's, none for a sign-off, team or pull request step) and checks; an arrow per
/// `after`, and an `apply` as one "apply" arrow. Laid out for the plan view, its pull request
/// step with the steps that lead to it is a part, in layers left to right, the steps that can
/// run at once stacked in one; only the arrows no other path implies are drawn, solid for an
/// apply and dotted for an after, and each card says its kind and who runs it. A playbook's
/// plan draws too.
#[test]
fn the_plan_graph_draws_after_apply_approval_team_and_pull_request_steps_from_the_plan_text() {
    plan_graph_cases("text");
}

/// A 30-step plan, with a wide fan-out, joins and applies, is drawn at 100% and never shrunk:
/// as wide as its view, growing downward to scroll, no two cards overlapping, every card
/// inside the drawing, each arrow the layout draws drawn, and no text under 12 px.
#[test]
fn the_plan_graph_lays_out_a_30_step_plan_without_overlapping_nodes() {
    plan_graph_cases("large");
}

/// A running plan's steps (as GET /api/tasks gives them) show their status on their cards, as
/// an icon, a color stripe and words, and in their accessible names in words: waiting (for
/// the steps before it, or on GitHub), running with its activity, paused, done, failed,
/// skipped, cancelled, and resumed in the plan that runs it again; each card says its kind and
/// who runs it. Its parts' headers say their number and title, progress and pull request; its
/// issue and pull request link out, and Enter or a click shows the step's task. Drawn again as
/// the steps move on, focus stays on its step, or on the link it was on: a step's issue or pull
/// request, or a part's pull request.
#[test]
fn a_running_plans_statuses_show_on_its_graph_nodes() {
    plan_graph_cases("live");
}

/// Tab goes through the graph's steps in plan order and the arrow keys follow its arrows; the
/// plus key zooms in, 0 goes back to 100% and minus never goes under it; the plan check's
/// problems mark their steps, in words on their cards; the table view lists the same steps and
/// stays chosen when the graph is drawn again.
#[test]
fn the_plan_graph_is_keyboard_navigable_and_has_a_table_view() {
    plan_graph_cases("keys");
}

/// Every label of the plan graph (names, kinds, statuses, marks, problems, part headers and
/// links) has no outline (#1168).
#[test]
fn the_plan_graphs_labels_have_no_outline() {
    plan_graph_cases("labels");
}

/// Plan 698's shape (19 steps in three parts) as a running plan's graph at 760 px (#1399): Tab
/// goes to part 1's header and its steps in plan order, then to the folded parts' headers;
/// the arrow keys follow the arrows onto the next row where they wrap, and into the next part
/// once Expand all opens it; Enter or a click opens a step's task; each card's accessible name
/// says its status in words; Enter on a part's header folds it and a click opens one. As the
/// plan moves on, a part with the focus in it stays open until the focus leaves, and each
/// header says its number and title, its progress ("5/6 done") and how its pull request
/// stands (merged; open with CI failing), linking to it.
#[test]
fn the_plan_graph_goes_through_plan_698_in_plan_order_across_wrapped_rows_and_opens_tasks() {
    plan_graph_cases("wrap");
}

/// Hovering or focusing a step of plan 668's shape (#1399: 7 arrows drawn, 15 implied ones
/// hidden) shows its implied arrows and lists each with the path that implies it, and lights
/// up the steps it waits for and those that wait for it, with its arrows, dimming the rest;
/// Show every dependency shows and lists all 15.
#[test]
fn hovering_a_step_of_plan_668_shows_its_implied_arrows() {
    plan_graph_cases("implied");
}

/// No card of the plan graph cuts its name or its kind and who runs it (#1399), at 150, 320,
/// 760 or 1440 px: a long name and a long target wrap onto as many lines as they need, no
/// text is under 12 px or past its card's edges, each card's status is in words beside its
/// icon, and a view narrower than a card scrolls sideways.
#[test]
fn no_plan_graph_card_cuts_its_name_or_its_kind_and_who_runs_it() {
    plan_graph_cases("whole");
}

/// A running plan's graph cards say how each step runs (#1399), from its task's card: a
/// running step the peer it runs on, its attempt (2 of 3), how long it has run (kept up as
/// time passes) and what it is doing now, under its status's words; a done one the peer it ran
/// on (a sign-off, who approved it) and how long it took; a failed one why, from its card or
/// the first line of its error, with how each of its checks ended. Its accessible name says
/// the same, and each card is as tall as its lines.
#[test]
fn a_plan_graph_card_says_where_its_step_runs_its_attempt_how_long_and_why_it_failed() {
    plan_graph_cases("status");
}

/// Issue #2884: a step's card on the plan graph shows a check its worker signed as not
/// affected by its change as "clippy: not affected (Markdown only)", on a line of its own in
/// its own style and in its accessible name, never as passed; a forced check, one `force=` adds
/// that `verify=` doesn't list too, shows as passed or failed like any other.
#[test]
fn a_plan_graph_card_shows_checks_not_affected_apart_and_forced_checks_as_passed_or_failed() {
    plan_graph_cases("unaffected");
}

/// Issue #3833: a pull request that opened with a check left to CI warns of it on its plan graph
/// card while it waits, in its accessible name too; once it ended, its checks say so instead.
#[test]
fn a_waiting_pull_requests_plan_graph_card_warns_of_the_check_it_left_to_ci() {
    plan_graph_cases("opening");
}

/// A waiting step's card on the plan graph says what it waits for (#1399), for each kind of
/// wait: the plan's wait: issues and whether each is open, and the plans it waits for (or that
/// it waits for you); the steps before it that haven't ended; its owner's pause of the step or
/// the plan; a free slot on its peer, or what its peer's machine holds it for in the words of
/// the peer's badge (#4247); CI, a person, the merge, GitHub, a sign-off's approver
/// (or you) and the steps a sign-off sent back; each with how long it has waited where that is
/// known, its waiting icon, and the same in its accessible name.
#[test]
fn a_waiting_plan_graph_card_says_what_it_waits_for() {
    plan_graph_cases("waits");
}

/// A pull request step's card on the plan graph says how its pull request stands (#1399): not
/// open yet, open with CI passing, failing or running, merged, or closed without merging, on
/// its link, whose accessible name says it too; none opened by a step that ended. The card's
/// accessible name and its part's header say the same.
#[test]
fn a_pull_request_steps_graph_card_says_how_its_pull_request_stands() {
    plan_graph_cases("pulls");
}

/// Issue #2468: a resumed plan's reused pull request step, whose pull request merged in the
/// run it resumes, links to that pull request on its card and its part's header, saying it
/// merged, and neither says it isn't open yet. One whose record kept no pull request links
/// nowhere and says how it ended.
#[test]
fn a_reused_pull_request_steps_card_and_part_header_link_the_pull_request_it_merged() {
    plan_graph_cases("resumed");
}

/// Each plan graph card says what its step does (#1399): the first sentence of its task on two
/// lines at most, the whole task under the card on focus and on hover (the pointer can move
/// onto it, Escape hides it without closing the dialog) and as the card's description; its
/// checks as asked, going and ended; and its model and effort, saying which are defaults and
/// whose, in a running plan and in the plan editor. Each card is as tall as its lines, with
/// nothing cut, at 150, 320, 760 and 1440 px.
#[test]
fn a_plan_graph_card_shows_what_its_step_does_its_checks_and_its_model_and_effort() {
    plan_graph_cases("details");
}

/// A plan graph's drawing is no taller than what it draws (#1395): a one-step plan's is its
/// card and the margins over and under it, and a row of steps in a chain ends at the row's
/// lowest card and its margin, while an arrow that goes under the row (an implied one too)
/// keeps the room it takes; wrapped onto rows, it ends at the last row. Its canvas is told how
/// tall the drawing is (--pg-drawn), at 100% and zoomed in.
#[test]
fn a_one_row_plans_graph_is_no_taller_than_its_row() {
    plan_graph_cases("fit");
}

/// Issue #2332: as the clock moves on, a running plan's graph changes its running steps' times
/// in place every 30 s: a tick changes the time on its card where it is, its accessible name
/// too, every element of the drawing and the focus kept. Only the view that shows is drawn: the
/// table waits while the graph shows, and the graph while the table does, each drawn with the
/// latest as it shows.
#[test]
fn a_plan_graph_tick_changes_its_times_in_place_and_only_the_view_shown_is_drawn() {
    plan_graph_cases("tick");
}

/// Runs one section of the plan view's summary strip cases (tests/plan_summary.test.cjs,
/// #1399) in node, which loads ui/plan-text.js, ui/plan-layout.js, ui/plan-summary.js and
/// ui/plan-graph.js after app.js's functions (tests/app-loader.cjs), as the page does, on the
/// small fake page of tests/fake-page.cjs.
fn plan_summary_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_summary.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan summary strip's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A running plan's graph has a summary strip over it (#1399) with one segment per step, in
/// plan order, colored by its status as the cards' stripes are, with its status's icon, and
/// named with its step and its status in words as its card says it. Tab goes to one segment,
/// and the arrow keys, Home and End move along them; a click goes to its step's card, opening
/// its folded part, from the table too. Drawn again as the plan moves on, the segments change
/// in place and keep the focus. The plan editor's graph and a saved run's have no strip.
#[test]
fn the_plan_summary_strip_has_a_segment_per_step_by_status_that_goes_to_its_step() {
    plan_summary_cases("segments");
}

/// The summary strip counts a running plan's steps by status, in words, each count with its
/// status's swatch; it names the running steps with where they run, and says when the plan
/// started, or how long it took once it ended (#1399).
#[test]
fn the_plan_summary_strip_counts_the_steps_by_status_and_says_when_the_plan_started() {
    plan_summary_cases("counts");
}

/// The summary strip shows a plan's wait: lines as chips (#1399): the issue or plan each
/// waits for, whether the issue is open, and the plan that works on it with its progress;
/// one that waits for you, one met and one its owner started the plan without say so.
#[test]
fn the_plan_summary_strip_shows_the_plans_wait_lines_as_chips() {
    plan_summary_cases("waits");
}

/// Runs one section of the plan view's Timeline cases (tests/plan_timeline.test.cjs, #1399) in
/// node, which loads ui/plan-text.js, ui/plan-layout.js, ui/plan-summary.js,
/// ui/plan-timeline.js and ui/plan-graph.js after app.js's functions (tests/app-loader.cjs), as
/// the page does, on the small fake page of tests/fake-page.cjs.
fn plan_timeline_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_timeline.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan Timeline's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A running plan's graph offers a Timeline view between Graph and Table (#1399), loaded from
/// ui/plan-timeline.js before the plan graph; the arrow keys go round the three. It has one row
/// per step, folded parts' too, grouped by the layout's parts, each headed with its number,
/// title and progress, in plan order; a plan of one part has no headings. It stays chosen as
/// the plan moves on, and the plan editor's graph offers the graph and the table only.
#[test]
fn the_plan_timeline_tab_shows_a_row_per_step_grouped_by_part_in_plan_order() {
    plan_timeline_cases("rows");
}

/// Each step's bar on the plan's Timeline runs from when it started to when it ended, or to
/// now while it runs (#1399), in its status's color as its card's stripe is (done, failed,
/// running), labeled in words with its status, its peer and how long it took, and why it
/// failed; the waits its agent recorded for a free slot, CI or a person are striped on it,
/// apart from its work, and said in words.
#[test]
fn the_plan_timeline_draws_each_steps_bar_by_status_with_its_waits_apart_from_its_work() {
    plan_timeline_cases("bars");
}

/// While a plan runs, its Timeline has a line for now in every row, where the running steps'
/// bars end (#1399), and keeps up as time passes while it shows; once the plan ended there is
/// none, and the Timeline ends when the plan did.
#[test]
fn the_plan_timeline_has_a_line_for_now_where_the_running_bars_end() {
    plan_timeline_cases("now");
}

/// A step that hasn't started says on the plan's Timeline what it waits for (#1399): the steps
/// before it, its owner's pause of it or of the plan, the plan's wait: lines (whether each
/// issue is open, and one that waits for you), or only to start; a skipped or cancelled one
/// says so. A step under way that only waits has its bar, with its wait striped on it.
#[test]
fn the_plan_timeline_says_what_the_steps_not_started_wait_for() {
    plan_timeline_cases("waiting");
}

/// Runs one section of the plan graph's Table cases (tests/plan_table.test.cjs, #1399) in node,
/// which loads ui/plan-text.js, ui/plan-layout.js, ui/plan-summary.js, ui/plan-timeline.js and
/// ui/plan-graph.js after app.js's functions (tests/app-loader.cjs), as the page does, on the
/// small fake page of tests/fake-page.cjs, and applies ui/app.css's rules to what it draws.
fn plan_table_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_table.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan table's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The plan graph's Table tab keeps step names whole on one line in its Step and Depends on
/// columns (#1399): each name (own-status) is a text of its own that ui/app.css doesn't let
/// wrap, at its hyphen or anywhere, with commas between names where a cell may wrap; Depends on,
/// what a step runs after and the step it applies (#1539), marks the one it applies with an
/// "(applies)" of its own, last where it doesn't run after it too; in a running plan's table,
/// the plan editor's and a saved run's.
#[test]
fn the_plan_table_keeps_step_names_whole_on_one_line_in_step_and_depends_on() {
    plan_table_cases("names");
}

/// The plan graph's Table tab shows each step's model and reasoning effort as they resolve
/// (#1399): its own, the plan's, its agent's or its peer's, a default saying so
/// ("claude-opus-5.5 · high (default)"), each whole on one line; else the model its peer said
/// did the work, or the effort alone while the model isn't known; "—" for a step that runs no
/// model. The plan editor's table shows those the plan's text gives, and a saved run's the
/// model each ran with.
#[test]
fn the_plan_table_shows_each_steps_resolved_model_and_effort() {
    plan_table_cases("models");
}

/// The plan graph's Table tab wraps a status and a problem between their words only, each word
/// whole on one line (#1395): a step's or a peer's name in them (running on builder-two, its
/// branch draft-login-form) never wraps at its hyphen, while a run of over 48 characters without
/// a space may still break.
#[test]
fn the_plan_tables_status_and_problems_keep_each_name_whole_on_one_line() {
    plan_table_cases("words");
}

/// The plan graph's Table tab fits (#1399): it scrolls in its own box, a region named by its
/// caption that Tab stops on, its header row and Step column kept in view; every cell stays a
/// table cell, so nothing spills past its row; a status shows in full, wrapping between its
/// words; its links are an icon button named for what it does, at least 24 px square, and the
/// step's issue and pull request by number, each opening a new tab; drawn again as the plan
/// moves on, the control that had the focus has it again.
#[test]
fn the_plan_table_scrolls_in_its_own_box_with_its_step_column_in_view_and_compact_links() {
    plan_table_cases("fit");
}

/// The plan editor's Graph tab draws the plan view (#1399) from the plan's text, and again as
/// the text changes: a card per step with its name, what it does, its kind and who runs it and
/// its checks, in parts with headers, its arrows solid for an apply and dotted for an after,
/// with no status (no stripe's color, icon or words on a card nor in its name, the parts
/// counting their steps, no summary strip, no Timeline, no Status column). Its keys work as
/// before: the first step has the focus, Right follows an arrow, Enter edits the step in the
/// side panel and Escape there goes back to it, not out of the editor.
#[test]
fn the_plan_editors_graph_tab_draws_the_plan_view_from_its_text_with_no_status() {
    plan_view_places_cases("editor");
}

/// A plan card's View graph opens the running plan's view (#1399), titled as its card is: each
/// step's status as an icon, a stripe and words, the running part open, the summary strip and
/// the Graph, Timeline and Table tabs, in a dialog that uses the window, up to about 1400 px
/// wide and as tall as a dialog may be, the Timeline's or the table's box filling it and the
/// drawing's canvas as tall as the drawing up to that room (#1395), each scrolling in itself (a
/// region Tab stops on) without shrinking to a sliver. Its keys work as before: it
/// opens on the first step, Right follows an arrow, Enter shows the step's task and Escape
/// closes it, back on View graph. Another plan in its place starts with its parts as the layout
/// opens them.
#[test]
fn view_graph_opens_a_running_plans_view_with_its_strip_and_tabs_in_a_dialog_using_the_window() {
    plan_view_places_cases("dialog");
}

/// View graph is drawn again as the run changes (#1399), from each task the agent sends: its
/// cards' statuses and what they do now, the summary strip's segments (in place), the parts'
/// progress, the Timeline's rows and the table's statuses, keeping the view chosen, the part
/// opened and the focus on its step; another plan's step changing leaves it as it is.
#[test]
fn view_graph_is_drawn_again_as_the_run_changes() {
    plan_view_places_cases("live");
}

/// A playbook's View graph draws the plan view (#1399) of its plan, its variables filled in,
/// with no status, in the same dialog as a running plan's: its parts, its kinds and who runs
/// each step, its arrows, no summary strip and no Timeline. Its keys work as before, and Escape
/// goes back to View graph in the playbook's details, which no longer say "null".
#[test]
fn a_playbooks_view_graph_draws_the_plan_view_of_its_plan_with_no_status() {
    plan_view_places_cases("playbook");
}

/// An evidence run's report draws the plan view (#1399) of its steps, named by its run, each
/// with how it ended as an icon, a stripe and words, the part with the failed step open, and no
/// summary strip or Timeline; another run opened in its place starts with its parts as the
/// layout opens them.
#[test]
fn an_evidence_runs_report_draws_the_plan_view_of_its_steps() {
    plan_view_places_cases("run");
}

/// View graph gives plan 698's graph most of its dialog (#1539). In a 1024 × 768 window, as it
/// opens (its first step focused, that step's implied arrows listed under the drawing in the
/// canvas, where they take none of its room), under the dialog's heading, the summary strip and
/// the toolbar, the graph's own viewport takes at least 55% of the dialog's 704 px, and the
/// Timeline's and the table's boxes take as much and the legend's line too (at 1440 × 900 as
/// well). The fake page lays nothing out, so the case measures heights as ui/app.css lays the
/// dialog out, the dialog as wide as a browser makes it (973 px, the page's scroll bar and a
/// modal dialog's margin left out): each box from its rules, flex columns giving the item that
/// grows the room left (and one as tall as what it holds no more than that room), and text at a
/// fixed width per character. The strip keeps its 19
/// segments on one row (one that doesn't fit scrolls sideways) and its counts, running step,
/// wait and time on one line where they fit; the legend in short shows on one line while it
/// fits and hides where it doesn't; and no paragraph that explains the view shows until How to
/// read this is opened.
#[test]
fn view_graph_gives_plan_698s_graph_most_of_a_1024_by_768_dialog_with_explanations_closed() {
    plan_view_places_cases("room");
}

/// View graph's How to read this (#1539), a button of the view's toolbar, opens and closes what
/// explains the view (what it shows, the legend in full, what each card says and the keys) under
/// the toolbar: closed at first, it keeps the focus and stays open as the plan moves on. Open or
/// closed, they describe the drawing to screen readers (its aria-describedby names them), and
/// the dialog doesn't say them again.
#[test]
fn view_graphs_how_to_read_this_opens_and_closes_the_explanations_describing_the_view() {
    plan_view_places_cases("help");
}

/// View graph's table fits plan 698 in a 1024 × 768 window without scrolling sideways (#1539).
/// For its shape (19 steps in three parts, 13 running after the step whose work they apply, none
/// setting a model), one Depends on column says what each step runs after and the step it
/// applies ("account (applies)"), there is no Model column until a step sets a model, and a
/// status wraps in a narrower column. The fake page lays nothing out, so the case measures the
/// table's least width as a browser lays a table out: each column as wide as its widest cell's
/// longest run of text that can't wrap, with its padding, at a fixed width per character that is
/// wider than a browser's fonts; the table is no wider than its box less a scroll bar, in a
/// dialog as wide as a browser makes it (973 px, the page's scroll bar and a modal dialog's
/// margin left out).
#[test]
fn view_graphs_table_fits_plan_698_in_a_1024_px_window_without_scrolling_sideways() {
    plan_view_places_cases("table");
}

/// View graph fits a one-row plan (#1395): a plan of one step, waiting, in a 1024 × 768 window,
/// sits in a canvas as tall as its drawing and the canvas's border (it sat in one 468 px tall),
/// the drawing its card and the margins around it, though the dialog has more room, which the
/// table's box fills; in a window too short for it the canvas still shows the whole drawing,
/// and at 1440 × 900 it is the same. It is laid out for the dialog's own width from its first
/// drawing, the dialog opening before its graph is drawn: never for the width it takes while
/// hidden (#1676). The fake page lays nothing out, so the case measures
/// heights as ui/app.css lays the dialog out (see the 698 case above), the drawing's height
/// from its own style and the canvas's least height from the --pg-drawn the plan graph sets.
#[test]
fn view_graph_fits_a_one_row_plans_canvas_to_its_drawing() {
    plan_view_places_cases("fit");
}

/// Issue #2309: a plan whose steps run in parallel, joined by a fan-in (`apply=a,b`), in the
/// plan editor's Graph tab, a running plan's View graph and an evidence run's report: the steps
/// it joins stacked in one layer, each card saying which runs in parallel with it, the fan-in's
/// card naming each step it applies, in order, with a solid arrow from each, and the table, the
/// legend and How to read this saying so. Joined to one step again in the Builder, the plan
/// looks as a plan without a fan-in does.
#[test]
fn the_plan_view_shows_parallel_steps_and_the_fan_in_that_joins_them() {
    plan_view_places_cases("fanin");
}

/// Runs one section of the plan view layout's cases (tests/plan_layout.test.cjs, #1399) in
/// node, which loads ui/plan-layout.js after app.js's functions (tests/app-loader.cjs), as the
/// page does, and measures text with a fixed width per character.
fn plan_layout_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_layout.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan layout's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Plan 698's shape (19 steps in three parts, each ending in a pull request step) laid out for
/// the plan view at 760 and 1440 px wide: the three parts in plan order, each a pull request
/// step with the steps that lead to it; part 1 open and parts 2 and 3 folded to their headers
/// while part 1 runs, a finished part folded and the next one open, every part open in a plan
/// that isn't running, Expand all and the user's own choices; the layers wrapped onto rows as
/// many as fit, the cards sharing the width; no text under 12 px, no card overlapping another,
/// every arrow ending at its step (a wrapped one from its card's bottom to the next row's top)
/// and crossing no card; Tab in plan order and the arrow keys following the arrows across
/// wrapped rows and into the next part.
#[test]
fn the_plan_layout_wraps_plan_698_into_open_and_folded_parts_at_760_and_1440_px() {
    plan_layout_cases("parts");
}

/// Plan 668's shape (22 after links: seven steps that each list every earlier step, then a
/// pull request step after the last) gets 7 arrows, those no other path implies; the other 15
/// are said to be implied ("15 implied arrows hidden") and listed with the path that implies
/// each, a hovered or focused step's own among them. A link that closes a cycle is set apart.
#[test]
fn the_plan_layout_draws_only_the_arrows_no_other_path_implies() {
    plan_layout_cases("implied");
}

/// A fan-out and fan-in plan's parallel steps are stacked in one layer, one under another, and
/// each needed arrow is drawn once (one that skips a layer too, under the row); Up and Down
/// move in the stack and Right and Left follow the arrows.
#[test]
fn the_plan_layout_stacks_parallel_steps_and_draws_each_needed_arrow_once() {
    plan_layout_cases("fan");
}

/// The plan layout never shrinks below 100%: a long step name and title wrap onto as many lines
/// as they need, nothing cut, each card as tall as its lines; a view narrower than a card
/// scrolls sideways; and a 30-step plan grows downward in rows.
#[test]
fn the_plan_layout_never_shrinks_and_wraps_long_names_so_nothing_is_cut() {
    plan_layout_cases("sizes");
}

/// The lines of a plan's card in Tasks (#4825) are one for each `after` no longer way implies: a
/// fan-out and a fan-in share their way, a step with no relation to its column gets none, nor do
/// a name the card has no step for and a link that closes a cycle. A stretch lines share is drawn
/// once, and lines with no step in common don't run along each other. A chip that isn't measured
/// has no line, nor does a card whose steps show as a list.
#[test]
fn the_card_layout_joins_each_step_to_those_that_wait_for_it_and_no_other() {
    plan_layout_cases("card-links");
}

/// Each line of a plan's card is in the path of its state: done when the step it leaves passed,
/// running while that runs, not started for every other status. One step's own lines, into it and
/// out of it, come apart from the rest, each whole.
#[test]
fn the_card_layout_has_one_path_for_each_state_and_one_steps_own_lines() {
    plan_layout_cases("card-states");
}

/// No line of a plan's card crosses a chip, by each segment and curve against each chip's box:
/// past one column and several, between two chips and under them, for the plans in playbooks/,
/// the cases' own and forty made ones, each chip in turn three lines tall. Nor do lines run along
/// each other where that would seem to join steps that aren't joined.
#[test]
fn the_card_layout_crosses_no_chip_whatever_the_chips_heights() {
    plan_layout_cases("card-clear");
}

/// Runs one section of the Plans view's cases (tests/plans_graph.test.cjs, #1499) in node, which
/// loads ui/plan-graph.js, ui/plan-family.js and ui/plans-graph.js after app.js's functions
/// (tests/app-loader.cjs), as the page does, then ui/plans-view.js, which draws on the small fake
/// page of tests/fake-page.cjs, and reads a fake state of the plans the boss ran on 2026-12-07.
/// The page's sections draw it in app.js's own Tasks pane and the dialogs of ui/index.html.
fn plans_graph_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plans_graph.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Plans view's graph tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Plans view's graph (#1499) has one node per plan running, waiting or paused, and per
/// plan that ended in the last day (not one that ended before), with its title, the issue it
/// is for and its state; its steps counted by status, as the plan view's cards show them; its
/// running steps, each with the peer it runs on (a pull request that waits for CI runs
/// nowhere); when it started, or when it ended and how; and its waits, those that still hold
/// it apart. The page loads it after the scripts it reads plans with.
#[test]
fn the_plans_graph_has_a_node_per_plan_with_its_progress_and_its_running_steps_peers() {
    plans_graph_cases("plans");
}

/// The Plans view's graph (#1499) gives a plan an arrow from each plan that works on an issue
/// it waits for, in wait order, each saying what it waits for as the plan's card in Tasks
/// words it ("#1399 to merge"); a plan that waits for two issues gets two. Plans joined by
/// arrows make one chain, each plan after those it waits for; two plans that wait for each
/// other are both in it, the older first.
#[test]
fn the_plans_graph_draws_an_arrow_per_wait_in_wait_order_saying_what_it_waits_for() {
    plans_graph_cases("arrows");
}

/// In the Plans view's graph (#1499) a wait no plan will meet is a node of its own with an
/// arrow to each plan it holds, flagged as holding their chain: an open issue no running,
/// waiting or paused plan works on (its plan failed, was cancelled, or ended while it stayed
/// open, or the plans on its number work in another repository), one closed as not planned, a
/// plan that failed or was cancelled. A wait on a plan that was resumed comes from its resume,
/// and one the agent says a running plan works on from that plan; a met wait keeps its arrow
/// from the plan that met it, and a dropped one has none.
#[test]
fn a_wait_no_plan_will_meet_is_a_node_of_its_own_flagged_as_holding_its_chain() {
    plans_graph_cases("holds");
}

/// The Plans view's graph (#1499) lists each peer with the plan steps it runs now, its machine,
/// its free slots and whether it is paused, or offline on standby (#2332); each running step
/// names the same peer on its plan's node.
#[test]
fn the_plans_graph_lists_each_peer_with_the_plan_steps_it_runs_and_its_free_slots() {
    plans_graph_cases("peers");
}

/// The Plans view (#1499, ui/plans-view.js) draws a card per plan running, waiting or paused and
/// per plan that ended in the last day, and one for a wait no plan will meet, as the plan view's
/// cards are drawn: each plan's id, title and issue (a link that opens a new tab), its status as
/// an icon, a stripe and words saying when it started or when and how it ended (an ended plan's
/// card dimmed), a progress strip with a segment per step in plan order in its status's color
/// and its steps counted by status in words, and its running steps each naming its peer.
#[test]
fn the_plans_view_draws_a_card_per_plan_with_its_progress_strip_and_its_running_steps_peers() {
    plans_graph_cases("cards");
}

/// The Plans view (#1499) draws an arrow per wait, in wait order, each ending at its label: the
/// line of the card it goes to that says what that plan waits for ("Waits for #1399 to merge"),
/// two lines and two arrows for a plan that waits for two issues; a met wait keeps its dotted
/// arrow and a dropped one has none, their lines saying so.
#[test]
fn the_plans_view_draws_an_arrow_per_wait_in_wait_order_ending_at_its_label() {
    plans_graph_cases("labels");
}

/// The Plans view (#1499) puts each wait no plan will meet on a card of its own, flagged as
/// holding its chain ("Holds its chain: plans 761 and 762"), with a dashed arrow to the line of
/// each plan it holds; the plans it holds, directly or through the plans they wait for, say what
/// holds them. A wait on an open issue whose plan failed or was cancelled is flagged as one no
/// plan works on, its card naming the plan that worked on it.
#[test]
fn the_plans_view_flags_each_wait_no_plan_will_meet_on_a_card_of_its_own() {
    plans_graph_cases("flagged");
}

/// The Plans view (#1499) draws a row of the squad's peers over the plans, side by side and
/// wrapping, each with its state, its free slots and the plan steps it runs now; hovering a plan
/// lights up the peer its running step is on, and focusing a peer the plans it runs steps of.
#[test]
fn the_plans_view_draws_a_row_of_the_peers_with_the_plan_steps_they_run_and_their_free_slots() {
    plans_graph_cases("row");
}

/// Issue #2332: the Plans view's peers say they are offline: a peer on standby ("Offline", or
/// "Offline at your request", never paused then), and each member of the squads that isn't
/// connected, after the connected peers, with a plan step still said to run on it ("Not
/// connected"); a peer whose machine runs as many tasks as its task budget allows, by its own
/// report or another connected peer's on that machine, is full, with no free slot ("Full: its
/// machine is at its task budget (4 of 4 tasks)"). Each says so in words beside its icon, in
/// its card's name and in the legend, at 760, 1440 and 1920 px with nothing overlapping.
#[test]
fn the_plans_view_says_offline_for_offline_members_and_full_for_a_machine_at_its_task_budget() {
    plans_graph_cases("offline");
}

/// Issue #2332: drawn again with only its counts or statuses moved on (a peer's free slots and
/// queue, a peer gone offline), the Plans view changes them in place: every element of its
/// drawing stays, with the focus and the pointer on it, and only their words change; what adds
/// or drops a card draws it again, the focus kept.
#[test]
fn the_plans_view_changes_its_counts_in_place_without_drawing_its_cards_again() {
    plans_graph_cases("inplace");
}

/// The Plans view (#1499) is laid out with the plan view's layout: a chain of plans reads left
/// to right and wraps onto rows like the plan view's steps (six places a row at 1440 px, three at
/// 760, eight at 1920), the plans of a layer that can run at once stacked, and independent plans
/// side by side, where the plan view's layout on its own would stack them in one layer.
#[test]
fn the_plans_view_reads_chains_left_to_right_and_puts_independent_plans_side_by_side() {
    plans_graph_cases("places");
}

/// The Plans view (#1499) at 760, 1440 and 1920 px, as the plan view's cases check it: at 100%,
/// as wide as its view and never shrunk; no text under 12 px, each line inside its card, none cut;
/// no card or heading overlapping another; every arrow straight lines through the gaps only, from
/// its plan's card to its label; each card a focusable image named for screen readers, and the
/// arrows said in the names of the cards they go to, as in the plan view.
#[test]
fn the_plans_view_reads_at_760_1440_and_1920_px_with_nothing_overlapping_or_under_12_px() {
    plans_graph_cases("sizes");
}

/// The Plans view (#1499) is used by keyboard as the plan view is: Tab through the peers, then
/// the plans chain by chain, each plan's issue after its card; the arrow keys along the arrows
/// and in a layer's stack, Home and End; zoom never under 100%; and the focus kept on its card or
/// link as the view is drawn again.
#[test]
fn the_plans_view_moves_along_its_arrows_by_keyboard_and_keeps_focus_when_drawn_again() {
    plans_graph_cases("keys");
}

/// The Plans button in the Tasks pane's header (#1499) opens the Plans view in its dialog, as
/// View graph opens a plan's view (#1399): titled and described, laid out for the dialog's width
/// at 100%, in a dialog that uses the window, the focus on its first card; Escape and Close close
/// it, the focus back on the Plans button. A plan's card is a button that opens that plan's view
/// over it, live, the focus back on the card as it closes, even once the Plans view was drawn
/// again; Enter on a step there shows its task in Tasks, closing both. A wait's or a peer's card
/// opens nothing.
#[test]
fn the_plans_button_in_tasks_opens_the_plans_view_and_a_plans_card_opens_its_plan_view() {
    plans_graph_cases("open");
}

/// Each plan's card in the Plans view (#1499) offers the buttons its card in Tasks offers: Pause
/// plan, or Resume plan once paused, while it runs, waits or is paused, and Start now while waits
/// hold it; none for an ended plan, a team run it leads or a wait no plan will meet. Pause plan
/// and Resume plan send what they send in Tasks (POST /api/plans/{id}/pause and .../resume),
/// say so while the request runs, there and in Tasks, sending nothing more, and keep the focus.
#[test]
fn the_plans_view_pauses_and_resumes_a_plan_with_the_requests_its_tasks_card_sends() {
    plans_graph_cases("pause");
}

/// Start now on a plan's card in the Plans view (#1499) asks first, naming what the plan waits
/// for, then sends DELETE /api/plans/{id}/waits, as Start without waiting on its card in Tasks
/// does; declined (Cancel or Escape), it sends nothing, the focus back on it. Once the plan's
/// waits are dropped, Start now is gone and its card has the focus.
#[test]
fn start_now_on_a_plans_card_asks_naming_its_waits_then_drops_them() {
    plans_graph_cases("start");
}

/// The Plans view (#1499), open, is drawn again as the page's state changes, as the plan cards
/// in Tasks are: a task the agent sends (a plan starts, or is paused elsewhere) and a peer's
/// change show at once, in place, the focus kept, with no request or timer of its own; closed,
/// it isn't drawn, and opened again it shows the latest.
#[test]
fn the_plans_view_is_drawn_again_as_the_state_changes_with_no_requests_of_its_own() {
    plans_graph_cases("live");
}

/// The Plans view's cards and buttons (#1499) are reached by keyboard and named as the plan
/// view's are: Tab through the peers, then each plan's card, its issue and its buttons; a plan's
/// card a button that opens its plan view (Enter, Space or a click), the others images; each
/// button pressed by Enter, Space or a click, named for what it does to its plan, saying when
/// its request runs (aria-disabled, doing nothing); the focus kept on a button as the view is
/// drawn again, or on its card once it is gone. At 760, 1440 and 1920 px its buttons are targets
/// 24 px square at least inside their cards, overlapping nothing, wrapping when they don't fit.
#[test]
fn the_plans_views_cards_and_buttons_are_reached_by_keyboard_and_named_as_the_plan_views() {
    plans_graph_cases("reach");
}

/// Issue #1839: each plan's card in the Plans view says its priority under its status while the
/// plan hasn't ended, urgent and high on a pill of their color behind their words (the badges'
/// colors, the system's in forced colors), normal and low in the lines' muted words, and its name
/// says it too; a priority this page doesn't know (a newer agent's) reads as normal.
#[test]
fn the_plans_view_shows_each_plans_priority_with_a_badge_for_urgent_and_high() {
    plans_graph_cases("priority");
}

/// Issue #1839: in the Plans view each plan's card lists its steps that wait for room with their
/// place ("perf: 2nd in line on belton-devbox, moved up to high for waiting long", "check: 1st in
/// line for #devs", "old: 1st of your steps in line on old-peer"), and each peer's card lists this
/// agent's tasks in its queue in order, an older peer's saying it starts its queue first in, first
/// out. Drawn as the page draws it, the ways each step moves within its priority are buttons under
/// its line, reading at 760, 1440 and 1920 px.
#[test]
fn the_plans_views_peer_cards_list_their_queue_and_queued_steps_show_their_place_in_line() {
    plans_graph_cases("queue");
}

/// Issue #1839: in the Plans view a plan waiting to start with another at its priority, and a step
/// that waits for room, move up, down or to the top within their priority by their buttons, or
/// Alt+Up, Alt+Down and Alt+Shift+Up: POST /api/plans/{id}/order, or
/// /api/plans/{id}/steps/{step}/order, with `to`, saying "Moving…" while it runs, the agent's
/// answer or refusal over the view in its words, and the focus kept; a plan alone at its priority,
/// and a step first or last, doesn't move past its end.
#[test]
fn waiting_plans_and_queued_steps_move_within_their_priority_by_buttons_and_keys() {
    plans_graph_cases("order");
}

/// Issue #1839: Priority on a plan's card in the Plans view opens a menu in its dialog, the plan's
/// priority checked and focused, each saying what it does; the view isn't drawn again under it,
/// and Escape closes it, not the dialog, the focus back on Priority. Another priority sends POST
/// /api/plans/{id}/priority, "Saving…" there and on its card in Tasks, the agent's answer or
/// refusal over the view.
#[test]
fn priority_on_a_plans_card_in_the_plans_view_is_a_menu_that_changes_it() {
    plans_graph_cases("menu");
}
