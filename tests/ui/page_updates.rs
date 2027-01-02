// The tests of how an open page keeps up: its first load, live events and streams, reconnecting,
// slow and failed answers, and what it draws again.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The first chunk of a live stream's body, read within a second of asking for the stream.
async fn first_chunk(port: u16, path: &str, token: &str) -> String {
    tokio::time::timeout(Duration::from_secs(1), async {
        let mut events = ui_events(port, path, token).await;
        let size = events.next_line().await.unwrap().expect("a first chunk");
        let size = usize::from_str_radix(&size, 16).expect("a chunked body");
        let mut chunk = String::new();
        while chunk.len() < size {
            chunk += &events.next_line().await.unwrap().expect("the whole chunk");
            chunk.push('\n');
        }
        chunk
    })
    .await
    .expect("the first chunk came within a second")
}

/// Each live stream sends its opening (a comment and the retry delay) as soon as it opens,
/// before any event, so a proxy that holds the headers until the first body chunk, such as a
/// Dev Tunnel, passes them on at once (#1000): with the link, and with a tab's session
/// through the sign-in guard.
#[tokio::test]
async fn each_live_stream_sends_its_opening_within_a_second_with_no_event_sent() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let session = new_ui_session(boss.port, &boss.token).await;
    for path in ["/api/events", "/api/private-chat/events"] {
        for token in [&boss.token, &session] {
            assert_eq!(
                first_chunk(boss.port, path, token).await,
                ": open\nretry: 3000\n\n",
                "{path}"
            );
        }
    }
}

/// A stream asked for with a session that has been signed out sends nothing: no opening,
/// no event, only the refusal (#1000).
#[tokio::test]
async fn a_signed_out_sessions_stream_sends_nothing() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let session = new_ui_session(boss.port, &boss.token).await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    assert_eq!(ui::sign_out_sessions(&profile).unwrap(), 1);
    for path in ["/api/events", "/api/private-chat/events"] {
        let path = format!("{path}?token={session}");
        let denied = tokio::time::timeout(
            wait(),
            request(boss.port, "GET", &path, &boss.host, None, None),
        )
        .await
        .expect("a signed-out session's stream closes at once");
        assert_eq!(denied.status, 401, "{path}");
        assert!(!denied.headers.contains("text/event-stream"), "{path}");
        assert!(
            !denied.body.contains(": open") && !denied.body.contains("data:"),
            "{path}: {}",
            denied.body
        );
    }
}

