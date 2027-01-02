// The tests of Needs you: what its strip lists, and what its status announces.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The Needs you strip lists what waits on the owner (#2619): approvals waiting for them,
/// merge holds and merges left to them, pull request steps that need a person, and Inbox
/// requests waiting for an answer, a sign-off or a draft's grade. A step's own sign-off isn't
/// listed twice, and what failed, timed out, lost contact or ended, and requests done
/// elsewhere, ignored, archived (#3523) or snoozed, aren't listed. Sign-offs and merges come
/// first, then questions, then grading, each oldest first.
#[test]
fn the_needs_you_strip_lists_what_waits_on_the_owner_and_nothing_that_failed() {
    needs_you_cases("items");
}

/// The Needs you strip is headed "N need you", and each row says what, where, why and since
/// when, with the Needs you chip only and no dismiss; past five the rest fold under "N more".
/// Its status line says what entered and left it, a row stays until it is resolved, the strip
/// hides with the last, and each row's button goes to its step, approval or request (#2619).
#[test]
fn the_needs_you_strip_says_what_where_why_and_since_when_and_stays_until_resolved() {
    needs_you_cases("strip");
}

/// After a reload, the Needs you strip's status line says nothing until tasks, approvals and the
/// Inbox have been read: 116 Inbox requests read after the tasks aren't announced, and a sign-off
/// that comes next is said alone. One announcement names at most three items and counts the
/// rest, for what enters and what leaves (#3142).
#[test]
fn the_needs_you_status_says_nothing_until_all_is_read_and_names_at_most_three() {
    needs_you_cases("announce");
}

/// When the Inbox can't be read as the page loads, the Needs you strip's first draw with the
/// tasks and approvals sets what it had, and later changes are said; the Inbox's requests read
/// later join it unsaid, and only a request new after them is announced (#3142).
#[test]
fn the_needs_you_status_adds_an_inbox_read_late_without_announcing_it() {
    needs_you_cases("unread");
}

/// On an agent with no Inbox (a digital worker's), the Needs you strip's first draw once the
/// tasks and approvals are read sets what it had unsaid, and only what enters after it is said
/// (#3142).
#[test]
fn the_needs_you_status_takes_its_baseline_when_there_is_no_inbox() {
    needs_you_cases("unavailable");
}

/// With live updates paused before GET /api/state answers, the Needs you strip takes what it
/// had once Resume draws the tasks that waited, so they aren't announced as new; what enters
/// after it is (#3142).
#[test]
fn the_needs_you_status_does_not_announce_tasks_held_by_pause_before_the_first_state() {
    needs_you_cases("paused");
}

/// When GET /api/inbox answers but GET /api/inbox/runs fails, the sign-offs and drafts the runs
/// bring join the Needs you strip unsaid once they are read; only one new after them is
/// announced (#3142).
#[test]
fn the_needs_you_status_adds_inbox_runs_read_late_without_announcing_them() {
    needs_you_cases("runs");
}

/// While the Inbox's page is closed, Needs you leaves out a request deleted elsewhere, though
/// the page's earlier read still holds it, shows it again once brought back, and reads again a
/// request whose read failed for another reason (#3523).
#[test]
fn needs_you_drops_an_inbox_request_deleted_elsewhere_and_reads_again_one_it_couldnt_read() {
    needs_you_cases("missing");
}

/// With the tasks pane collapsed, the Needs you strip's status line, a live region outside the
/// panes, still says what entered the strip, and the pane's head shows how many need you: a
/// button named by its words that expands the pane and focuses the strip (#3142).
#[test]
fn a_collapsed_tasks_pane_still_announces_what_needs_you_and_its_head_counts_it() {
    needs_you_cases("collapsed");
}

/// Issue #3523: the Tasks pane holds one line for the Inbox, how many requests wait for the
/// owner as the agent counts them (state.inboxCounts) with Open the Inbox, and no Inbox list:
/// it reads only what the Inbox's handlers did, for the sign-offs Needs you lists, never the
/// Inbox's list. A digital worker's agent, with no Inbox, shows no line.
#[test]
fn the_tasks_pane_shows_one_line_for_the_inbox_and_reads_no_inbox_list() {
    needs_you_cases("line");
}

/// Issue #3995: Needs you lists a lessons pull request whose repair waits for its owner to pick
/// a worker, as the state and its event bring it: unsaid when it waited as the page loaded, and
/// a repair round's progress reads nothing while Settings is closed. Its button goes to the pull
/// request's row on Settings, focused once Settings read it. It goes once the wait ends
/// (tests/needs_you.test.cjs lessons).
#[test]
fn needs_you_lists_a_lessons_pull_request_that_waits_for_a_worker_and_goes_to_its_row() {
    needs_you_cases("lessons");
}
