// The tests of the stand-in's messages: its queue, log and digest, the reading pane, replies,
// drafts and their questions, and marking answers.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Messages' rows and reading pane and the suggested reactions show a question the same way
/// (tests/standin.test.cjs `questions`, #2742): under Question:, in a quote of its own apart
/// from when it was asked and the reply, with its saved paragraphs and line breaks, numbered
/// and bulleted items with their markers as written, and tables' rows and cells (by tabs or
/// `|`s), surplus blank lines collapsed, also for an entry logged before question_shown. A
/// number inside a line starts no item, and HTML, Markdown and link-like text stay text. A long
/// question is clamped, with a button the keyboard reaches that shows it whole and folds it
/// again, which a redraw keeps along with its focus; a long token stays whole and wraps. Runs on
/// the page's own scripts with the entries given, so no agent is needed.
#[test]
fn the_standin_shows_a_question_as_it_was_laid_out_in_the_queue_the_log_and_the_reactions() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .args(["questions", "no-agent", "no-token"])
        .output()
        .expect("node must be installed to run the Stand-in card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Stand-in's reading pane shows a Teams question's formatting and a held draft's, from the
/// sanitized HTML the API gives (tests/standin.test.cjs `formatted`, #2825), drawn inert: bold,
/// italics, lists, code and paragraphs kept; a link shows the host it goes to after its text and
/// opens in a new tab with no referrer; a hidden character shows as a marker with the count of
/// them first. An image, an event handler, a style, a comment and a link to anything but a web
/// address in it are never drawn, escaped HTML stays text, nothing is requested, and a question
/// in plain text and a draft without HTML stay text. Runs on the page's own scripts with the
/// entries given, so no agent is needed.
#[test]
fn the_standin_reading_pane_shows_a_questions_and_a_held_drafts_formatting_inert() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .args(["formatted", "no-agent", "no-token"])
        .output()
        .expect("node must be installed to run the Stand-in card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Stand-in card's Messages (tests/standin.test.cjs `messages`, #2749) list what waits for
/// you and the log once each, in two views, Waiting for you (n), first when something waits, and
/// All messages (n). Search by sender, place or question and the decision filter narrow the rows,
/// with counts, an empty text that names what found nothing, a reset that puts focus back in the
/// search, and paging. The list is one Tab stop that the arrow keys, Home and End move through; a
/// row opens its message in the reading pane beside it, with Previous and Next, and on a narrow
/// screen the message replaces the list, with Back to the same row. The selection is kept by ID
/// across refreshes, and the jump buttons reach the suggested reactions and the digest. Runs on
/// the page's own scripts with the entries given, so no agent is needed.
#[test]
fn the_standin_messages_list_the_queue_and_log_once_with_search_filter_reading_pane_and_keyboard() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .args(["messages", "no-agent", "no-token"])
        .output()
        .expect("node must be installed to run the Stand-in card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Stand-in's reading pane (#2749) shows the picked message once: its question, with a
/// long one folded and its long link whole, then the stand-in's response as a card of its own
/// with a badge for what became of it (posted, held, practice, failed, dry run, no reply), its
/// reasons and sources folded, a status line apart from it and the diagnostics folded. Who
/// asked, where the answer goes and the buttons stay in a bar the pane keeps in view; View
/// reply takes focus to the response; an unfolded part stays open when the pane shows again.
/// Picking messages sends nothing, and Done acts on the message shown, then shows the next
/// message that waits with focus on its first button. Runs on the page's own scripts with
/// synthetic entries, so no agent is needed.
#[test]
fn the_standin_reading_pane_shows_the_response_inline_with_its_status_apart_and_moves_on() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .args(["reading", "no-agent", "no-token"])
        .output()
        .expect("node must be installed to run the Stand-in card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Stand-in's reading pane (#2749) answers and edits inline: Answer… and Edit… open a reply
/// right under the stand-in's response, focus in it, saying by its buttons where it goes
/// before anything is sent, and its row says a reply is unsent. Each message keeps its own
/// reply, in memory only, as the owner moves between messages, searches, switches views and
/// goes back, and a refresh of the queue keeps what was typed and the focus. Where it goes
/// having changed, it says so and sending asks first; a message no longer waiting keeps the
/// text but sends nothing. Hide and Escape fold it to its start with Resume; Cancel and
/// Discard ask only when something changed, and Keep editing keeps it. Save draft and Send
/// work on an edit; after a send the next message that waits shows. A draft lands only in its
/// own reply while the owner reads another. Reading and moving between replies sends nothing.
/// Runs on the page's own scripts with synthetic entries, so no agent is needed.
#[test]
fn the_standin_reading_pane_replies_and_edits_inline_keeping_each_messages_draft() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .args(["compose", "no-agent", "no-token"])
        .output()
        .expect("node must be installed to run the Stand-in card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs the acceptance case `name` of the Stand-in reading pane's inline response card and
/// reply (tests/standin_reply.test.cjs, #2749) with `node --test`: the page's own scripts with
/// synthetic messages, every request answered by a stub of the routes the case expects, at a
/// desktop width and at 390 px. The case must run, once, and pass.
fn standin_reply_case(name: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin_reply.test.cjs");
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap", "--test-name-pattern"])
        .arg(format!("^{}$", regex::escape(name)))
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Stand-in reply tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{name}: {stdout}{stderr}");
    assert!(
        stdout.lines().any(|line| line.trim() == "# pass 1"),
        "{name} must run once: {stdout}"
    );
}

/// The reading pane's response card, at both widths: each reply's badge (Posted, Held,
/// Practice, Failed, Dry run) with its explanation; Why, Sources and the confidence checks
/// folded; an unfolded one stays so across messages and a refresh, focus on it; reading sends
/// nothing.
#[test]
fn the_standin_response_card_says_what_became_of_each_reply_and_folds_its_details() {
    standin_reply_case(
        "The response card says what became of each reply and why, and folds its reasons, \
         sources and checks",
    );
}

/// At both widths, a long question shows clamped, its link whole, until Show the whole
/// question, and stays whole through a refresh; View reply takes focus to the response.
#[test]
fn the_standin_reading_pane_expands_a_long_question_and_view_reply_focuses_the_response() {
    standin_reply_case(
        "A long question shows clamped until it is expanded, and View reply takes focus to the \
         response",
    );
}

/// At both widths, Answer… opens a reply under the response saying where it goes; when a
/// refresh changes where, it says so and sending asks first: Cancel sends nothing and keeps
/// the text, confirming sends one POST with an Idempotency-Key, and the next message shows.
#[test]
fn the_standin_inline_reply_asks_before_sending_to_a_place_that_changed() {
    standin_reply_case(
        "Answer… shows where the reply goes, and a send to a place that changed asks first: \
         Cancel sends nothing, confirming sends it once",
    );
}

/// At both widths, Edit… on a held reply shows where Send posts it; Save draft saves the edit
/// unsent, focus back on Edit…; Send then posts it as edited, once, and the next message shows.
#[test]
fn the_standin_inline_edit_of_a_held_reply_saves_then_sends_it_as_edited() {
    standin_reply_case(
        "Edit… on a held reply saves the edit as its draft, then Send posts it as edited",
    );
}

/// At both widths, each message keeps its own reply across picking rows, Previous and Next, and
/// a refresh while the model drafts one: the draft lands in its own reply only, and the reply
/// being typed keeps its text and focus. Only the draft reaches the agent.
#[test]
fn the_standin_inline_replies_stay_with_their_messages_across_moves_and_a_refresh() {
    standin_reply_case(
        "Each message keeps its own reply across picking, Previous and Next, and a refresh while \
         a draft is made",
    );
}

/// At both widths, Hide and Escape fold a reply to its start with Resume, which keeps focus
/// through a refresh; Resume and Answer… show it again as it was. Nothing is sent.
#[test]
fn the_standin_inline_reply_hides_and_resumes_through_a_refresh() {
    standin_reply_case(
        "Hide folds a reply to its start with Resume, and Escape does too, through a refresh",
    );
}

/// At both widths, Cancel and Discard drop an unchanged reply at once and ask before dropping a
/// changed one: Keep editing keeps it, Discard drops it. A held reply's Discard asks too:
/// cancelled, nothing is sent; confirmed, one POST drops the draft and the message still waits.
#[test]
fn the_standin_inline_reply_asks_before_discarding_only_what_would_be_lost() {
    standin_reply_case(
        "Discard asks first only when something would be lost: cancelled it keeps the reply, \
         confirmed it drops it",
    );
}

/// At both widths, refreshes that add a message, take one away and reorder the list leave a
/// reply with the message it was started on, in that card only, and its send posts to that
/// message, where it was shown to go, without asking.
#[test]
fn a_refresh_never_changes_which_message_a_standin_inline_reply_goes_to() {
    standin_reply_case("A refresh never changes which message a reply goes to");
}

/// At both widths, after Done, a held reply's Send and an inline answer's send, the next
/// message that waits shows in the reading pane (the nearest before it after the last), focus
/// on its first button.
#[test]
fn the_standin_reading_pane_moves_to_the_next_waiting_message_after_done_and_a_send() {
    standin_reply_case(
        "After Done, and after a send, the next message that waits shows, focus on its first \
         button",
    );
}

/// At both widths, a held reply's own Send in the bar is disabled while an Edit… or Answer…
/// reply to it is being written, hidden too, so only the reply's Send posts what was typed;
/// discarded, it sends again.
#[test]
fn the_standin_held_replys_send_waits_while_a_reply_to_it_is_written() {
    standin_reply_case(
        "A held reply's own Send waits while a reply to it is being written, hidden too",
    );
}

/// At both widths, a refresh that lists a newer message first keeps the row picked (the 20th
/// of All messages) in the list, marked and focused, and Back focuses it; another view lists
/// from its first rows again.
#[test]
fn a_standin_refresh_keeps_the_picked_row_in_the_list() {
    standin_reply_case(
        "A refresh that lists newer messages first keeps the row picked, and focused, in the list",
    );
}

/// At both widths, a reply to a message that leaves the queue and the log stays picked as the
/// reply last knew it, nothing of it sendable; All messages lists it with its unsent reply, and
/// discarded, after asking, it goes. Nothing is sent.
#[test]
fn a_standin_reply_to_a_message_that_left_the_log_stays_to_read_and_discard() {
    standin_reply_case(
        "A reply to a message that left the queue and the log stays to read and discard, sending \
         nothing",
    );
}

/// At both widths, Done and a held reply's Send that finish after another message was picked
/// leave that message in the reading pane, focus where it was.
#[test]
fn a_standin_action_finished_after_another_message_is_picked_keeps_the_pane() {
    standin_reply_case(
        "Done or Send finished after another message is picked leaves the pane and focus on that \
         one",
    );
}

/// At both widths, taking the mark off an answer that still waits (its entry has no mark)
/// shows Right and Wrong unpressed.
#[test]
fn taking_the_mark_off_a_waiting_standin_answer_shows_it_unmarked() {
    standin_reply_case("Taking the mark off an answer that still waits shows it unmarked");
}

/// At both widths, a reply started with no topics offers the topics added meanwhile, keeps the
/// one picked while it is still there, and with none left can't be saved, keeping what was typed.
#[test]
fn a_standin_replys_topics_follow_the_topics_as_they_change() {
    standin_reply_case("A reply's topics follow the topics added and removed while it is written");
}

/// At both widths, a draft shows the kind of response it suggests and why above Your answer; a
/// confirmation has no button of its own, as Send to asker sends it; Undo brings back the
/// suggestion.
#[test]
fn a_standin_draft_shows_its_suggested_kind_and_why_with_that_kinds_action() {
    standin_reply_case(
        "A draft says which kind of response it suggests and why, above Your answer, with that \
         kind's action",
    );
}

/// At both widths, an FYI draft leaves Your answer empty even when the model wrote advice in
/// its answer, focus on Mark done; Draft a reply anyway that still gets an FYI leaves Your
/// answer as the owner left it, saying so; Mark done marks the message done and shows the next
/// one.
#[test]
fn a_standin_fyi_draft_leaves_the_answer_empty_and_mark_done_marks_it_done() {
    standin_reply_case(
        "An FYI leaves Your answer empty, whatever advice the model wrote, and Mark done marks the \
         message done",
    );
}

/// At both widths, a react draft offers React with its emoji: one the agent couldn't add stays
/// a suggestion, saying why; a refused request shows the server's words; one added marks the
/// message done, and the reply goes with it as the next message shows.
#[test]
fn a_standin_react_draft_reacts_or_says_why_the_reaction_stays_a_suggestion() {
    standin_reply_case(
        "A reaction is added with React, or stays a suggestion where reactions are refused, \
         saying why",
    );
}

/// At both widths, a held draft whose kind sends no text shows the suggestion and why, never
/// the model's advice as an answer, has no Send, and Answer… on it starts with Your answer
/// empty.
#[test]
fn a_standin_held_draft_that_sends_no_text_shows_its_suggestion_without_send() {
    standin_reply_case(
        "A held draft that sends no text shows its suggestion, not the model's advice, and offers \
         no Send",
    );
}

/// At both widths, the stand-in's questions show above Your answer, each with where it comes
/// from and a box, focus on the first; Draft with your answers sends only the answers given,
/// trimmed, an answered question stays with its answer, and Draft without the questions sends
/// kind "answer" without them.
#[test]
fn the_standin_drafts_questions_take_answers_that_the_next_draft_sends() {
    standin_reply_case(
        "The stand-in's questions show with where each comes from; Draft with your answers sends \
         those given, Draft without the questions none",
    );
}

/// At both widths, after a reload a reply shows the message's open questions and the answers
/// the agent kept for it, filled in. Nothing is sent.
#[test]
fn the_standin_drafts_open_questions_and_kept_answers_come_back_after_a_reload() {
    standin_reply_case(
        "The stand-in's open questions and your kept answers come back with the message after a \
         reload",
    );
}

/// At both widths, clearing an answer the agent kept sends it empty with the next draft, so the
/// question is open again and the old answer doesn't come back; each answer box takes at most
/// the 1,000 characters Draft takes.
#[test]
fn clearing_a_kept_standin_answer_opens_its_question_again() {
    standin_reply_case(
        "Clearing a kept answer opens its question again, and each answer box takes what Draft \
         takes",
    );
}

/// At both widths (#3801), a row says how many questions for the owner its message has, the
/// status line how many messages have some, and the checkbox lists only those.
#[test]
fn the_standin_messages_count_and_filter_the_questions_for_the_owner() {
    standin_reply_case(
        "A row counts the questions for you, and Waiting for you can show only those",
    );
}

/// At both widths (#3801), the reading pane lists the open questions with where each comes from
/// and the draft's reason; Answer the questions, and Answer…, focus the first one still open,
/// and the reply shows the reason kept with them.
#[test]
fn the_standin_reading_pane_lists_the_questions_and_opens_the_reply_at_the_first() {
    standin_reply_case(
        "The reading pane lists the questions for you, and Answer the questions opens the reply \
         at the first open one",
    );
}

/// At both widths (#3801), an answer typed is saved with no draft asked for and is there after a
/// reload; emptied, it is saved so and its question counts as open again.
#[test]
fn a_typed_standin_answer_is_saved_without_a_draft_and_survives_a_reload() {
    standin_reply_case(
        "An answer typed is saved without Draft, comes back after a reload, and emptied opens \
         its question again",
    );
}

/// At both widths (#3801), a save of the answers that fails says why and keeps them typed, the
/// page asks before it goes while any isn't saved, and Save answers tries again.
#[test]
fn standin_answers_that_cannot_be_saved_warn_before_the_page_goes() {
    standin_reply_case(
        "Answers that can't be saved say why, stay typed, and have the page warn before it goes \
         until they are",
    );
}

/// At both widths (#3801), an answer changed and saved while the model drafts stays when the
/// draft lands, instead of the older one the draft was sent.
#[test]
fn a_standin_answer_changed_while_the_model_drafts_stays() {
    standin_reply_case(
        "An answer changed and saved while the model drafts stays, not the one the draft was sent",
    );
}

/// At both widths (#3801), an answer cleared while its first save is under way is saved again,
/// cleared, so the agent doesn't keep the old one.
#[test]
fn a_standin_answer_cleared_during_its_save_is_saved_cleared() {
    standin_reply_case("An answer cleared while its first save is under way is saved cleared");
}

/// At both widths (#3801), Send, React and Mark done save the answers typed just before with the
/// message first, and when that fails do nothing else and keep the reply open, saying why.
#[test]
fn completing_a_standin_reply_saves_the_typed_answers_first() {
    standin_reply_case(
        "Send, React and Mark done save the answers just typed first, and keep the reply open \
         when they can't be saved",
    );
}

/// At both widths (#3803), the reply shows one button per intent with no draft, with questions,
/// with an answer typed and with a written draft: Draft, named for what it sends, Draft without
/// the questions only while they show, Redraft only over text, and one that sends.
#[test]
fn a_standin_reply_shows_one_button_per_intent_in_each_state() {
    standin_reply_case(
        "A reply shows one button per intent in each state: no draft, questions, answers and a \
         written draft",
    );
}

/// At both widths (#3803), Draft is disabled, saying why, while every answer box is empty; text
/// in one, or a kept answer cleared, even once that is saved, enables it.
#[test]
fn a_standin_draft_waits_while_every_answer_is_empty() {
    standin_reply_case(
        "Draft waits, saying why, while every answer is empty, until one is typed or a kept one \
         is cleared",
    );
}

/// At both widths (#3803), what a draft went without is listed only where its Used line doesn't
/// say it, and all of it is when an older agent gives no Used line.
#[test]
fn what_a_standin_draft_went_without_is_said_once() {
    standin_reply_case(
        "What a draft went without is said once, in the Used line or in the list under it",
    );
}

/// At both widths (#3803), opening or resuming the reply scrolls to its start and to the draft
/// buttons, which come after the questions and before Your answer.
#[test]
fn a_standin_reply_opens_with_its_draft_buttons_in_view() {
    standin_reply_case(
        "A reply opens at its start with the draft buttons in view, above Your answer",
    );
}

/// At both widths (#3799), each question with an answer has Remember for later beside it. Save
/// has the agent keep the answer as typed, then remembers it with the labels picked; Cancel and
/// Escape save nothing. The page then says where the answer went, until it changes.
#[test]
fn an_answered_standin_question_is_remembered_with_its_labels_only_on_save() {
    standin_reply_case(
        "Remember for later saves an answer as a memory item with the labels picked, only once \
         Save is pressed",
    );
}

/// At both widths (#3799), Remember for later can add the answer to a topic's FAQ instead, the
/// message's own topic first; a refusal shows by its field and keeps what was picked.
#[test]
fn an_answered_standin_question_goes_to_a_topics_faq_and_a_refusal_keeps_the_picks() {
    standin_reply_case(
        "Remember for later adds an answer to a topic's FAQ, and a refusal keeps what was picked",
    );
}

/// At both widths (#3799), an answer the agent couldn't keep with its message isn't remembered,
/// and the panel says why.
#[test]
fn an_unsaved_standin_answer_is_not_remembered() {
    standin_reply_case(
        "An answer the agent couldn't keep isn't remembered, and Remember for later says why",
    );
}

/// At both widths (#3799), a message already done offers Remember for later in the reading
/// pane, and a refresh keeps the open panel.
#[test]
fn a_done_standin_message_still_offers_remember_for_later() {
    standin_reply_case(
        "The reading pane offers Remember for later on a message already done, its panel kept \
         through a refresh",
    );
}

/// At both widths (#3799), Context… lists what Settings lets drafts look up, each with a box and
/// why the draft goes without it, if so; one unticked is sent as off with that draft.
#[test]
fn a_standin_drafts_context_lists_what_settings_allow() {
    standin_reply_case(
        "Context… lists what Settings lets drafts look up, and turns one off for that draft only",
    );
}

/// At both widths (#3801), the message picked is in the address; the address opens it after a
/// reload, Back closes it, and a link to one no row lists reads it, or says it is gone.
#[test]
fn the_open_standin_message_is_in_the_address() {
    standin_reply_case(
        "The message open is in the address, which a reload, Back or a link opens again",
    );
}

/// The ids of the log entries in `list`, in order.
fn entry_ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect()
}

/// The stand-in's confidence score over the web UI's API, for the owner's page only:
/// `GET /api/standin` serves whether answers carry the confidence label and the default
/// thresholds, and `PUT /api/standin` turns the label off; a topic and a listed chat take
/// `post_at` and `draft_at`, refused above 100 or crossed, naming the field. A draft held in
/// the queue is edited, refused a send to a peer's question it can't post to, and discarded,
/// keeping the message taken; a question without a draft has none to send. An answer in the
/// log is marked right, which a taken message can't be, and a mark that is neither right nor
/// wrong is refused.
#[tokio::test]
async fn the_standin_api_sets_thresholds_and_the_label_handles_drafts_and_marks_answers() {
    use proofkin::standin::drafts::Draft;
    use proofkin::standin::log::Entry;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let call = |method: &'static str, path: String, body: Value, status: u16| {
        let token = token.clone();
        async move { standin_call(port, &token, method, &path, body, status).await }
    };

    let state = call("GET", "/api/standin".into(), Value::Null, 200).await;
    let defaults = &state["confidence"];
    assert_eq!(
        (
            &defaults["label"],
            &defaults["post_at"],
            &defaults["draft_at"]
        ),
        (&json!(true), &json!(80), &json!(50))
    );
    let off = json!({ "confidence_label": false });
    let state = call("PUT", "/api/standin".into(), off, 200).await;
    assert_eq!(state["confidence"]["label"], false);
    let wrong = json!({ "confidence_label": "no" });
    let refused = call("PUT", "/api/standin".into(), wrong, 400).await;
    assert_eq!(refused["field"], "confidence_label");

    let pay = "/api/standin/topics/payments-release".to_owned();
    let topic = |post_at: Value, draft_at: Value| {
        json!({
            "about": "The payments release", "knowledge": ["payments-release"],
            "post_at": post_at, "draft_at": draft_at,
        })
    };
    let state = call("PUT", pay.clone(), topic(json!(85), json!(60)), 200).await;
    assert_eq!(state["topics"][0]["post_at"], 85);
    assert_eq!(state["topics"][0]["draft_at"], 60);
    let crossed = call("PUT", pay.clone(), topic(json!(40), json!(60)), 400).await;
    assert_eq!(crossed["field"], "draft_at", "{crossed}");
    let high = call("PUT", pay.clone(), topic(json!(101), Value::Null), 400).await;
    assert_eq!(high["field"], "post_at", "{high}");

    let chat = |post_at: u8, draft_at: u8| {
        json!({ "chats": [{
            "id": "19:design@thread.v2", "name": "Design review", "kind": "group",
            "post_at": post_at, "draft_at": draft_at,
        }]})
    };
    let listening = "/api/standin/listening".to_owned();
    let saved = call("PUT", listening.clone(), chat(90, 70), 200).await;
    assert_eq!(saved["chats"][0]["post_at"], 90);
    assert_eq!(saved["chats"][0]["draft_at"], 70);
    let crossed = call("PUT", listening, chat(50, 70), 400).await;
    assert_eq!(crossed["field"], "chats[0].draft_at", "{crossed}");

    standin_logged(&profile);
    let path = profile.standin_log_path();
    let mut entries: Vec<Entry> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let taken = entries.iter().find(|e| e.id == "b2b2b2b2").unwrap().clone();
    let peer = entries.iter().find(|e| e.id == "c3c3c3c3").unwrap().clone();
    let draft = Draft::of(
        "payments-release",
        "It ships on Friday.".to_owned(),
        Vec::new(),
        None,
    );
    entries.push(Entry {
        id: "f6f6f6f6".into(),
        draft: Some(draft.clone()),
        ..taken
    });
    entries.push(Entry {
        id: "c7c7c7c7".into(),
        draft: Some(draft),
        ..peer
    });
    let lines: String = entries
        .iter()
        .map(|entry| format!("{}\n", serde_json::to_string(entry).unwrap()))
        .collect();
    std::fs::write(&path, lines).unwrap();

    for (method, path) in [
        ("POST", "/api/standin/queue/f6f6f6f6/send"),
        ("POST", "/api/standin/queue/f6f6f6f6/edit"),
        ("POST", "/api/standin/queue/f6f6f6f6/discard"),
        ("POST", "/api/standin/log/a1a1a1a1/mark"),
    ] {
        let response = call_ui(port, None, method, path, json!({})).await;
        assert_eq!(response.status, 401, "{method} {path}: {}", response.body);
    }
    let queue = |id: &str, action: &str| format!("/api/standin/queue/{id}/{action}");
    let edit = json!({ "text": "It ships on Friday, after the review." });
    let edited = call("POST", queue("f6f6f6f6", "edit"), edit, 200).await;
    let shown = &edited["draft"]["draft"];
    assert_eq!(shown["answer"], "It ships on Friday, after the review.");
    assert!(shown["edited"].is_u64(), "{edited}");
    let empty = call(
        "POST",
        queue("f6f6f6f6", "edit"),
        json!({ "text": " " }),
        400,
    )
    .await;
    assert_eq!(empty["field"], "text");
    let to_peer = call("POST", queue("c7c7c7c7", "send"), json!({}), 400).await;
    assert_eq!(to_peer["field"], "send", "{to_peer}");
    let none = call("POST", queue("b2b2b2b2", "send"), json!({}), 400).await;
    assert_eq!(none["field"], "id", "{none}");
    let discarded = call("POST", queue("f6f6f6f6", "discard"), json!({}), 200).await;
    assert!(
        discarded["draft"]["draft"]["discarded"].is_u64(),
        "{discarded}"
    );
    assert!(
        entry_ids(&discarded["queue"]).contains(&"f6f6f6f6"),
        "the message stays taken"
    );

    let mark = |id: &str| format!("/api/standin/log/{id}/mark");
    let marked = call("POST", mark("a1a1a1a1"), json!({ "mark": "right" }), 200).await;
    assert_eq!(marked["marked"]["mark"], "right");
    let taken = call("POST", mark("b2b2b2b2"), json!({ "mark": "right" }), 400).await;
    assert_eq!(taken["field"], "id");
    let maybe = call("POST", mark("a1a1a1a1"), json!({ "mark": "maybe" }), 400).await;
    assert_eq!(maybe["field"], "mark");
    let cleared = call("POST", mark("a1a1a1a1"), json!({ "mark": null }), 200).await;
    assert_eq!(cleared["marked"].get("mark"), None, "{cleared}");
    agent.shutdown().await;
}

/// The web UI's stand-in queue and log, for the owner's page only (each endpoint refuses a
/// request without the access token). The queue lists the taken messages not marked done, as
/// `proofkin standin queue` does, oldest first, each with who asked, when, where and the
/// question. The log lists the decisions newest first, as `proofkin standin log` keeps them
/// (not a question past the retention period that no longer waits), each with its reply,
/// sources and reason; `since` keeps only the newer ones, and a `since` it can't read is
/// refused naming it. Marking a question done refuses an answered or skipped question and an
/// ID the log doesn't have in `log::mark_done`'s words, naming the field `id`, and changes
/// nothing; a taken message leaves the queue, stays in the log with when it was marked done,
/// and a second Done keeps that time.
#[tokio::test]
async fn the_standin_api_lists_the_queue_and_the_log_and_marks_only_a_taken_message_done() {
    use proofkin::standin::log;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let now = standin_logged(&profile);

    for (method, path) in [
        ("GET", "/api/standin/queue"),
        ("GET", "/api/standin/log"),
        ("POST", "/api/standin/queue/b2b2b2b2/done"),
        ("POST", "/api/standin/log/b2b2b2b2/reaction/dismiss"),
    ] {
        let response = call_ui(port, None, method, path, Value::Null).await;
        assert_eq!(response.status, 401, "{method} {path}: {}", response.body);
    }
    // A question without a suggested reaction has none to dismiss: refused, naming the field.
    let dismiss = "/api/standin/log/b2b2b2b2/reaction/dismiss";
    let refused = standin_call(port, &token, "POST", dismiss, Value::Null, 400).await;
    assert_eq!(refused["field"], "id", "{refused}");
    let why = "the question b2b2b2b2 has no suggested reaction waiting for you";
    assert_eq!(refused["error"], why);
    let get = |path: &'static str| {
        let token = token.clone();
        async move { standin_call(port, &token, "GET", path, Value::Null, 200).await }
    };

    let queue = get("/api/standin/queue").await;
    assert_eq!(entry_ids(&queue["queue"]), ["c3c3c3c3", "b2b2b2b2"]);
    let cli: Vec<String> = log::queue(&profile, now)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(
        entry_ids(&queue["queue"]),
        cli,
        "as `standin queue` lists it"
    );
    let bob = &queue["queue"][0];
    assert_eq!(bob["asker"], json!({ "id": "bob", "name": "bob" }));
    assert_eq!(bob["where"], "bob");
    assert_eq!(bob["question"], "Who owns the billing service?");
    assert_eq!(bob["question_shown"], "Who owns the billing service?");
    assert_eq!(bob["chat_name"], "bob");
    let megan = &queue["queue"][1];
    assert_eq!(megan["where"], "19:design@thread.v2");
    assert_eq!(
        megan["chat_name"], "a group chat with Megan Bowen",
        "{megan}"
    );
    assert_eq!(bob["at_ms"], json!((now - 2 * 86_400) * 1000));
    assert_eq!(bob["decision"], "take-message");
    assert_eq!(bob["waits"], true);
    assert_eq!(bob["done_ms"], Value::Null);

    let all = get("/api/standin/log").await;
    let newest_first = ["a1a1a1a1", "b2b2b2b2", "d4d4d4d4", "c3c3c3c3", "e5e5e5e5"];
    assert_eq!(entry_ids(&all["log"]), newest_first, "{all}");
    assert_eq!(all["since"], Value::Null);
    assert_eq!(all["retention"]["days"], 30);
    assert_eq!(all["queue_days"], log::QUEUE_DAYS);
    let answered = &all["log"][0];
    assert_eq!(answered["decision"], "answer");
    assert_eq!(
        answered["reply"],
        "Alice's stand-in (AI): The payments release ships on Friday."
    );
    assert_eq!(answered["reason"], "the topic payments-release answers it");
    assert_eq!(answered["topic"], "payments-release");
    assert_eq!(
        answered["sources"][0]["link"],
        "https://wiki.contoso.com/payments"
    );
    assert_eq!(answered["sources"][1]["link"], "javascript:alert(1)");
    assert_eq!(answered["posting"]["result"], "posted");
    assert_eq!(answered["waits"], false);
    assert_eq!(all["log"][1]["reasons"].as_array().unwrap().len(), 2);
    assert_eq!(all["log"][2]["decision"], "skip");
    assert_eq!(all["log"][2].get("reply"), None, "a skip has no reply");
    assert_eq!(all["log"][4]["done_ms"], json!((now - 86_400) * 1000));
    let kept: Vec<String> = log::entries(&profile, now, 30 * 86_400, None)
        .unwrap()
        .into_iter()
        .rev()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(entry_ids(&all["log"]), kept, "as `standin log` keeps it");

    let recent = get("/api/standin/log?since=1d").await;
    assert_eq!(
        entry_ids(&recent["log"]),
        ["a1a1a1a1", "b2b2b2b2", "d4d4d4d4"]
    );
    assert_eq!(recent["since"], 86_400);
    let bad = standin_call(
        port,
        &token,
        "GET",
        "/api/standin/log?since=soon",
        Value::Null,
        400,
    )
    .await;
    assert_eq!(bad["field"], "since", "{bad}");
    assert_eq!(bad["error"], log::parse_since("soon").unwrap_err());

    // Refused: an answered question, a skipped one, and an ID the log doesn't have.
    let before = std::fs::read(profile.standin_log_path()).unwrap();
    for id in ["a1a1a1a1", "d4d4d4d4", "00000000"] {
        let path = format!("/api/standin/queue/{id}/done");
        let refused = call_ui(port, Some(&token), "POST", &path, Value::Null).await;
        assert_eq!(refused.status, 400, "{id}: {}", refused.body);
        let refused = refused.json();
        assert_eq!(refused["field"], "id", "{refused}");
        let expected = log::mark_done(&profile, id, now).unwrap_err();
        assert_eq!(refused["error"], format!("{expected:#}"), "{id}");
    }
    let answered_why = call_ui(
        port,
        Some(&token),
        "POST",
        "/api/standin/queue/a1a1a1a1/done",
        Value::Null,
    )
    .await
    .json();
    assert!(
        answered_why["error"]
            .as_str()
            .unwrap()
            .contains("the stand-in decided answer for it"),
        "{answered_why}"
    );
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        before,
        "a refused Done changed the log"
    );

    // Done: out of the queue, in the log with when.
    let done = standin_call(
        port,
        &token,
        "POST",
        "/api/standin/queue/b2b2b2b2/done",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(done["done"]["id"], "b2b2b2b2");
    assert_eq!(done["done"]["waits"], false);
    let marked = done["done"]["done_ms"]
        .as_u64()
        .expect("when it was marked done");
    assert!(marked >= now * 1000, "{done}");
    assert_eq!(entry_ids(&done["queue"]), ["c3c3c3c3"]);
    assert_eq!(
        entry_ids(&get("/api/standin/queue").await["queue"]),
        ["c3c3c3c3"]
    );
    let later = get("/api/standin/log").await;
    assert_eq!(
        entry_ids(&later["log"]),
        newest_first,
        "it stays in the log"
    );
    assert_eq!(later["log"][1]["done_ms"], marked);
    let again = standin_call(
        port,
        &token,
        "POST",
        "/api/standin/queue/b2b2b2b2/done",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(
        again["done"]["done_ms"], marked,
        "a second Done keeps the time"
    );
    let cli: Vec<String> = log::queue(&profile, now + 60)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(cli, ["c3c3c3c3"], "`standin queue` agrees");
    agent.shutdown().await;
}

/// The web UI answers a question in the queue for the owner's page only (401 without the
/// access token). Send to asker and Save to topic together post the owner's answer through
/// Work IQ (here the fake Work IQ CLI) in the question's own Teams chat, quoting its message,
/// with the text as written and no AI label, and add the question and answer to the topic's
/// knowledge as an FAQ entry answered by Alice Smith on the day; the question leaves the
/// queue, marked done, and the log keeps the answer, the posted message and the topic. Save
/// to topic alone answers a peer's question. Refused, naming the field and changing nothing:
/// a send to a peer's question, an empty answer, neither send nor save, a topic the stand-in
/// doesn't have, an answered question, an unknown field, and a question already answered.
#[tokio::test]
async fn the_standin_api_answers_a_queued_question_sending_it_to_the_asker_and_saving_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_actions(&profile);
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    standin_logged(&profile);
    let knowledge = || {
        let kb = profile.knowledge();
        kb.read_if_exists("payments-release").unwrap().unwrap()
    };
    let actions = || standin_actions(cli_state.path());
    let answer = "Yes: I'll review it on Thursday.";
    let both = json!({ "text": answer, "send": true, "topic": "payments-release" });
    let path = "/api/standin/queue/b2b2b2b2/answer";
    let unauthorized = call_ui(port, None, "POST", path, both.clone()).await;
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);

    let log_before = std::fs::read(profile.standin_log_path()).unwrap();
    let kb_before = knowledge();
    for (id, body, field, why) in [
        (
            "c3c3c3c3",
            json!({ "text": answer, "send": true }),
            "send",
            "in bob",
        ),
        (
            "b2b2b2b2",
            json!({ "text": " ", "send": true }),
            "text",
            "write your answer",
        ),
        (
            "b2b2b2b2",
            json!({ "text": answer }),
            "send",
            "save it to a topic, or both",
        ),
        (
            "b2b2b2b2",
            json!({ "text": answer, "topic": "billing" }),
            "topic",
            "no topic",
        ),
        (
            "a1a1a1a1",
            both.clone(),
            "id",
            "the stand-in decided answer",
        ),
        (
            "b2b2b2b2",
            json!({ "text": answer, "to": "x" }),
            "answer.to",
            "no field 'to'",
        ),
    ] {
        let path = format!("/api/standin/queue/{id}/answer");
        let refused = standin_call(port, &token, "POST", &path, body, 400).await;
        assert_eq!(refused["field"], field, "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(why), "{why:?} isn't in {error:?}");
    }
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        log_before,
        "a refused answer changed the log"
    );
    assert_eq!(knowledge(), kb_before);
    assert_eq!(actions(), Vec::<Value>::new(), "a refused answer was sent");

    let answered = standin_call(port, &token, "POST", path, both.clone(), 200).await;
    assert_eq!(
        actions(),
        [json!({
            "actionUrl": "/chats/19:design@thread.v2/messages/replyWithQuote",
            "jsonBody": {
                "messageIds": ["1700000000002"],
                "replyMessage": {
                    "body": { "contentType": "html", "content": format!("<p>{answer}</p>") },
                },
            },
        })],
        "posted in Megan's chat, quoting her question, without a label"
    );
    let entry = &answered["answered"];
    assert_eq!(entry["id"], "b2b2b2b2");
    assert_eq!(entry["waits"], false);
    assert!(entry["done_ms"].is_u64(), "{entry}");
    let logged = &entry["answers"][0];
    assert_eq!(logged["text"], answer);
    assert_eq!(logged["sent"]["result"], "posted");
    assert_eq!(logged["sent"]["id"], "reply-1");
    assert_eq!(
        logged["saved"],
        json!({ "topic": "payments-release", "knowledge": "payments-release" })
    );
    let at = logged["at"].as_i64().unwrap();
    assert_eq!(logged["at_ms"], json!(at * 1000));
    let day = chrono::DateTime::from_timestamp(at, 0)
        .unwrap()
        .format("%Y-%m-%d");
    assert_eq!(
        knowledge(),
        format!(
            "{}\n\n## FAQ: Can you review my design doc by Friday?\n\n{answer}\n\nAnswered by \
             Alice Smith on {day}.\n",
            kb_before.trim_end()
        )
    );
    assert_eq!(entry_ids(&answered["queue"]), ["c3c3c3c3"]);

    let again = standin_call(port, &token, "POST", path, both, 400).await;
    assert_eq!(again["field"], "id", "{again}");
    let save = json!({ "text": "The billing team owns it.", "topic": "payments-release" });
    let bob = "/api/standin/queue/c3c3c3c3/answer";
    let saved = standin_call(port, &token, "POST", bob, save, 200).await;
    assert_eq!(saved["answered"]["answers"][0].get("sent"), None);
    assert_eq!(saved["queue"], json!([]));
    assert!(knowledge().contains("## FAQ: Who owns the billing service?\n\nThe billing team"));
    assert_eq!(actions().len(), 1, "saving alone sends nothing");
    agent.shutdown().await;
}

/// The web UI answers the questions of a knowledge gap of the digest at once, for the owner's
/// page only (401 without the access token): one answer, saved once to the topic's knowledge
/// as an FAQ entry for the oldest question, marks each done with the answer recorded, and
/// sends nothing. Refused, naming the field and changing nothing: no question IDs, a question
/// that doesn't wait, an empty answer, a topic the stand-in doesn't have, and an unknown
/// field.
#[tokio::test]
async fn the_standin_api_answers_a_knowledge_gaps_questions_with_one_faq_entry() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_actions(&profile);
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    standin_logged(&profile);
    let knowledge = || {
        let kb = profile.knowledge();
        kb.read_if_exists("payments-release").unwrap().unwrap()
    };
    let answer = "The billing team does, Dana leads it.";
    let ids = json!(["b2b2b2b2", "c3c3c3c3"]);
    let both = json!({ "ids": ids, "text": answer, "topic": "payments-release" });
    let path = "/api/standin/digest/gaps/answer";
    let unauthorized = call_ui(port, None, "POST", path, both.clone()).await;
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);

    let log_before = std::fs::read(profile.standin_log_path()).unwrap();
    let kb_before = knowledge();
    for (body, field, why) in [
        (
            json!({ "text": answer, "topic": "payments-release" }),
            "ids",
            "list of the gap's question IDs",
        ),
        (
            json!({ "ids": ["b2b2b2b2", "a1a1a1a1"], "text": answer, "topic": "payments-release" }),
            "ids",
            "the stand-in decided answer",
        ),
        (
            json!({ "ids": ids, "text": " ", "topic": "payments-release" }),
            "text",
            "write your answer",
        ),
        (
            json!({ "ids": ids, "text": answer, "topic": "billing" }),
            "topic",
            "no topic",
        ),
        (
            json!({ "ids": ids, "text": answer, "send": true }),
            "answer.send",
            "no field 'send'",
        ),
    ] {
        let refused = standin_call(port, &token, "POST", path, body, 400).await;
        assert_eq!(refused["field"], field, "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(why), "{why:?} isn't in {error:?}");
    }
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        log_before,
        "a refused answer changed the log"
    );
    assert_eq!(knowledge(), kb_before);

    let answered = standin_call(port, &token, "POST", path, both, 200).await;
    let entries = answered["answered"].as_array().unwrap();
    let answered_ids: Vec<&str> = entries.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(answered_ids, ["c3c3c3c3", "b2b2b2b2"], "oldest first");
    for entry in entries {
        assert_eq!(entry["waits"], false, "{entry}");
        let logged = &entry["answers"][0];
        assert_eq!(logged["text"], answer);
        assert_eq!(logged.get("sent"), None);
        assert_eq!(
            logged["saved"],
            json!({ "topic": "payments-release", "knowledge": "payments-release" })
        );
    }
    assert_eq!(answered["queue"], json!([]));
    let after = knowledge();
    assert_eq!(after.matches("## FAQ:").count(), 1, "{after}");
    assert!(after.contains(&format!(
        "## FAQ: Who owns the billing service?\n\n{answer}"
    )));
    assert_eq!(standin_actions(cli_state.path()), Vec::<Value>::new());
    agent.shutdown().await;
}