/// Each live stream ends once its lifetime is up (`PROOFKIN_UI_STREAM_SECS`, 3 s here; 10
/// minutes by default), even if its tab never goes away, as behind a relay that doesn't say
/// so (#1080): the page's streams end with a `reopen` event. A change made while the stream
/// is closed is in the state the page reloads as it reopens, and the reopened stream carries
/// what comes next.
#[tokio::test]
async fn each_live_stream_ends_after_its_lifetime_and_a_change_made_meanwhile_is_in_the_state() {
    let fixture = TrackerFixture::new();
    let (mut child, port, link, _) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TRACKER_SETTLE_SECS", "0"),
            ("PROOFKIN_UI_STREAM_SECS", "3"),
        ])
        .await;
    let host = format!("127.0.0.1:{port}");
    let session = new_ui_session(port, &link).await;
    for path in ["/api/events", "/api/private-chat/events"] {
        let opened = std::time::Instant::now();
        let mut events = ui_events(port, path, &session).await;
        let mut lines = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(Some(line)) = events.next_line().await {
                lines.push(line);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{path} ended within 10 s: {lines:?}"));
        let lasted = opened.elapsed();
        assert!(lasted >= Duration::from_millis(2500), "{path}: {lasted:?}");
        let reopen = lines
            .iter()
            .position(|line| line == "event: reopen")
            .unwrap_or_else(|| panic!("{path} ended with a reopen event: {lines:?}"));
        assert_eq!(lines[reopen + 1], r#"data: {"type":"reopen"}"#, "{path}");
    }

    // The page reopens at once and reloads the state: what changed meanwhile is in it.
    let chat = r#"{"text":"said while the stream was closed"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&session), Some(chat)).await;
    assert_eq!(sent.status, 200);
    let mut events = ui_events(port, "/api/events", &session).await;
    let state = request(port, "GET", "/api/state", &host, Some(&session), None).await;
    assert_eq!(state.status, 200);
    assert!(
        state.body.contains("said while the stream was closed"),
        "{}",
        state.body
    );
    let chat = r#"{"text":"said after the stream reopened"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&session), Some(chat)).await;
    assert_eq!(sent.status, 200);
    let feed = next_chat_event(&mut events, true).await;
    assert_eq!(feed["text"], "said after the stream reopened");
    child.kill().await.unwrap();
}

/// Runs one section of the page's sections drawn only while they show and its timers changed in
/// place (tests/hidden_sections.test.cjs, #2332) in node: app.js's own Tasks, peers and Settings
/// lists, live updates and timers, on ui/index.html's Tasks pane, peers pane and Settings page on
/// the small fake page of tests/fake-page.cjs, the browser's checkVisibility and ResizeObserver
/// played by the test.
fn hidden_sections_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/hidden_sections.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the page's sections tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2332: Tasks, its pane collapsed, isn't drawn as tasks come and change: its cards stay
/// as they were, while the counts on the pane's rail and Tasks' heading change in place. It is
/// drawn once, with the latest, as the pane opens again, then at each change while it shows,
/// and at once for Show in Tasks while it waits.
#[test]
fn tasks_isnt_drawn_while_its_pane_is_collapsed_and_shows_the_latest_once_open() {
    hidden_sections_cases("tasks");
}

/// Issue #2332: the connected peers, their pane collapsed, and Settings' allowlist, squads,
/// projects, digital workers and held pull requests, Settings closed, aren't drawn as the peers
/// and tasks change, while the peers' counts on the pane's head and rail change in place; each
/// is drawn with the latest as it shows again. A peer's load badge says its counts in place as
/// tasks change.
#[test]
fn the_peers_and_settings_lists_arent_drawn_while_hidden_and_show_the_latest_once_shown() {
    hidden_sections_cases("peers");
}

/// Issue #2332: each second the page's timer changes how long a running task has run and how
/// long its progress line has gone on in place: the card and its list stay as they were, a tick
/// that changes nothing changes nothing, and only a line that turns into the warning that its
/// check runs longer than usual is drawn again, then changes in place too.
#[test]
fn the_page_timer_changes_running_times_in_place_without_drawing_tasks_again() {
    hidden_sections_cases("timers");
}

/// Runs one section of the coalesced redraws' cases (tests/redraws.test.cjs, #3184) in node:
/// app.js's live updates and draws on ui/index.html's panes, on the small fake page of
/// tests/fake-page.cjs, with frames on a virtual clock the test moves.
fn redraws_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/redraws.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the page's redraws tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #3184: 50 live events within 100 ms (tasks, peers and the Inbox's counts) draw Tasks,
/// the connected peers and Needs you once each, at one frame, with the latest; a lone event
/// draws at the next frame.
#[test]
fn a_burst_of_live_events_redraws_each_affected_pane_once() {
    redraws_cases("coalesce");
}

/// Issue #3184: the tasks pane collapsed, task events and the Inbox's counts draw nothing in
/// Tasks' list nor in the Needs you strip while the pane's counts change in place; opened, each
/// is drawn once, with the latest.
#[test]
fn task_events_draw_nothing_in_a_collapsed_tasks_pane() {
    redraws_cases("collapsed");
}

/// Issue #3184: while the page is in the background, live events draw nothing and ask for no
/// frame; shown again, each pane is drawn once, and a section put off meanwhile too.
#[test]
fn a_background_page_draws_nothing_until_it_shows_again() {
    redraws_cases("background");
}

