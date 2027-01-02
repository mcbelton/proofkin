// The tests of lead sessions in the Develop tab: starting and listing them, their settings,
// what they ask and decide, and what their turns cost.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The composer's Develop tab (ui/develop.js): after Plan in its radio group, where choosing a
/// mode checks it alone and makes it the one tab stop, never the message box itself (a form,
/// whose data-mode is for its layout) nor the factory's Form and JSON (#1676); a new session
/// with This agent's providers (Codex not usable), Run task's models and the tracker's folder,
/// or, under Runs on, a peer that serves the provider chosen (not on standby, as in Run task),
/// with Run task's models for it and its folders linked to a repository,
/// Ask me first or Act on its own; the running turn's live status and Cancel turn; approval
/// cards that approve, reject with a note (an error inline, keeping it) or, for a plan, open
/// the plan editor, whose Run approves it; an approval the agent makes on its own, its card
/// saying so (and Send why it waits) until the event stream brings what came of it, even when
/// that word comes before the approval's answer, a failure with Try again (#2349);
/// what the session made; and Delete session; the
/// cards of review_pull_request, resume_run, run_plan_after and cancel_retry, of hold_merge,
/// and of the issue offered instead of a review whose pull request merged or closed meanwhile,
/// saying when (#2339); the cards of the
/// release tools, which always ask, the release events and the live checks waiting for the
/// peers' upgrade; the plans the lead drafts in the background, each "Drafting a plan for #N
/// (started HH:MM)", and their Plan drafted and Plan not drafted events (#2326); Tasks'
/// Waiting to start with Cancel; an approved run_plan_after card's Show in Tasks, to its plan
/// waiting to start or to its plan's card; a message's #N the agent says is a pull request
/// named and linked as one (#2332); and a changed message drawn again alone, the focus moving
/// to its new Show message (#3184) (tests/develop.test.cjs, run in node).
#[test]
fn the_develop_tab_runs_lead_sessions_and_answers_their_requests() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop tab tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Develop tab's session list, beside the conversation (above it when it is narrow), with
/// New session at its top: each session's title, folder, last activity and whether its lead
/// answers or waits for approval; rename in place, pin, archive and restore, delete with an
/// undo, a search over titles and messages, and how sessions are kept, the least recently
/// active archived (tests/develop_sessions.test.cjs, run in node).
#[test]
fn the_develop_session_list_renames_pins_deletes_with_undo_searches_and_says_what_is_kept() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_sessions.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop session list tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Develop tab's lead settings: New session starts with those the last session started
/// with (Provider, Runs on, Model, Reasoning, Folder and Changes), kept in the browser; Runs
/// on marks the peers paused or offline and never chooses one, even the one the last session
/// ran on. A project's lead runs on a ready agent with a folder linked to it, unless the owner
/// chose otherwise, and the form says beside Project when it doesn't (#4577). Pausing or
/// resuming a plan or a step while Lead shows names the Lead page (#4359)
/// (tests/develop_lead.test.cjs, run in node, with ui/models.js's model picker).
#[test]
fn new_develop_sessions_keep_the_last_lead_settings_and_never_default_to_a_paused_peer() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_lead.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop lead settings tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Develop tab's Runs on, as the agent says in `here` (#1813): This agent is listed first
/// and chosen when the profile is signed in to Copilot or Claude, though it serves no tasks,
/// with Model and Reasoning listing what the profile's account offers; when it isn't signed in,
/// This agent is listed but can't be chosen, and says why with the sign-in command; Codex alone
/// isn't offered; the peers are listed as before; Reasoning's first choice names where its
/// default comes from, this agent's or the peer's (#2332) (tests/develop_here.test.cjs, run in
/// node).
#[test]
fn develop_runs_on_lists_this_agent_first_when_signed_in_and_gives_the_sign_in_command_when_not() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_here.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop Runs on tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Develop tab puts the conversation first: once a session has started, its lead settings
/// fold into a one-line summary ("Copilot · peer · model · reasoning · folder · Ask me first")
/// with Change, which opens them again (Changes, and the lead the session keeps); the help
/// text is under an About disclosure (tests/develop_fold.test.cjs, run in node).
#[test]
fn develop_lead_settings_fold_into_a_summary_once_a_session_starts_and_change_opens_them() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_fold.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop settings summary tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #3047: in a Lead session, Suggest an agent for this work shows the release the
/// Factory's reuse rules (#3046) pick (name, release, what it covers, why) with Use…, which asks
/// first and then shows the plan step with a link to the agent in the Factory; when several may
/// fit, each with its gaps and a Use… on those usable now, which names the agent; or, with none
/// that fits, a draft prefilled from the goal that Create draft… creates by the name typed only
/// once sent, keeping the name when the agent refuses it; Dismiss answers it, the focus staying
/// on it; refusals show inline in the agent's words; and the conversation's messages stay as
/// they were (tests/develop_factory.test.cjs, run in node).
#[test]
fn develop_suggests_a_factory_agent_or_a_draft_and_asks_before_using_or_creating_it() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Lead's agent suggestion tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1814: the Develop tab shows keeping watch: what a session wakes on (What it made or
/// Everything the boss runs) under Change, with where its turns run and its turns a day, and
/// what keeping watch costs a day with a lighter model (#2332); the
/// agent's refusal of a second session keeping watch in its words, with Open for the one that
/// does; Pause watch, Resume watch and Stop keeping watch; its turns today, and once spent when
/// it goes on; what it did, each with its link; and the upkeep tools' asks as cards, as the
/// lead's other changes ask (tests/develop_watch.test.cjs, run in node).
#[test]
fn develop_shows_keeping_watch_its_turns_what_it_did_and_the_upkeep_tools_asks() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_watch.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop keeping watch tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Each Develop turn's cost line says, beside its tokens in and out, what a premium request is
/// for its model (its multiplier, or that Proofkin doesn't know it) and the session's total so
/// far (tests/develop_cost.test.cjs, run in node).
#[test]
fn develop_turn_cost_lines_say_the_models_multiplier_and_the_session_total() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_cost.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop cost line tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Develop tab's cards of a lead's proposals to remember, change or forget a decision of
/// the owner's (#1763): the decision in the owner's words with the message of theirs they came
/// from (Show your message focuses it), the decision it changes or forgets and any earlier one
/// it goes against, each with when and where it was said, every word set as text, never markup.
/// Approve, Reject… with a note and, to remember or change one, Edit decision…, whose field
/// approves the decision as the owner words it: an empty one is refused inline before anything
/// is sent, the agent's refusal shows in its words keeping what was typed, and one form opens
/// at a time. After its change failed, Try again approves it again as the owner did, in their
/// words if they edited it, which the card says; a page that didn't send that approval offers
/// Approve and Edit decision… again, and a request with nothing to edit Try again (#2349)
/// (tests/develop_decisions.test.cjs, run in node).
#[test]
fn develop_decision_cards_show_the_owners_words_and_take_approve_edit_or_reject() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop_decisions.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop decision card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