/// The web UI reacts to a queued question instead of replying, for the owner's page only (401
/// without the access token). Where Work IQ refused reactions before, it sends nothing: the
/// reaction stays a suggestion saying why, and the question still waits. Otherwise it adds the
/// chosen emoji to the question's Teams message with setReaction, through Work IQ (here the
/// fake Work IQ CLI), logs it on the entry and marks the question done. Refused, naming the
/// field and changing nothing: an emoji outside the stand-in's set, no emoji where none was
/// suggested, a peer's question, an answered one, and an unknown field.
#[tokio::test]
async fn the_standin_api_reacts_to_a_queued_question_or_keeps_the_suggestion_where_refused() {
    use proofkin::standin::StandIn;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_actions(&profile);
    standin_logged(&profile);
    let actions = || standin_actions(cli_state.path());
    let thumbs = json!({ "emoji": "👍", "why": "Megan is thanking you." });
    let path = "/api/standin/queue/b2b2b2b2/react";
    let unauthorized = call_ui(port, None, "POST", path, thumbs.clone()).await;
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);

    let log_before = std::fs::read(profile.standin_log_path()).unwrap();
    for (id, body, field, why) in [
        (
            "b2b2b2b2",
            json!({ "emoji": "🦄" }),
            "emoji",
            "one of the stand-in's reactions",
        ),
        ("b2b2b2b2", json!({}), "emoji", "suggested no reaction"),
        (
            "c3c3c3c3",
            thumbs.clone(),
            "react",
            "wasn't asked in a Teams chat",
        ),
        (
            "a1a1a1a1",
            thumbs.clone(),
            "id",
            "the stand-in decided answer",
        ),
        (
            "b2b2b2b2",
            json!({ "emoji": "👍", "to": "x" }),
            "react.to",
            "no field 'to'",
        ),
    ] {
        let path = format!("/api/standin/queue/{id}/react");
        let refused = standin_call(port, &token, "POST", &path, body, 400).await;
        assert_eq!(refused["field"], field, "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(why), "{why:?} isn't in {error:?}");
    }
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        log_before,
        "a refused reaction changed the log"
    );

    StandIn::update(&profile.standin_path(), |standin| {
        standin.reactions_refused = Some(1_700_000_000);
        Ok(())
    })
    .unwrap();
    let kept = standin_call(port, &token, "POST", path, thumbs.clone(), 200).await;
    assert_eq!(kept["reacted"], false, "{kept}");
    let why = kept["why"].as_str().unwrap();
    assert!(why.starts_with("Work IQ refused a reaction "), "{why}");
    assert_eq!(kept["entry"]["waits"], true, "{kept}");
    assert_eq!(kept["entry"]["reaction"]["emoji_shown"], "👍", "{kept}");
    assert_eq!(kept["entry"]["reaction"]["waits"], true, "{kept}");
    assert_eq!(actions(), Vec::<Value>::new(), "nothing was sent");

    StandIn::update(&profile.standin_path(), |standin| {
        standin.reactions_refused = None;
        Ok(())
    })
    .unwrap();
    let reacted = standin_call(port, &token, "POST", path, thumbs, 200).await;
    assert_eq!(
        actions(),
        [json!({
            "actionUrl": "/chats/19:design@thread.v2/messages/1700000000002/setReaction",
            "jsonBody": { "reactionType": "👍" },
        })],
        "reacted to Megan's message in her chat"
    );
    assert_eq!(reacted["reacted"], true, "{reacted}");
    assert_eq!(reacted.get("why"), None, "{reacted}");
    let entry = &reacted["entry"];
    assert_eq!(entry["id"], "b2b2b2b2");
    assert_eq!(entry["waits"], false, "{entry}");
    assert_eq!(entry["reaction"]["emoji_shown"], "👍", "{entry}");
    assert_eq!(entry["reaction"]["waits"], false, "{entry}");
    assert_eq!(entry_ids(&reacted["queue"]), ["c3c3c3c3"]);
    agent.shutdown().await;
}

