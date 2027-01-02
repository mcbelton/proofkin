// The tests of the Inbox: its list, reading pane and actions, and the settings of what it does
// with requests.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Issue #2192: the Inbox in the web UI. The Tasks pane's Inbox panel lists each request as
/// GET /api/inbox answers: those waiting for the owner first, then those not triaged yet, then
/// the rest, and those ignored folded apart, each with what it is about as plain text, who asked,
/// where and when (each place with its https link only), its triage and why, what is missing,
/// and the owner's grade. Each offers only Open (a new tab, saying so), Ignore, Triage again and
/// Grade…: Ignore and Triage again say so while they wait and show a refusal on the row; the
/// grade form asks whether its kind and its repository were right, says one missing inline,
/// says "Saving…", keeps the choices on a refusal, and once saved shows the grade and how often
/// triage was right per kind. Off with requests it says where to turn it on; off and empty, or
/// on a digital worker (403), it is hidden without a word. Each connected repository's row of
/// the GitHub card shows its Inbox settings (those without a folder here get rows of their own,
/// one no longer connected without Inbox settings), and Inbox settings opens a dialog that
/// sends them with PUT /api/inbox/repos, asks for what it needs inline, keeps a channel's IDs
/// while it is unchanged, says "Saving…", keeps what was typed on a refusal, and goes back to
/// its button. Its title and intro stay above its fields, and its error and buttons below them,
/// only the fields scrolling; a refusal naming one of its fields, such as an area path, marks and
/// focuses that field; and a channel's Add to the stand-in adds it there through POST
/// /api/standin/channels, saying "Adding…", then what the stand-in did or why it couldn't under
/// its row (#2564) (tests/inbox.test.cjs, run in node).
#[test]
fn the_inbox_panel_lists_triaged_requests_and_offers_only_ignore_retriage_open_and_grade() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2892: a request done elsewhere, in the Inbox panel. A request whose state is
/// done_elsewhere shows a "Done elsewhere: {outcome}" chip on its row (#2893), "Done elsewhere"
/// alone for a reason the page doesn't know, and "Done elsewhere: {ref} {reason} {time}" from
/// its done_elsewhere object ({reason, ref, at}, at in RFC 3339), for each reason; it counts in no
/// badge or count (waiting, changes to sign off, Ignored, the counts the panel keeps); its actions
/// are any request's but Snooze…, and Triage again brings it back to count again
/// (tests/inbox.test.cjs's done-elsewhere section, run in node).
#[test]
fn a_request_done_elsewhere_says_why_counts_nowhere_and_can_be_brought_back() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("done-elsewhere")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: a request done elsewhere"),
        "{stdout}"
    );
}

/// Issue #3523: the Inbox page archives, unarchives and deletes requests. A request's pane offers
/// Archive (POST /api/inbox/bulk, action archive), which moves it into the Archived fold, where
/// its pane offers Unarchive; and Delete, which takes it off the page at once and focuses an
/// inline Undo kept as long as the agent's undo_ms says, which brings it back. The bulk bar
/// archives and deletes the checked requests, asking before deleting several, and offers Undo.
/// Delete all empties Ignored, Archived or the requests done elsewhere after asking, by state.
/// Refusals show in the agent's words, and archived or deleted requests count in no badge, count
/// or Needs you (tests/inbox.test.cjs's archive-delete section, run in node).
#[test]
fn the_inbox_page_archives_unarchives_and_deletes_requests_with_an_inline_undo() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("archive-delete")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: a request's pane archives it into the Archived fold"),
        "{stdout}"
    );
}

/// Issue #3566: single and bulk Mark done, Undo, completion dates and a new direct ask.
#[test]
fn the_inbox_marks_one_or_many_done_and_undo_restores_each_state() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("mark-done")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: Mark done"), "{stdout}");
}

/// Issue #3670: a live read overtakes the owner's refresh while the pointer holds the list.
#[test]
fn the_paged_inbox_shows_the_owners_moves_and_undo_while_other_changes_wait() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("held-moves")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: only the owner's moves"), "{stdout}");
}