/// Issue #3184: a section in a closed details waits, and only its last draw runs, once, as it
/// opens.
#[test]
fn a_section_in_a_closed_details_is_drawn_once_it_opens() {
    redraws_cases("details");
}

/// Issue #3184: the keyed list helper keeps its rows' elements, moves only what moved, drops
/// rows gone, and keeps the focus and the scroll.
#[test]
fn a_keyed_list_keeps_its_rows_focus_and_scroll() {
    redraws_cases("reconcile");
}

/// Issue #3184: the windowed list helper shows a page of rows at a time, each saying where it
/// is in the whole list; Show more keeps the focus while more are left, then moves it to the
/// first row it drew; a status says how many show once Show more draws, and a live update
/// clears it rather than have it read out; a focused row stays drawn.
#[test]
fn a_windowed_list_shows_more_a_page_at_a_time_keeping_the_focus() {
    redraws_cases("window");
}

/// Issue #3184: a big draw runs in chunks within its time budget, a frame apart, and stops
/// once cancelled.
#[test]
fn a_big_draw_runs_in_chunks_within_its_budget() {
    redraws_cases("chunks");
}

/// Issue #3184: a change to one connected peer draws its card alone in the peers pane, every
/// other card and all in it untouched and the focus kept, as when a peer comes and another
/// goes; on a new day every card is drawn again, its times read anew.
#[test]
fn a_changed_peer_redraws_only_its_own_card() {
    redraws_cases("peer-rows");
}

/// Issue #3184: Needs you's folded items are drawn once the fold opens, a page at a time with
/// Show more; a change to one item draws its row alone, in the first rows or the fold, and the
/// focus stays, on the new button of its own row if that row changed.
#[test]
fn a_changed_needs_you_item_redraws_only_its_row_and_the_fold_shows_a_page_at_a_time() {
    redraws_cases("needs-you-rows");
}

/// Issue #3184: a change to one stand-in message draws its row in Messages alone, every other
/// row and all in it untouched and the focus kept, as when a newer message comes first.
#[test]
fn a_changed_standin_message_redraws_only_its_own_row() {
    redraws_cases("standin-rows");
}

/// Issue #3184: a Tasks card a live update keeps, as its tasks didn't change, is drawn again
/// once the clock it shows moves on: each minute while a peer reviews its pull request (its
/// "reviewing, N min" line), and on a new day for every card, its times read anew. A plan's card
/// is too once the merge order of any project of its family changes (#5173).
#[test]
fn a_kept_task_card_is_drawn_again_as_the_clock_it_shows_moves_on() {
    redraws_cases("task-cards");
}

/// Issue #5173: with 60 plans and a reader in the middle, a setting read again, a card above
/// that comes, goes or grows, the reader's own card changing, and a sort leave the card in view
/// at its height and the focus on its disclosure (else the card's heading, never the page), and
/// replace no unchanged card, also as the whole list is drawn; what a card says of a peer's queue
/// or refused model draws it alone; a card the find hides or a group that goes hands the focus on;
/// at the pane's very top, what comes first shows, unless the focus or selected text is in a card.
#[test]
fn an_update_keeps_the_readers_place_in_tasks_and_makes_no_unchanged_card_again() {
    redraws_cases("tasks-place");
}

/// Runs one section of the live parts' pause and freshness cases (tests/live_data.test.cjs,
/// #2619) in node: app.js's live updates on the small fake page of tests/fake-page.cjs, with
/// ui/index.html's top bar, banners, feed bar, Tasks and Evidence runs.
fn live_data_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/live_data.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the live data's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Pause live updates (#2619, WCAG 2.2.2) is one toggle (aria-pressed) that holds the feed's,
/// the tasks' and the evidence runs' changes from the stream and from a reconnect, and says
/// "Paused · N updates waiting" on itself and on each part; the Ask conversation and the
/// owner's own message still show. Resume applies what was held in order, draws each part
/// once, reads the runs once and makes no toasts.
#[test]
fn pause_live_updates_holds_the_feed_tasks_and_runs_and_counts_what_waits() {
    live_data_cases("pause");
}