/// The web UI's draft of the owner's answer to a queued question takes the owner's answers to
/// the questions drafts asked them (#3045), for the owner's page only (401 without the access
/// token). They reach the model as the owner's own facts, and come back with the draft and in
/// the queue listing: answered ones as `kept_answers`, the one left empty among the open
/// `questions`, still there after a draft that gives none. Answers that aren't a list of
/// `{"question", "answer"}`, or name no question, are refused naming the field `answers`,
/// without asking the model and changing nothing.
#[tokio::test]
async fn the_standin_api_drafts_with_the_owners_answers_and_lists_them_with_the_question() {
    let home = tempfile::tempdir().unwrap();
    let model = Arc::new(StandinModel::default());
    let (profile, agent, port, token) = standin_ui(home.path(), model.clone()).await;
    let (_bin, _cli_state) = standin_workiq_actions(&profile);
    standin_logged(&profile);
    let path = "/api/standin/queue/b2b2b2b2/draft";
    let moved = "Did you move the review to Thursday?";
    let answers = json!({ "answers": [
        { "question": moved, "answer": "yes, for the account plan" },
        { "question": "Which day suits Megan?", "answer": "" },
    ] });
    let unauthorized = call_ui(port, None, "POST", path, answers.clone()).await;
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);

    let log_before = std::fs::read(profile.standin_log_path()).unwrap();
    let asked_before = model.prompts.lock().unwrap().len();
    for body in [
        json!({ "answers": "yes" }),
        json!({ "answers": [{ "question": moved, "answer": "yes", "why": "x" }] }),
        json!({ "answers": [{ "question": " ", "answer": "yes" }] }),
    ] {
        let refused = standin_call(port, &token, "POST", path, body, 400).await;
        assert_eq!(refused["field"], "answers", "{refused}");
    }
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        log_before,
        "a refused draft changed the log"
    );
    assert_eq!(model.prompts.lock().unwrap().len(), asked_before);

    let kept = json!([{ "question": moved, "from": "", "answer": "yes, for the account plan" }]);
    let open = json!([{ "question": "Which day suits Megan?", "from": "" }]);
    let drafted = standin_call(port, &token, "POST", path, answers, 200).await;
    assert_eq!(
        drafted["text"], "Yes, I'll review it by Friday.",
        "{drafted}"
    );
    assert_eq!(drafted["kept_answers"], kept, "{drafted}");
    assert_eq!(drafted["questions"], open, "{drafted}");
    let prompt = model.prompts.lock().unwrap().last().unwrap().clone();
    assert!(
        prompt.contains("## What Alice Smith told you")
            && prompt.contains("Alice Smith's answer: yes, for the account plan"),
        "{prompt}"
    );

    let again = standin_call(port, &token, "POST", path, json!({}), 200).await;
    assert_eq!(again["kept_answers"], kept, "{again}");
    let queue = standin_call(port, &token, "GET", "/api/standin/queue", Value::Null, 200).await;
    let listed = queue["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "b2b2b2b2")
        .unwrap();
    assert_eq!(listed["kept_answers"], kept, "{listed}");
    assert_eq!(listed["questions"], open, "{listed}");
    agent.shutdown().await;
}