/// Issue #2893: the Inbox panel's compact rows and reading pane. Each request is one row, a
/// button showing what it is about, its state (done elsewhere, with what became of it), why it
/// is the owner's, how many hidden characters its text holds, and where, when and in how many
/// messages it was asked; a click selects it and shows its reading pane, which holds the rest,
/// and a second click closes it, one pane at a time. Each list is one tab stop, the row last
/// used: Up, Down, Home and End move between the rows' buttons, the Ignored fold's only while it
/// is open, and leave keys with a modifier to the browser; Enter opens the row's pane and moves
/// focus into it, where the arrows are its own, and Escape there goes back to the row. A request
/// gone from the Inbox is no longer selected, and a selected one folded away lays out nothing
/// beside the list (tests/inbox.test.cjs's reading-pane section, run in node).
#[test]
fn the_inbox_rows_open_a_reading_pane_and_move_by_keyboard() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("reading-pane")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: a click on an Inbox row"),
        "{stdout}"
    );
}

/// Issue #3184: the selected Inbox request's row and reading pane keep their elements while
/// another request changes, an open "Asked in … places" staying open and the focus where it
/// was; a change to the selected request, or to its pane's state, draws them again, the focus
/// moving to the same control (tests/inbox.test.cjs's reading-kept section, run in node).
#[test]
fn the_selected_inbox_requests_pane_is_kept_while_another_request_changes() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("reading-kept")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: the selected Inbox request's row and reading pane keep"),
        "{stdout}"
    );
}

/// Issue #3184: a folded Inbox group of 1,000 requests draws none of its rows, though its
/// checkbox and the find take them all, and opened draws them a page at a time; a closed
/// Snoozed fold draws none of its rows, and opened its first page (tests/inbox.test.cjs's
/// closed-draws-nothing section, run in node).
#[test]
fn a_closed_inbox_group_or_fold_draws_none_of_its_rows_and_opened_a_page() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("closed-draws-nothing")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: a folded Inbox group of 1,000 requests draws none of its rows"),
        "{stdout}"
    );
}

/// Issue #3523: the Inbox is a page of its own. Closed, it reads nothing; #inbox opens it in
/// place of the panes, its heading focused and its link marked as the current page, and reads
/// the Inbox's first page; #inbox/<request> selects that request and focuses its row, reading it
/// whole when no page read holds it; the rows' keys, Enter and Escape work as in the Tasks pane;
/// on a phone's width the request shows in place of the list, its reading pane focused, and Back
/// to the list or Escape goes back to its row; another address closes the page and gives focus
/// back to what opened it (tests/inbox.test.cjs, run in node).
#[test]
fn the_inbox_has_a_page_of_its_own_at_its_address_with_the_keyboard_and_a_phones_width() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("page")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: the Inbox has a page of its own"),
        "{stdout}"
    );
}

/// Issue #2893: like requests in the Inbox panel fold into one group row. Requests with the same
/// reason, repository (or place), state and triage outcome show as one row saying how many, where
/// and what triage said ("110 review requests in widgets · no handler takes pull request reviews
/// there"), folded while it holds more than three, its compact rows newest first once opened and
/// reached by the arrow keys only then. Its fix ("Add a pr-review handler for widgets…") opens
/// the handler dialog with the built-in picked and the repository named in each action's
/// policies, and saves nothing. Ignore all asks first, naming how many, sends nothing on Cancel,
/// then every ID in one call to POST /api/inbox/bulk, says "Ignoring…" meanwhile, shows
/// a failed call or a refused request with why, and leaves an inline Undo where the group was,
/// with focus on it, which brings them back in one call (tests/inbox.test.cjs's groups section,
/// run in node).
#[test]
fn like_inbox_requests_fold_into_a_group_with_its_fix_and_ignore_all_with_undo() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("groups")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: like Inbox requests fold into one group row"),
        "{stdout}"
    );
}

/// Issue #2893: selecting Inbox requests and acting on them together. Each row and group of the
/// list has a checkbox, a filter or the find that hides a checked request unchecks it, the bar
/// counts those shown and those hidden, and Ignore and Triage again send only the checked
/// requests shown, in one bulk call, saying what became of each; ignoring more than one asks
/// first, and an inline Undo in the bar brings those ignored back.
#[test]
fn inbox_selection_counts_hidden_rows_unchecks_them_and_bulk_acts_only_on_checked_shown_rows() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("selection")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: each Inbox row and group has a checkbox"),
        "{stdout}"
    );
}

/// Issue #2893: paging and calm live updates in the Inbox. The list draws its first 50 rows or
/// groups, then Show 50 more, which focuses the first new row. The keyboard and checkboxes
/// work across pages; a live update holds newcomers behind "N new – show" and, while the
/// pointer or the focus is in the list, moves and removes no row until both have left it.
#[test]
fn a_long_inbox_pages_by_50_and_live_updates_move_no_row_under_the_pointer_or_focus() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("paging")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: a long Inbox draws its first 50 rows"),
        "{stdout}"
    );
}