/// The feed, Tasks and Evidence runs each say how fresh they are ("Live · updated just now",
/// then the time through stamp()). A lost stream keeps their cards, marks them "Last seen", and
/// shows one banner with the Lost contact chip, never Failed, and "Reconnecting…", which clears
/// itself once the state loads again; a hidden tab shown again says "updated just now" (#2619).
#[test]
fn live_parts_say_how_fresh_they_are_and_a_lost_stream_shows_last_seen_under_one_banner() {
    live_data_cases("stale");
}

/// A lost stream that opens again having missed nothing (its `opened` no newer than what the
/// page knows, #3182) reads nothing again, and clears its "Reconnecting…" banner, the parts'
/// "Last seen" stamps and the pill all the same: the parts say "Live · updated just now".
#[test]
fn a_lost_stream_back_with_nothing_missed_clears_its_banner_and_last_seen() {
    live_data_cases("back");
}

#[test]
fn the_page_says_when_it_cant_reach_the_agent() {
    api_errors_case("unreachable");
}

/// A request that hasn't answered within its limit (15 s; 10 minutes for requests known to do
/// slow work; none for checks tried once) is cancelled. The page names the wait without
/// guessing why the request took so long (#2020, #3496). A download button that reads the
/// answer itself has the same limit and comes back. One that fails
/// sooner says its own error, an answer clears its limit, and the page's own cancel stays a
/// cancel (tests/api_errors.test.cjs).
#[test]
fn a_request_cancelled_at_its_limit_says_what_waited_and_for_how_long() {
    api_errors_case("held-back");
}

/// The page's own reads through api(), such as /api/state and /api/ops, have no limit: a busy
/// agent may take longer than 15 s to answer them, and the page waits for the answer and loads
/// its state, never saying the browser waits for a connection (#2020;
/// tests/api_errors.test.cjs).
#[test]
fn a_slow_answer_to_the_pages_own_read_still_loads_its_state() {
    api_errors_case("slow-state");
}

/// Resuming a run waits up to 10 s for peers to reconnect, then checks the plan, so it has the
/// limit of requests known to be slow: its button stays busy (Resuming…) past 15 s until the
/// agent answers, then shows the run it resumed in (#2020; tests/api_errors.test.cjs).
#[test]
fn a_resume_past_15_s_keeps_its_button_busy_until_the_agent_answers() {
    api_errors_case("slow-resume");
}

/// Answering a request for approval (#2349), a lead's (`POST /api/develop/approvals/{id}`) or a
/// peer's (`POST /api/approvals/{id}`), has the 10-minute limit of requests known to be slow:
/// rejecting a lead's request, or answering a peer's, reaches it, and the agent answers in a task
/// of its own however long that takes, so the page waits past 15 s for its answer
/// (tests/api_errors.test.cjs).
#[test]
fn answering_a_request_for_approval_waits_past_15_s_for_the_agents_answer() {
    api_errors_case("slow-approval");
}