/// The answers the owner types to a draft's questions are saved with the waiting message
/// through `POST /api/standin/queue/<id>/answers` without a call of the model (#3801), only
/// with the access token: the entry gives them after a reload, the next draft, given none,
/// uses them, and an emptied one opens its question again. A bad answer is refused naming
/// `answers`, and a message that doesn't wait naming `id`, changing nothing.
#[tokio::test]
async fn the_standin_api_saves_typed_answers_without_a_model_call_for_the_next_draft() {
    let home = tempfile::tempdir().unwrap();
    let model = Arc::new(StandinModel::default());
    let (profile, agent, port, token) = standin_ui(home.path(), model.clone()).await;
    let (_bin, _cli_state) = standin_workiq_actions(&profile);
    standin_logged(&profile);
    let entry_path = "/api/standin/queue/b2b2b2b2";
    let path = "/api/standin/queue/b2b2b2b2/answers";
    let moved = "Did you move the review to Thursday?";
    let answering = |answer: &str| json!({ "answers": [{ "question": moved, "answer": answer }] });
    let unauthorized = call_ui(port, None, "POST", path, answering("yes")).await;
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);

    let log_before = std::fs::read(profile.standin_log_path()).unwrap();
    let asked_before = model.prompts.lock().unwrap().len();
    for (path, body, field) in [
        (path, json!({ "answers": "yes" }), "answers"),
        (path, answering(&"y".repeat(1001)), "answers"),
        (path, json!({ "answers": [], "note": "" }), "answers.note"),
        ("/api/standin/queue/nope/answers", answering("yes"), "id"),
    ] {
        let refused = standin_call(port, &token, "POST", path, body, 400).await;
        assert_eq!(refused["field"], field, "{refused}");
    }
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        log_before,
        "a refused save changed the log"
    );

    let kept = json!([{ "question": moved, "from": "", "answer": "yes, for the account plan" }]);
    let body = answering("yes, for the account plan");
    let saved = standin_call(port, &token, "POST", path, body, 200).await;
    assert_eq!(saved["saved"]["kept_answers"], kept, "{saved}");
    let entry = standin_call(port, &token, "GET", entry_path, Value::Null, 200).await;
    assert_eq!(saved["saved"], entry, "the entry as its own read gives it");
    let asked = model.prompts.lock().unwrap().len();
    assert_eq!(asked, asked_before, "the model isn't asked");

    let draft = format!("{entry_path}/draft");
    let drafted = standin_call(port, &token, "POST", &draft, json!({}), 200).await;
    assert_eq!(drafted["kept_answers"], kept, "{drafted}");
    let prompt = model.prompts.lock().unwrap().last().unwrap().clone();
    assert!(
        prompt.contains("Alice Smith's answer: yes, for the account plan"),
        "{prompt}"
    );

    let saved = standin_call(port, &token, "POST", path, answering(""), 200).await;
    assert_eq!(saved["saved"]["kept_answers"], json!([]), "{saved}");
    let open = json!([{ "question": moved, "from": "" }]);
    assert_eq!(saved["saved"]["questions"], open, "{saved}");
    agent.shutdown().await;
}