/// Issue #3182: the Inbox panel reads its list a page at a time. Its first read asks for 50
/// requests' row summaries; Show more reads the agent's next page by its cursor; opening a row
/// reads that request whole once, and after a failure, which the row shows in the agent's
/// words, only once the row is opened again.
#[test]
fn the_inbox_reads_its_list_a_page_at_a_time_and_a_request_whole_as_its_row_opens() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("server-pages")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: an Inbox the agent pages"),
        "{stdout}"
    );
}

/// Issue #3182: with the Inbox read by pages, Needs you still lists a request whose Inbox action
/// waits for a sign-off though no page read holds it: the panel reads it whole, once, and adds
/// it to the list; one the agent no longer has isn't asked for again. The waiting requests show
/// as one item that counts them, as the Inbox's page lists them (#3523).
#[test]
fn needs_you_lists_the_inbox_past_the_pages_read() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("needs-you")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: Needs you lists"), "{stdout}");
}

/// Issue #3182: with the Inbox read by pages, its find and its toolbar's chips ask the agent
/// (GET /api/inbox's `q` and filters), so each finds a request past the first page, with no
/// "No match"; Show more follows what they found's `next`, and the toolbar counts it of the
/// agent's total ("1 of 2"). The find counts even closed folds while the Inbox is off and
/// offers Clear filters only for a zero from the agent (#3563, #3565).
#[test]
fn the_inbox_find_and_chips_ask_the_agent_and_find_requests_past_the_pages_read() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("server-find")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: the Inbox's find and chips ask the agent"),
        "{stdout}"
    );
}

/// Issue #2621: Snooze in the Inbox. The reading pane's Snooze…, a group's Snooze all N… and the
/// selection bar's Snooze N requests… open one dialog that asks until when (new activity, in an
/// hour, tomorrow or Monday at 09:00 local time, or a time picked after now, said under its field
/// otherwise), send the IDs and the time (in milliseconds since the Unix epoch, or "activity")
/// in one POST /api/inbox/bulk call, its button saying "Snoozing…" meanwhile and a failure in
/// the dialog. The requests the agent lists apart as snoozed fold under Snoozed, and an inline
/// Undo where they were sends them back (unsnooze); a snoozed request offers Stop snoozing.
#[test]
fn inbox_snooze_asks_until_when_folds_the_requests_and_leaves_an_inline_undo() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("snooze")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: Snooze… on a request, Snooze all N… on a group"),
        "{stdout}"
    );
}

/// Issues #2621 and #3565: loading says so after a second (at once on Retry). Only a recent
/// check while the Inbox is on can show a source as OK. An off Inbox links to its settings.
/// A source or Inbox read error shows with Retry, never as an empty Inbox. When the filters or
/// the find hide every request, Clear filters shows them again.
#[test]
fn the_inbox_loading_empty_no_match_and_source_error_states_are_distinct() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg("states")
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok: the Inbox's loading, empty, no-match and source-error states"),
        "{stdout}"
    );
}