fn api_errors_case(case: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("api_errors.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(case)
        .output()
        .expect("node must be installed to run the web UI request tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn the_page_loads_its_panels_only_once_signed_in() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("session_start.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the web UI sign-in tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn the_page_reloads_on_a_version_change_unless_it_has_unsaved_text() {
    reconnect_case("different-version");
}

#[test]
fn the_page_reconnects_on_the_same_version_without_a_reload_or_banner() {
    reconnect_case("same-version");
}

fn reconnect_case(case: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("ui_reconnect.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(case)
        .output()
        .expect("node must be installed to run the web UI reconnect tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Through a relay that never passes the stream on (a wedged Dev Tunnel port, #1080), the
/// page still loads its state as it starts; within 6 s its pill says "Live updates delayed:
/// refreshing every 10 s", it reads the state every 10 s and tries a new stream every 30 s;
/// once one opens the refreshing stops and the pill is live again. An open stream silent for
/// two keepalive periods counts as delayed too (tests/stream_delay.test.cjs).
#[test]
fn a_stream_that_never_opens_still_loads_the_state_and_refreshes_until_one_opens() {
    stream_delay_case("never-opens");
}

/// While live updates are delayed, a hidden tab reads nothing; shown again, it refreshes at
/// once and every 10 s from then on (tests/stream_delay.test.cjs).
#[test]
fn refreshing_while_live_updates_are_delayed_pauses_while_the_tab_is_hidden() {
    stream_delay_case("hidden");
}

/// When the agent ends a stream (its `reopen` event), the page opens the stream again at once
/// and reloads the state and the private chat, whose messages come on that stream, so a change
/// made while the stream was closed shows (tests/stream_delay.test.cjs).
#[test]
fn the_page_reopens_a_stream_the_agent_ended_and_reloads_the_state() {
    stream_delay_case("reopen");
}

/// A tab holds one stream, /api/events, which brings the private chat's messages too, and a
/// hidden tab holds none (#2020): it closes its stream as it is hidden and opens none while
/// hidden; shown again, it opens it, and the stream's open reads again the state, the skills,
/// the private chat (from scratch) and the conversation shown, as a reconnect after an error
/// does. A tab opened hidden opens its stream once shown (tests/stream_delay.test.cjs).
#[test]
fn a_hidden_tab_closes_its_stream_and_shown_again_reads_what_it_shows() {
    stream_delay_case("hidden-tab");
}

fn stream_delay_case(case: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("stream_delay.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(case)
        .output()
        .expect("node must be installed to run the web UI live update tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Through a Dev Tunnel the stream opens with its first events, before GET /api/state answers:
/// a peers event with an older peer that takes upgrade requests waits, nothing throws, and the
/// peer's card renders with the boss's name once the state arrives (tests/early_events.test.cjs).
#[test]
fn a_peers_event_before_the_page_state_waits_and_renders_once_it_loads() {
    early_events_case("early-peers");
}

#[test]
fn held_task_events_only_apply_if_newer_than_the_page_state() {
    early_events_case("early-tasks");
}

#[test]
fn events_held_while_a_state_older_than_the_stream_is_read_again_still_show() {
    early_events_case("opened-ahead");
}

#[test]
fn a_page_behind_its_events_reads_nothing_while_hidden_and_stops_after_its_retries() {
    early_events_case("chase");
}

#[test]
fn a_state_older_than_the_inbox_counts_shows_and_keeps_them() {
    early_events_case("inbox-counts");
}

#[tokio::test]
async fn the_state_watermark_separates_earlier_and_later_task_events() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page_with_executor(profile, None, Some(Arc::new(Echo))).await;
    let mut events = page.events("/api/events").await;
    let id = run_echo_task(&page, "snapshot").await;
    let mut previous = 0;
    let mut next = async || {
        let event = next_chat_event(&mut events, false).await;
        let seq = event["seq"].as_u64().expect("sequence on a live event");
        assert!(seq > previous, "{event}");
        previous = seq;
        (seq, event)
    };
    let done_seq = loop {
        let (seq, event) = next().await;
        if event["type"] == "task" && event["task"]["id"] == id && event["task"]["status"] == "done"
        {
            break seq;
        }
    };
    let snapshot = settled_state(page.port, &page.token, "/api/state").await;
    let snapshot_seq = snapshot["seq"].as_u64().expect("sequence on the state");
    assert_eq!(snapshot["tasks"][0]["id"], id);
    assert_eq!(snapshot["tasks"][0]["status"], "done");
    assert!(done_seq <= snapshot_seq);

    assert_eq!(page.call("DELETE", "/api/tasks", None).await.status, 200);
    loop {
        let (seq, event) = next().await;
        if event["type"] == "tasks" {
            assert_eq!(event["tasks"], json!([]));
            assert!(seq > snapshot_seq);
            break;
        }
    }
    drop(events);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// No count shows a number before its list has loaded, so a page that never loads (its sign-in
/// ended) shows no zeros as if they were data: each badge starts empty, with no
/// label, and takes no room until its list fills it.
#[tokio::test]
async fn no_count_shows_a_number_before_its_list_loads() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let count = regex::Regex::new(r#"<span class="count\b[^"]*"([^>]*)>([^<]*)</span>"#).unwrap();
    let badges: Vec<_> = count.captures_iter(&page).collect();
    assert!(badges.len() >= 9, "{}", badges.len());
    for badge in &badges {
        assert!(
            badge[2].trim().is_empty() && !badge[1].contains("aria-label"),
            "{}",
            &badge[0]
        );
    }
    let css = request(port, "GET", "/app.css", &host, None, None)
        .await
        .body;
    assert!(css.contains(".count:empty { display: none; }"));
    agent.shutdown().await;
}

/// Issue #3181: the page's network use at today's volume (116 Inbox requests, 42 messages in
/// the stand-in's log, 17 waiting in its queue, a 14 KB digest), the whole page loaded on a
/// virtual clock with each request's and each event's bytes counted. Shown and idle for 60 s,
/// with the agent's keepalives, it reads none of the Inbox, the stand-in's log, queue or digest,
/// and under 50 KB in all. One new stand-in question is an event for the log and one for the
/// queue, and one read of each with ?since= and If-None-Match, holding that entry alone; the
/// card shows it under Waiting for you, and the queue's reactions stay a list. One new Inbox
/// request is one read of what changed, its runs and follows 304s. Back after 5 minutes with
/// the tab hidden (which reads no collection), the stream's open reads each collection once:
/// the changed ones with since, a 304 where nothing changed, and a snoozed request removed
/// meanwhile is gone (tests/live_volume.test.cjs, run in node).
#[test]
fn an_idle_page_reads_no_collection_and_a_change_or_reconnect_reads_only_what_changed() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/live_volume.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the web UI's network volume tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the lists read only while they show and the messages read in full as
/// they are opened (tests/lazy-lists.test.cjs, #3182) in node: app.js's gates, ui/inbox.js and
/// ui/standin.js on ui/index.html's Tasks pane and Settings page, on the small fake page of
/// tests/fake-page.cjs.
fn lazy_lists_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/lazy-lists.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the lazy lists' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #3182: the whole page, loaded as a browser loads it, sends each GET once at start,
/// however many parts ask for it, and shows the feed's newest page from the state without
/// reading /api/feed. A stream the agent opens again with an `opened` no newer than what the
/// page heard reads nothing again but the private chat's catch-up; one opened after events
/// the page missed reads the state again once, and each other endpoint once in that load. The
/// feed's Show more reads the page before the newest once and puts it above. Settings reads
/// each endpoint once across sections, by address or as search results come into view, and
/// revalidates the combined plan settings by ETag (#3536, tests/load-once.test.cjs).
#[test]
fn the_page_reads_each_endpoint_once_per_load_and_the_feed_by_pages() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/load-once.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the web UI's load tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #3182: while the Tasks pane is collapsed, the page's refreshes read none of its Inbox,
/// its evidence runs or the stand-in's lists; opening the pane reads the Inbox and the runs once
/// each. The stand-in's card, in Settings, reads its queue, digest and the log's first page
/// (?limit=20) only once Settings shows it and it is scrolled into view. On a phone's width,
/// which shows one pane at a time, a pane collapsed on a wider screen reads its Inbox once it
/// shows.
#[test]
fn a_collapsed_tasks_pane_reads_no_inbox_standin_or_runs_until_it_opens() {
    lazy_lists_cases("pane");
}

/// Issue #3182: the stand-in's log comes as row summaries a page at a time; opening a message
/// reads it in full (GET /api/standin/log/{id}) once, kept as other messages are opened, and
/// Next reads the log's next page by its cursor. A log event that changes the message's row
/// reads what changed with ?since= onto the pages read, then the message shown in full again;
/// a message whose row didn't change is never read again.
#[test]
fn opening_a_standin_message_reads_its_details_once() {
    lazy_lists_cases("detail");
}