/// `GET /api/standin` lists what drafts may use, memory and the knowledge base on and each
/// shared MCP tool and skill off until the owner turns it on (#3799). `PUT` turns each on or
/// off, keeping what it doesn't name, in `standin.json`; one that can't be used is refused
/// naming its field, changing nothing. The context of a queued question lists those that are
/// on as `allowed`, apart from what the draft reads (`sources` and `used`).
#[tokio::test]
async fn the_standin_api_sets_what_drafts_may_use_and_context_lists_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, _cli_state) = standin_workiq_actions(&profile);
    standin_logged(&profile);
    let settings = "/api/standin";
    let context = "/api/standin/queue/b2b2b2b2/context";
    let on = |state: &Value| -> Vec<String> {
        let set = &state["draft_sources"];
        let mut on: Vec<String> = ["memory", "knowledge"]
            .into_iter()
            .filter(|key| set[key].as_bool().unwrap())
            .map(str::to_owned)
            .collect();
        for server in set["mcp"].as_array().unwrap() {
            for tool in server["tools"].as_array().unwrap() {
                if tool["on"] == true {
                    let (server, tool) = (&server["server"], &tool["name"]);
                    on.push(format!(
                        "tool:{}/{}",
                        server.as_str().unwrap(),
                        tool.as_str().unwrap()
                    ));
                }
            }
        }
        for skill in set["skills"].as_array().unwrap() {
            if skill["on"] == true {
                on.push(format!("skill:{}", skill["name"].as_str().unwrap()));
            }
        }
        on
    };
    let allowed = |answer: &Value| -> Vec<String> {
        let list = answer["allowed"].as_array().unwrap().iter();
        list.map(|source| source["key"].as_str().unwrap().to_owned())
            .collect()
    };

    let state = standin_call(port, &token, "GET", settings, Value::Null, 200).await;
    assert_eq!(on(&state), ["memory", "knowledge"], "{state}");
    let set = &state["draft_sources"];
    assert_eq!(set["problem"], Value::Null, "{set}");
    let wiki = &set["mcp"][0];
    assert_eq!(wiki["server"], "team-wiki", "{set}");
    assert_eq!(wiki["all_tools"], true, "{set}");
    let tickets = &set["mcp"][1];
    assert_eq!(tickets["server"], "tickets", "{set}");
    assert_eq!(tickets["tools"][0]["name"], "get_ticket", "{set}");
    assert_eq!(tickets["tools"][1]["name"], "search_tickets", "{set}");
    assert_eq!(
        set["mcp"].as_array().unwrap().len(),
        2,
        "Work IQ is left out: {set}"
    );
    assert_eq!(set["skills"], json!([]), "only the skills that are on");
    let offered = state["offer"]["skills"].as_array().unwrap();
    assert!(
        offered.iter().any(|skill| skill["name"] == "release-notes"),
        "{state}"
    );
    let before = standin_call(port, &token, "GET", context, Value::Null, 200).await;
    assert_eq!(allowed(&before), ["memory", "knowledge"], "{before}");

    let mcp = json!({ "tickets": ["search_tickets"], "team-wiki": ["search_pages"] });
    let turned_on = json!({ "draft_sources": { "mcp": mcp, "skills": ["release-notes"] } });
    standin_call(port, &token, "PUT", settings, turned_on, 200).await;
    let memory_off = json!({ "draft_sources": { "memory": false } });
    let state = standin_call(port, &token, "PUT", settings, memory_off, 200).await;
    let picked = [
        "knowledge",
        "tool:team-wiki/search_pages",
        "tool:tickets/search_tickets",
        "skill:release-notes",
    ];
    assert_eq!(on(&state), picked, "{state}");
    let file = || std::fs::read(profile.standin_path()).unwrap();
    let saved = file();
    let kept: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(
        kept["draft_sources"],
        json!({ "memory": false, "mcp": mcp, "skills": ["release-notes"] })
    );

    let after = standin_call(port, &token, "GET", context, Value::Null, 200).await;
    assert_eq!(allowed(&after), picked, "{after}");
    assert_eq!(after["sources"], before["sources"], "{after}");
    assert_eq!(after["used"], before["used"], "{after}");

    for (change, field) in [
        (json!("all"), "draft_sources"),
        (json!({}), "draft_sources"),
        (json!({ "email": true }), "draft_sources.email"),
        (json!({ "memory": "yes" }), "draft_sources.memory"),
        (json!({ "knowledge": 1 }), "draft_sources.knowledge"),
        (json!({ "mcp": ["tickets"] }), "draft_sources.mcp"),
        (
            json!({ "mcp": { "workiq": ["fetch"] } }),
            "draft_sources.mcp",
        ),
        (
            json!({ "memory": true, "mcp": { "tickets": ["delete_ticket"] } }),
            "draft_sources.mcp",
        ),
        (json!({ "skills": ["no-such"] }), "draft_sources.skills"),
    ] {
        let body = json!({ "draft_sources": change });
        let refused = standin_call(port, &token, "PUT", settings, body, 400).await;
        assert_eq!(refused["field"], field, "{refused}");
        assert_eq!(file(), saved, "{field}: a refused change was saved");
    }
    agent.shutdown().await;
}