/// Issue #2669: an ignored request that comes back, in the Inbox panel. A request back on a new
/// direct ask says "Back: {who} asked you again", how (a new @mention, review request, 1:1
/// message or assignment) and when, who asked shown as text, never markup; one never ignored, or
/// ignored again, says nothing of it. In the Ignored fold each request offers Stop ignoring (POST
/// .../unignore), which says "Stopping…" while it waits and shows a refusal on its row; the row it
/// brings back offers Undo in Ignore's place, with focus, which ignores it again through the ignore
/// route (tests/inbox_back.test.cjs, run in node).
#[test]
fn an_ignored_request_back_says_why_and_the_ignored_fold_offers_stop_ignoring_and_undo() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox_back.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2188: what the Inbox's handlers did with each request, under it in the Inbox panel, as
/// GET /api/inbox/runs and GET /api/inbox/follows answer, the request still offering only its own
/// four buttons and the panel's head counting the sign-offs and drafts that wait. Each follow
/// says what its handler follows and until when, where it stands, its runs and looks, its next
/// look and its deadline, or how it ended and what showed it; Extend… asks for more hours or runs
/// inline (nothing to add is said and sends nothing), says "Extending…", keeps what was typed on
/// a refusal, and shows the new bounds; Stop asks first, says "Stopping…", and shows it stopped.
/// Each run says its handler, when it ran and how it ended, why, its model and calls, and what it
/// dropped, folded; each proposal its action and where it stands, what it acts on, the policy it
/// went by and why, its text, its exact change folded with its SHA-256, and its buttons. A
/// practice draft's Grade… grades it good, with small edits to its text or wrong with a note, as
/// the stand-in's practice answers are graded; a change waiting for the owner's sign-off is
/// edited in its place (its sign-off disabled meanwhile), declined, or signed off by the SHA-256
/// of exactly the change shown, its button saying so while it is made; a refusal says why and
/// shows the change as it is now; a change made offers Undo, asking first, where its host allows,
/// and says why not where it doesn't. Focus goes to how a proposal ended once its buttons go.
/// A proposal's text and its exact change show each hidden character a model drafted from what
/// other people wrote as a marker (#2624). A reply proposal shows the line saying what its draft
/// used, and its Context… saves what its replies read on the request, saying "Saving…", keeping
/// what was ticked on a refusal (#2826) (tests/inbox_runs.test.cjs, run in node).
#[test]
fn the_inbox_panel_shows_each_requests_follows_and_runs_to_grade_sign_off_decline_and_undo() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox_runs.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2623: a change that waits for the owner's sign-off offers "Approve and always allow
/// <action> in <repo> for 30 days", in the agent's words, only where the agent offers it (never
/// for an approval, nor while its handler practices), never ticked. Ticked, its sign-off sends
/// `always` and the toast says until when the standing approval allows what; a tick on a change
/// that changed since doesn't carry over, and a grant the agent refused shows on the card in its
/// words. Settings › Inbox › Standing approvals lists those that still stand, each with what it
/// allows, where, its handler, when it was granted and ends, and how often it was used, and its
/// Revoke: at once, saying "Revoking…" and holding the others meanwhile, then the agent's list,
/// focus on the next Revoke; one already gone shows the agent's refusal inline and the list read
/// again; a digital worker's agent shows none (tests/inbox_standing.test.cjs, run in node).
#[test]
fn a_sign_off_offers_a_standing_approval_only_where_the_agent_does_and_settings_revokes_it() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox_standing.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2188: Settings › Inbox › Inbox actions lists the owner's handlers as GET
/// /api/inbox/actions answers, each with its kind, whether it is on, whether it practices or is
/// live, where it takes requests, what it covers, its actions with their policies, when auto
/// acts, its follow, instructions, skills, tools and budget, and Change…, Turn off (or on) and
/// Remove (#2672: at once, then an Undo on the list for as long as the agent keeps it, which
/// brings it back or shows a refusal by it). Add a handler… opens a dialog with the places it
/// takes requests in
/// (all of them ticked, everywhere; none ticked is said inline), practice or live, the skills and
/// read-only MCP tools to pick as a stand-in topic's (from GET /api/standin's offer), each action
/// to tick with its policy, approving at ask and acting on its own only in a connected repository
/// named, which warns that an organization may require a human reviewer, and never while
/// automatic approvals are forbidden (one already opted in keeps it); when auto acts; and a
/// follow until a built-in condition or one of the owner's own, every so many minutes for so many
/// hours and runs. It asks inline for what it needs, sends the handler with POST (or PUT, to
/// change one), says "Saving…", shows a refusal under the field the agent names keeping what was
/// typed, and once saved shows the agent's notice of approving on its own. Issue #2189: Start
/// from pr-review brings what a handler made from it starts with (in practice, replying and
/// reviewing on its own and approving at ask once live, its follow) and its own settings at their
/// defaults: the size limit, reviews of a pull request a day, the reply's tone and the squad,
/// each sent as null at its default, a missing number said inline and the agent's refusal under
/// them; Change… shows them over their defaults, and its card says them in the agent's words.
/// Issue #2564: the dialog checks before sending what it can (what a kind of the owner's own
/// covers, an action ticked, each number a whole one within its input's bounds) and says what is
/// wrong under that input; the agent's refusal of a follow's, a budget's or a setting's own field
/// (follow.every_mins, budget.looks_per_day, settings.squad…) shows under that input, as a
/// sentence, action names as their boxes say them; Start from fills what it covers unless the
/// owner typed it, sent empty while it is the built-in's; a handler without skills says so in a
/// hint. Issue #2618: Start from offers repo-question, status-question and build-failure beside
/// pr-review and assigned-work, each in a short line; each starts in practice with only its own
/// actions (replies for the questions, a plan for a build failure), each policy's hint naming the
/// repository it applies in, the plan's note saying when it may push to the pull request's
/// branch, and When auto acts saying it acts on its own only while away; a kind of the owner's
/// own offers every action again; Change… shows the same. Each handler's card lists what it
/// follows now (not what ended, nor another handler's),
/// each with where it stands, its next look and its deadline: Extend… gives it more time, and Stop
/// asks first, shows a refusal in the agent's words, then drops it from the card. A digital
/// worker's agent has no Inbox, and the card says so (tests/inbox_actions.test.cjs, run in node).
#[test]
fn inbox_actions_settings_add_change_and_remove_handlers_with_their_policies_and_follows() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox_actions.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2668: each Inbox handler shows its Rule of Two's three legs as chips, "reads untrusted
/// text", "reads private data" and "posts or changes state", each saying whether it holds: on its
/// card, from GET /api/inbox/actions's rule_of_two, and in its Add a handler / Change… dialog,
/// which sends its draft to POST /api/inbox/actions/rule-of-two once the owner pauses (once for
/// changes in a row, never after it closes, an older answer dropped, a refusal keeping what
/// shows). With all three, a policy at Auto, the action's or a repository's, still says Auto,
/// with the note "acts as Ask: Rule of Two", the card's Actions say so, and the dialog says which
/// leg to drop to let it act alone, in the agent's words as text (tests/inbox_rule_of_two.test.cjs,
/// run in node).
#[test]
fn inbox_handlers_show_the_rule_of_two_legs_and_when_auto_acts_as_ask() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox_rule_of_two.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2193: after the handlers, Settings › Inbox › Inbox actions shows the assigned-work
/// handler's settings as GET /api/inbox/assigned-work answers them (whether it takes work in work
/// repositories only, the owner's names on each host and the members of each repository, saying
/// what none means), or why they aren't valid or can't be read; on a digital worker's agent it
/// hides without a word. Change… opens a dialog with them, a host or a repository a line, says a
/// line that isn't one under its field and sends nothing, sends them whole with PUT (a repository
/// by its URL too), says "Saving…", shows a refusal under the field the agent names keeping what
/// was typed, and once saved shows them, focus back on Change…; Cancel sends nothing. Each plan
/// it follows through shows what it follows until when, where it stands, its runs and looks, and
/// its next look and deadline or how it ended; Extend… asks for more hours or runs inline (nothing
/// to add is said and sends nothing), says "Extending…", keeps what was typed on a refusal, and
/// shows the new deadline, in the Inbox panel too; Stop asks first, says "Stopping…", shows a
/// refusal on its card, and shows it stopped. Add a handler… started from the built-in brings
/// its kind and its follow-through, which the handler is added with, keeping the built-in's
/// actions. Each member no peer or squad matches shows a warning, saved all the same; while no
/// handler is made from the settings the part says so, and Add the assigned-work handler… opens
/// Add a handler with it picked (#2564) (tests/inbox_assigned_work.test.cjs, run in node).
#[test]
fn inbox_actions_show_and_change_the_assigned_work_settings_and_its_follow_throughs() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox_assigned_work.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2563: the Inbox's setup controls work on the whole page. ui/index.html loads with
/// every script its head names, in that order, each as the agent serves it, and the page wires
/// itself up once they have all run (DOMContentLoaded), so app.js finds inbox.js's initInbox and
/// every other function and value of a later script it looks for (inbox.js, standin.js,
/// settings.js, start.js…), and its first read runs each loader it guards. The Ignored fold stays
/// open, or closed, when the Inbox is drawn again. Clicked as a browser clicks them, Settings ›
/// Inbox's Add a handler… and a handler's Change… open the handler dialog, whose built-in picker,
/// Follow, Until and skill search work and whose Save sends the handler once (POST, or PUT to
/// change one) and closes it; Assigned work › Change… opens its dialog, whose Save sends PUT
/// /api/inbox/assigned-work once; a repository's Inbox settings in Settings › GitHub opens its
/// dialog, whose Add a channel adds a row and whose Save sends PUT /api/inbox/repos once; Cancel
/// sends nothing; until inbox.js wires them the dialogs' Saves are disabled; no form leaves the
/// page, and the page shows no error. No timer reads the Inbox or the stand-in's log, queue or
/// digest, and the slow panels' timer runs every 5 minutes; the Inbox is read again on its
/// collection events (#3181), once each, with ?since= the version the page has and
/// If-None-Match, its delta merged (a request added, changed in place, removed); an event the
/// page is up to date with reads nothing, and a reconnect reads it once with since, whose 304
/// draws nothing again (tests/inbox-page.test.cjs, run in node).
#[test]
fn the_inbox_setup_controls_work_on_the_whole_page_with_its_scripts_in_order() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inbox-page.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Inbox's web UI tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