/// Remember for later through the web UI's API (#3799), for the owner's page only (401
/// without the access token). An answer given to a draft stays in the message's log entry once
/// it is marked done, and nothing is saved until the owner chooses it. Then it is a memory
/// item, listed until forgotten, or an FAQ entry of a topic, with the labels picked; the entry
/// says which. A request without its question, labels, place or topic is refused naming that
/// field, saving nothing.
#[tokio::test]
async fn the_standin_api_remembers_an_answer_after_its_message_is_done_only_when_asked() {
    let home = tempfile::tempdir().unwrap();
    let model = Arc::new(StandinModel::default());
    let (profile, agent, port, token) = standin_ui(home.path(), model).await;
    let (_bin, _cli_state) = standin_workiq_actions(&profile);
    standin_logged(&profile);
    let knowledge = || profile.knowledge().read("payments-release").unwrap();
    proofkin::standin::StandIn::update(&profile.standin_path(), |standin| {
        standin.topics = vec![proofkin::standin::Topic::new(
            "releases",
            "The payments release",
            &["payments-release".to_owned()],
            &[],
            &[],
            proofkin::standin::TopicMode::Answer,
        )?];
        Ok(())
    })
    .unwrap();
    let before = knowledge();
    let moved = "Did you move the review to Thursday?";
    let approver = "Who approves it now?";
    let answers = json!({ "answers": [
        { "question": moved, "answer": "yes, for the account plan" },
        { "question": approver, "answer": "Dana" },
        { "question": "Which day suits Megan?", "answer": "" },
    ] });
    let path = |act: &str| format!("/api/standin/queue/b2b2b2b2/{act}");
    let (remember, memory) = (path("remember"), "/api/standin/memory");
    standin_call(port, &token, "POST", &path("draft"), answers, 200).await;
    standin_call(port, &token, "POST", &path("done"), json!({}), 200).await;

    let log = "/api/standin/log/b2b2b2b2";
    let done = standin_call(port, &token, "GET", log, Value::Null, 200).await;
    assert_eq!(done["waits"], false, "{done}");
    assert_eq!(done["questions"], json!([]), "{done}");
    let kept = json!([
        { "question": moved, "from": "", "answer": "yes, for the account plan" },
        { "question": approver, "from": "", "answer": "Dana" },
    ]);
    assert_eq!(done["kept_answers"], kept, "{done}");

    let chosen = json!({ "question": moved, "labels": ["Confidential"], "to": "memory" });
    let unauthorized = call_ui(port, None, "POST", &remember, chosen.clone()).await;
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);
    for (body, field) in [
        (json!({ "labels": [], "to": "memory" }), "question"),
        (json!({ "question": moved, "to": "memory" }), "labels"),
        (json!({ "question": moved, "labels": [] }), "to"),
        (
            json!({ "question": moved, "labels": [], "to": "topic" }),
            "topic",
        ),
    ] {
        let refused = standin_call(port, &token, "POST", &remember, body, 400).await;
        assert_eq!(refused["field"], field, "{refused}");
    }
    let items = standin_call(port, &token, "GET", memory, Value::Null, 200).await;
    assert_eq!(items["items"], json!([]), "nothing saved until asked");
    assert_eq!(knowledge(), before);

    let saved = standin_call(port, &token, "POST", &remember, chosen, 200).await;
    let items = standin_call(port, &token, "GET", memory, Value::Null, 200).await;
    let item = &items["items"][0];
    assert_eq!(item["question"], moved, "{items}");
    assert_eq!(item["answer"], "yes, for the account plan", "{items}");
    assert_eq!(item["labels"], json!(["Confidential"]), "{items}");
    let remembered = &saved["remembered"]["kept_answers"][0]["remembered"];
    assert_eq!(remembered["item"], item["id"], "{saved}");
    assert_eq!(remembered["at_ms"], item["at_ms"], "{saved}");
    assert_eq!(knowledge(), before, "a memory item goes to no topic");

    let chosen = json!({
        "question": approver, "labels": ["General"], "to": "topic", "topic": "releases",
    });
    let saved = standin_call(port, &token, "POST", &remember, chosen, 200).await;
    let remembered = &saved["remembered"]["kept_answers"][1]["remembered"];
    assert_eq!(remembered["saved"]["topic"], "releases", "{saved}");
    let text = knowledge();
    let faq = format!("## FAQ: {approver}\n\nDana\n");
    assert!(text.contains(&faq), "{text}");
    assert!(text.contains("labels: General\n"), "{text}");

    let forget = format!("{memory}/{}", item["id"].as_str().unwrap());
    standin_call(port, &token, "DELETE", &forget, Value::Null, 200).await;
    let items = standin_call(port, &token, "GET", memory, Value::Null, 200).await;
    assert_eq!(items["items"], json!([]), "{items}");
    agent.shutdown().await;
}

/// The Stand-in card answers a question in the queue inline, in the reading pane: Answer…
/// opens the reply right under the stand-in's response, sending nothing, its chat named, never
/// by its raw ID, and focus in the answer; Send to asker is ticked for a question asked in a
/// Teams chat, and can't be ticked for a peer's (the hint says why); the topic shows once
/// Save to topic is ticked; the line by the buttons says where it goes before it is sent; the
/// primary button says what it does and that it is busy. Each
/// refusal (an empty answer, neither send nor save, a topic the stand-in no longer has) shows
/// next to its field in the server's words, keeping what was typed. Draft fills the answer
/// with the stand-in's model's draft and shows its sources (here an earlier FAQ answer);
/// Redraft sends the note and the current text; Undo brings back the text from before; a
/// failed draft keeps what was typed and says why; a draft still working when its reply is
/// discarded shows nowhere; a question about a never-answer subject
/// says why it gets no draft, with no Draft to press. Context… (#2826) lists what a draft reads,
/// read from the agent once it opens; a source unticked goes with Draft, which then shows the
/// line saying what it used. Only a model's draft says it is sent
/// with the AI label. Send and save posts the
/// answer in Megan's chat through Work IQ (the fake Work IQ CLI) and adds the FAQ entry; the
/// question leaves the queue, the log shows the answer, and focus goes to the next question's
/// Answer…, whose drafted answer is saved with the AI label and the reviewed line. Escape
/// hides the reply, focus on Resume; an unchanged reply goes without asking, a changed one
/// asks first, and focus goes back to Answer….
#[tokio::test]
async fn the_standin_card_answers_a_queued_question_inline_sending_and_saving_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_actions(&profile);
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    let kb = profile.knowledge();
    let earlier = "The payments release ships on Friday.\n\n## FAQ: Can you review the release \
                   notes by Friday?\n\nYes, send them over.\n";
    kb.write("payments-release", earlier, "").unwrap();
    standin_logged(&profile);

    standin_page("answer", port, &token).await;

    let posted = standin_actions(cli_state.path());
    assert_eq!(posted.len(), 1, "{posted:?}");
    let url = "/chats/19:design@thread.v2/messages/replyWithQuote";
    assert_eq!(posted[0]["actionUrl"], url);
    assert_eq!(
        posted[0]["jsonBody"]["replyMessage"]["body"]["content"],
        "<p>Yes: I'll review it on Thursday.</p>"
    );
    let faq = kb.read_if_exists("payments-release").unwrap().unwrap();
    assert!(
        faq.contains("## FAQ: Can you review my design doc by Friday?"),
        "{faq}"
    );
    let (_, bob) = faq
        .split_once("## FAQ: Who owns the billing service?")
        .expect(&faq);
    assert!(bob.contains("Yes, I'll review it by Friday."), "{faq}");
    assert!(
        bob.contains("reviewed this answer before it was saved."),
        "a drafted answer is saved with the reviewed line: {faq}"
    );
    agent.shutdown().await;
}

/// The web UI's digest of the owner's time away (GET /api/standin/digest), for the owner's
/// page only, is `proofkin standin digest`'s: with no time away yet, none, saying so; while
/// the stand-in is on and the owner away, the time away so far, with the counts by decision,
/// each answered question with who asked, its gist, topic and sources, and the taken messages
/// that still wait; with `since`, that time, and a `since` it can't read is refused naming it.
/// It says where digests go: nowhere but the web UI without sign-off notices, else the
/// notices' setting. PUT /api/standin turns the daily digest on and off, refusing what isn't
/// true or false.
#[tokio::test]
async fn the_standin_api_shows_the_digest_of_the_time_away_and_turns_the_daily_digest_on() {
    use proofkin::standin::away::{self, LastRead, Replies};
    use proofkin::standin::{StandIn, digest, log};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let path = "/api/standin/digest";
    let anonymous = call_ui(port, None, "GET", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);

    let none = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    assert_eq!(none["period"], Value::Null, "{none}");
    assert_eq!(none["digest"], Value::Null);
    assert_eq!(none["last"], Value::Null);
    assert_eq!(none["daily"], false);
    assert_eq!(
        none["notices"],
        Value::Null,
        "no sign-off notices: the web UI only"
    );
    let shown = none["shown"].as_str().unwrap();
    assert!(shown.contains("no time away yet"), "{shown}");

    // Away for four hours, with the stand-in on.
    let now = standin_logged(&profile);
    let at = i64::try_from(now).unwrap();
    let start = at - 4 * 3600;
    let read = away::State {
        read: Some(LastRead {
            at: at - 60,
            replies: Replies::Scheduled {
                start,
                end: at + 2 * 86_400,
            },
        }),
        failing: None,
    };
    read.save(&away::path(&profile)).unwrap();
    let on = json!({ "enabled": true });
    standin_call(port, &token, "PUT", "/api/standin", on, 200).await;

    let away = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    assert_eq!(away["period"], "away", "{away}");
    let digest = &away["digest"];
    assert_eq!(digest["from"], json!(start * 1000));
    let counts = json!({ "answered": 1, "taken": 1, "skipped": 1 });
    assert_eq!(digest["counts"], counts, "{digest}");
    assert_eq!(entry_ids(&digest["answered"]), ["a1a1a1a1"]);
    let answered = &digest["answered"][0];
    let adele = json!({ "id": "adele@contoso.com", "name": "Adele Vance" });
    assert_eq!(answered["asker"], adele);
    assert_eq!(answered["gist"], "When does the payments release ship?");
    assert_eq!(answered["topic"], "payments-release");
    assert_eq!(answered["sources"][0]["title"], "Payments release plan");
    assert_eq!(entry_ids(&digest["waiting"]), ["b2b2b2b2"]);
    assert_eq!(digest["failed"], json!([]));
    assert_eq!(digest["not_running"], json!([]));
    let cli = digest::View::of(&profile, Utc::now().timestamp(), None, &chrono::Local).unwrap();
    assert_eq!(
        cli.to_json()["digest"]["counts"],
        counts,
        "as `standin digest` gives it"
    );
    let shown = away["shown"].as_str().unwrap();
    assert!(shown.contains("you are away"), "{shown}");
    assert!(
        !shown.contains("lunch today?"),
        "a skipped question isn't listed: {shown}"
    );

    let since = "/api/standin/digest?since=4d";
    let recent = standin_call(port, &token, "GET", since, Value::Null, 200).await;
    assert_eq!(recent["period"], "since", "{recent}");
    let counts = json!({ "answered": 1, "taken": 3, "skipped": 1 });
    assert_eq!(recent["digest"]["counts"], counts);
    assert_eq!(
        entry_ids(&recent["digest"]["waiting"]),
        ["c3c3c3c3", "b2b2b2b2"],
        "a message marked done doesn't wait"
    );
    let soon = "/api/standin/digest?since=soon";
    let bad = standin_call(port, &token, "GET", soon, Value::Null, 400).await;
    assert_eq!(bad["field"], "since", "{bad}");
    assert_eq!(bad["error"], log::parse_since("soon").unwrap_err());

    // With sign-off notices by mail, it says where digests go.
    let config_path = profile.dir.join("profile.json");
    let mut config: Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    config["workiq_notices"] = json!({ "to": "mail" });
    std::fs::write(&config_path, config.to_string()).unwrap();
    let mail = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    let notices = json!({ "to": "mail", "address": "alice@contoso.com" });
    assert_eq!(mail["notices"], notices, "{mail}");

    // The daily digest: on, refused, off.
    let daily = json!({ "digest_daily": true });
    let state = standin_call(port, &token, "PUT", "/api/standin", daily, 200).await;
    assert_eq!(state["digest"]["daily"], true, "{state}");
    let shown = state["digest"]["shown"].as_str().unwrap();
    assert!(shown.starts_with("daily: "), "{shown}");
    assert!(shown.contains("by mail to alice@contoso.com"), "{shown}");
    assert!(StandIn::load(&profile.standin_path()).unwrap().digest_daily);
    let on = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    assert_eq!(on["daily"], true);
    let wrong = json!({ "digest_daily": "yes" });
    let refused = standin_call(port, &token, "PUT", "/api/standin", wrong, 400).await;
    let why = json!({ "error": "digest_daily is true or false", "field": "digest_daily" });
    assert_eq!(refused, why);
    let off = json!({ "digest_daily": false });
    let state = standin_call(port, &token, "PUT", "/api/standin", off, 200).await;
    assert_eq!(state["digest"]["daily"], false, "{state}");
    assert!(!StandIn::load(&profile.standin_path()).unwrap().digest_daily);
    agent.shutdown().await;
}

/// The Stand-in card shows the queue: each taken message with who asked, when, where and
/// the question, and a Done button that says it is busy, takes the question out of the queue
/// and the count by the card's title, shows it marked done in the log, and moves focus to the
/// next question's Done (to the queue once it is empty). A Done the server refuses shows its
/// words and keeps the question. The count says how many questions wait, for screen readers
/// too, and goes when none do. The log shows the decisions newest first, filterable by kind
/// (answered, took a message, skipped), each with the reply, the sources and why; a source is
/// a link only to an http or https address, opening with no referrer. A long log shows 20 at a
/// time, and an empty one or kind says so.
#[tokio::test]
async fn the_standin_card_shows_the_queue_and_the_log_filters_it_and_done_updates_the_count() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let now = standin_logged(&profile);

    standin_page("log", port, &token).await;

    let waiting: Vec<String> = proofkin::standin::log::queue(&profile, now + 60)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert!(waiting.is_empty(), "the page marked both done: {waiting:?}");
    agent.shutdown().await;
}

/// The Stand-in card's digest (tests/standin.test.cjs `digest`, #1848) shows a section per
/// place alice lists, in her order, with its status now (practice, live or paused) and the
/// questions asked there: answered with the share answered, taken as messages, stayed quiet
/// and skipped, or that none were. Its knowledge gaps show one group per subject with its
/// count, the topic its questions were routed to and each question with whether it waits.
/// Add a source… opens Set up… on that topic's sources, its subject ready as a search's words.
/// Answer and save as FAQ… refuses an empty answer by its field in the server's words, then
/// saves one answer once as an FAQ entry of the topic, marks the questions done and shows
/// them so; the card and its dialog pass the accessibility audit.
#[tokio::test]
async fn the_standin_digest_shows_each_place_and_its_knowledge_gaps_and_answers_a_gap() {
    use proofkin::standin::away::{self, LastRead, Replies};
    use proofkin::standin::listening::{ChatType, ListenedChat, OffSubject, PlaceStatus};
    use proofkin::standin::log::{Entry, Who};
    use proofkin::standin::{Decision, Lacking, StandIn};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    let now = standin_logged(&profile);

    // Three more questions of the last hours, taken from b2b2b2b2, Megan's taken message in
    // Design review.
    let path = profile.standin_log_path();
    let mut log = std::fs::read_to_string(&path).unwrap();
    let taken: Entry = log
        .lines()
        .map(|line| serde_json::from_str::<Entry>(line).unwrap())
        .find(|entry| entry.id == "b2b2b2b2")
        .unwrap();
    let entries = [
        Entry {
            id: "f1f1f1f1".into(),
            at: now - 90 * 60,
            question_id: Some("1700000000011".into()),
            question: "How do I fix the ingestion lag on the EU cluster?".into(),
            reasons: Vec::new(),
            topic: Some("payments-release".into()),
            lacking: Some(Lacking::Knowledge),
            ..taken.clone()
        },
        Entry {
            id: "f2f2f2f2".into(),
            at: now - 30 * 60,
            asker: Who {
                id: "adele@contoso.com".into(),
                name: "Adele Vance".into(),
            },
            chat: "19:payments@thread.v2".into(),
            question_id: Some("1700000000012".into()),
            question: "Why is the ingestion lag so high on the EU cluster?".into(),
            reasons: Vec::new(),
            lacking: Some(Lacking::Topic),
            ..taken.clone()
        },
        Entry {
            id: "f3f3f3f3".into(),
            at: now - 20 * 60,
            question_id: Some("1700000000013".into()),
            question: "Anyone up for a game of table tennis?".into(),
            decision: Decision::Skip,
            reasons: Vec::new(),
            reply: None,
            off_subject: Some(OffSubject::StayQuiet),
            ..taken
        },
    ];
    for entry in &entries {
        log.push_str(&serde_json::to_string(entry).unwrap());
        log.push('\n');
    }
    std::fs::write(&path, log).unwrap();

    // Away for four hours, with the stand-in on, listing three chats.
    let at = i64::try_from(now).unwrap();
    let read = away::State {
        read: Some(LastRead {
            at: at - 60,
            replies: Replies::Scheduled {
                start: at - 4 * 3600,
                end: at + 2 * 86_400,
            },
        }),
        failing: None,
    };
    read.save(&away::path(&profile)).unwrap();
    let on = json!({ "enabled": true });
    standin_call(port, &token, "PUT", "/api/standin", on, 200).await;
    let mut standin = StandIn::load(&profile.standin_path()).unwrap();
    let chat = |id: &str, name: &str, status: PlaceStatus| ListenedChat {
        id: id.into(),
        name: name.into(),
        kind: ChatType::Group,
        status: Some(status),
        ..ListenedChat::default()
    };
    standin.chats = vec![
        chat(
            "19:design@thread.v2",
            "Design review",
            PlaceStatus::Practice,
        ),
        chat("19:payments@thread.v2", "Payments crew", PlaceStatus::Live),
        chat("19:old@thread.v2", "Old project", PlaceStatus::Paused),
    ];
    standin.save(&profile.standin_path()).unwrap();

    standin_page("digest", port, &token).await;

    let kb = profile.knowledge();
    let faq = kb.read_if_exists("payments-release").unwrap().unwrap();
    assert_eq!(faq.matches("## FAQ:").count(), 1, "{faq}");
    assert!(
        faq.contains("## FAQ: How do I fix the ingestion lag on the EU cluster?"),
        "{faq}"
    );
    let mut waiting: Vec<String> = proofkin::standin::log::queue(&profile, now + 60)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    waiting.sort();
    assert_eq!(
        waiting,
        ["b2b2b2b2", "c3c3c3c3"],
        "only the gap's questions are done"
    );
    agent.shutdown().await;
}

/// A draft the stand-in held waits in Waiting for you with its question (tests/standin.test.cjs
/// `drafts`): the stand-in's answer, its score, where Send posts it (its chat named, never by
/// its raw Teams ID), and Send, Edit…, Answer… and Discard in place of Done; Answer… opens the
/// reply under the response with the held draft and its sources in it. Edit… opens the
/// answer to change there too, with where Send posts it; Escape hides it and Resume shows it
/// again as it was; an
/// empty one is refused next to it in the server's words; Save draft keeps the edit unsent;
/// Send posts it as edited. Send in the queue posts it as the stand-in wrote it, quoting the
/// question in Megan's Teams chat (through the fake Work IQ CLI), and each sent question
/// leaves the queue, focus going to the next one. A peer's draft can't be sent, and says why;
/// Discard asks first and keeps the message taken, with Answer… and Done. A stale Send shows
/// the server's refusal. Each button says it is busy; the reply is labelled and keyboard
/// usable.
#[tokio::test]
async fn the_standin_queue_sends_edits_and_discards_a_draft_the_stand_in_held() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_actions(&profile);
    standin_scored(&profile);

    standin_page("drafts", port, &token).await;

    let posted = standin_actions(cli_state.path());
    assert_eq!(posted.len(), 2, "{posted:?}");
    let url = "/chats/19:design@thread.v2/messages/replyWithQuote";
    let content = |i: usize| {
        assert_eq!(posted[i]["actionUrl"], url, "{posted:?}");
        posted[i]["jsonBody"]["replyMessage"]["body"]["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let edited = content(0);
    assert!(
        edited.contains("It ships on Friday, after the design review on Thursday."),
        "{edited}"
    );
    assert!(edited.contains("reviewed this answer"), "{edited}");
    let as_written = content(1);
    assert!(
        as_written.contains("It is on track for Friday."),
        "{as_written}"
    );
    let now = u64::try_from(Utc::now().timestamp()).unwrap() + 60;
    let waiting: Vec<String> = proofkin::standin::log::queue(&profile, now)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(
        waiting,
        ["c3c3c3c3", "c7c7c7c7", "b2b2b2b2"],
        "the sent drafts are done; the discarded one stays taken"
    );
    agent.shutdown().await;
}

/// The digest's and the log's answers have Right and Wrong (tests/standin.test.cjs `marks`),
/// which mark an answer through POST /api/standin/log/{id}/mark for the history signal of
/// its topic's next scores: the owner's mark shows pressed in both; Wrong in the digest marks
/// it wrong, saying it is busy, and both show it; Wrong again in the log takes the mark off;
/// a refusal shows under the buttons in the server's words, changing nothing; a taken
/// message and a draft that waits have none. Focus stays on the button pressed.
#[tokio::test]
async fn the_standin_digest_and_log_mark_an_answer_right_or_wrong() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_scored(&profile);

    standin_page("marks", port, &token).await;

    let marks: Vec<(String, Option<proofkin::standin::log::Mark>)> =
        std::fs::read_to_string(profile.standin_log_path())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<proofkin::standin::log::Entry>(line).unwrap())
            .filter(|entry| entry.mark.is_some())
            .map(|entry| (entry.id, entry.mark))
            .collect();
    assert_eq!(
        marks,
        [(
            "a1a1a1a1".to_owned(),
            Some(proofkin::standin::log::Mark::Right)
        )]
    );
    agent.shutdown().await;
}
