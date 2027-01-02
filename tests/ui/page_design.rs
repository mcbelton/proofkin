// The tests of the page's design: the UX guidelines, dialogs, buttons, statuses, filters and
// text boxes, accessibility, and the links in the docs.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The page follows docs/ux-guidelines.md where a machine can tell: its theme color,
/// in-page confirmations (never window.confirm), no HTML built from strings.
#[tokio::test]
async fn the_page_follows_the_ux_guidelines() {
    let home = tempfile::tempdir().unwrap();
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let port: u16 = rest.split_once("/#t=").unwrap().0.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    assert!(page.contains(r#"<meta name="theme-color""#));
    for id in [
        "confirm-dialog",
        "plan-editor-page",
        "tools-dialog",
        "when-repeat",
        "when-preview",
        "playbook-pick",
        "playbook-choices",
        "plan-view",
        "plan-builder",
        "worker-list",
        "worker-dialog",
        "factory-list",
        "factory-new-dialog",
        "factory-agent-dialog",
        "factory-edit-mode",
        "fpanel-releases",
        "fpanel-deployments",
        "fpanel-metrics",
        "fpanel-drift",
        "fpanel-improve",
        "fpanel-share",
        "factory-catalog-btn",
        "factory-catalog-dialog",
        "connect",
        "connect-toggle",
        "tunnel",
        "standin",
        "standin-toggle",
        "standin-open",
        "standin-try-open",
        "standin-dialog",
        "check-options",
        "attempts",
        "run-download",
        "pr-proof",
        "clear-tasks-btn",
        "add-monitor-btn",
        "monitor-dialog",
        "team-dialog",
        "models-dialog",
        "branch-dialog",
        "pr-changes",
        "resume-dialog",
        "run-resume",
        "invite-dialog",
        "invite-open",
        "invite-list",
        "invite-command",
        "invite-copy",
        "docs-open",
        "docs-dialog",
        "docs-frame",
        "docs-review",
        "docs-review-docs",
        "docs-review-start",
        "docs-findings",
        "docs-findings-list",
        "docs-improve",
        "ideas-panel",
        "ideas-list",
        "idea-new-btn",
        "idea-new-dialog",
        "idea-dialog",
        "idea-stages",
        "idea-graph",
        "idea-pause",
        "new-repo-btn",
        "repo-new-dialog",
        "repo-new-done",
        "repo-new-link",
    ] {
        assert!(page.contains(&format!(r#"id="{id}""#)), "{id}");
    }
    for id in [
        "invite-error",
        "invite-copy-error",
        "invite-list-error",
        "docs-error",
        "docs-review-error",
        "idea-new-error",
        "idea-error",
        "repo-new-error",
    ] {
        assert!(page.contains(&format!(r#"class="form-error" id="{id}" role="alert""#)));
    }
    // Playbooks need explaining, so they're picked from cards, not a native dropdown.
    assert!(!page.contains(r#"<select id="playbook""#));
    for prefix in ["plan", "plan-editor"] {
        for (setting, label) in [
            ("model", "Model"),
            ("effort", "Reasoning"),
            ("kind", "Kind"),
        ] {
            let id = format!("{prefix}-{setting}");
            assert!(
                page.contains(&format!(r#"<label for="{id}">{label}"#)),
                "{id}"
            );
            assert!(page.contains(&format!(r#"<select id="{id}""#)), "{id}");
        }
    }
    let confirm = regex::Regex::new(r"\bconfirm\(").unwrap();
    let html =
        regex::Regex::new(r"\.(inner|outer)HTML\b|insertAdjacentHTML|document\.write").unwrap();
    // Every dialog closes with Escape (and a stray backdrop click never loses input).
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    let dialogs = regex::Regex::new(r#"<dialog[^>]*\bid="([^"]+)""#).unwrap();
    assert!(dialogs.captures_iter(&page).count() >= 10);
    for d in dialogs.captures_iter(&page) {
        assert!(
            guarded.contains(&format!("\"#{}\"", &d[1])),
            "{} isn't guarded",
            &d[1]
        );
    }
    // One name, one meaning: the page's scripts share one scope, where a second
    // declaration of a function silently replaces the first, and a const, let or class
    // of a name declared before stops the later script (a SyntaxError).
    let declared = regex::Regex::new(
        r"(?m)^(?:(?:async )?function\*? (\w+)\(|(?:const|let|var|class) (\w+)\b)",
    )
    .unwrap();
    let mut declarations = std::collections::HashMap::new();
    let version = env!("CARGO_PKG_VERSION");
    for script in [
        "/app.js",
        "/markdown.js",
        "/md-preview.js",
        "/models.js",
        "/branches.js",
        "/resume.js",
        "/task-clear.js",
        "/task-ask-again.js",
        "/pane-filter.js",
        "/pane-find.js",
        "/pane-pages.js",
        "/pane-sections.js",
        "/task-groups.js",
        "/plan-family.js",
        "/plan-priority.js",
        "/plans-graph.js",
        "/plans-view.js",
        "/m365.js",
        "/link.js",
        "/menu.js",
        "/avatars.js",
        "/layout.js",
        "/tools.js",
        "/plan-text.js",
        "/plan-layout.js",
        "/plan-summary.js",
        "/plan-timeline.js",
        "/plan-graph.js",
        "/plan-designer.js",
        "/plan-colors.js",
        "/plan-suggest.js",
        "/plan-tree.js",
        "/chat-audience.js",
        "/plan-builder.js",
        "/workers.js",
        "/factory.js",
        "/factory-share.js",
        "/factory-work.js",
        "/connect.js",
        "/tunnel.js",
        "/devices.js",
        "/standin.js",
        "/standin-setup.js",
        "/inbox.js",
        "/settings-history.js",
        "/approval-messages.js",
        "/settings.js",
        "/develop.js",
        "/develop-factory.js",
        "/docs.js",
        "/idea.js",
        "/repo-skill.js",
        "/repo-connect.js",
        "/start.js",
    ] {
        let url = format!("{script}?v={version}");
        assert!(
            page.contains(&format!(r#"<script src="{url}" defer>"#)),
            "{url}"
        );
        let js = request(port, "GET", &url, &host, None, None).await;
        assert_eq!(js.status, 200, "{script}");
        assert!(
            js.headers
                .contains("cache-control: public, max-age=31536000, immutable"),
            "{script}"
        );
        assert!(
            js.headers.contains("content-type: text/javascript"),
            "{script}"
        );
        assert!(
            !confirm.is_match(&js.body),
            "{script} asks with window.confirm"
        );
        assert!(
            !html.is_match(&js.body),
            "{script} builds HTML from strings"
        );
        for name in declared
            .captures_iter(&js.body)
            .filter_map(|c| c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_owned()))
        {
            if let Some(first) = declarations.insert(name.clone(), script) {
                panic!("{name} is declared in {first} and again in {script}");
            }
        }
    }
    let guide = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/ux-guidelines.md"),
    )
    .unwrap();
    assert!(guide.contains("## Definition of done"));
    // Below 1180 px the conversation keeps the window's height and stays in view, so
    // its composer never scrolls off; empty states read as sentences.
    let stylesheet = format!("/app.css?v={version}");
    assert!(page.contains(&format!(r#"<link rel="stylesheet" href="{stylesheet}">"#)));
    let css = request(port, "GET", &stylesheet, &host, None, None).await;
    assert_eq!(css.status, 200);
    assert!(
        css.headers
            .contains("cache-control: public, max-age=31536000, immutable")
    );
    let css = css.body;
    let narrow = css
        .split("@media (max-width: 1180px)")
        .nth(1)
        .and_then(|rest| rest.split("@media").next())
        .unwrap();
    assert!(
        narrow.contains(".main { position: sticky;") && narrow.contains("height: calc(100vh"),
        "{narrow}"
    );
    assert!(css.contains(".list li.empty { display: block; }"));
    // Times show their day unless it's today (lists span days); counts agree.
    let stamp = app
        .split("function stamp(ms) {")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("app.js formats times with stamp()");
    assert_eq!(
        app.matches("clock(").count(),
        1 + stamp.matches("clock(").count(),
        "only stamp() shows a time on its own (it adds the day when it isn't today)"
    );
    assert!(!app.contains("length} steps`"), "\"1 steps\"");
    // A new agent shows its first steps in place of the empty conversation.
    assert!(app.contains("function getStartedNode()"));
    agent.shutdown().await;
}

/// The filter-and-sort toolbar a pane's sections share (ui/pane-filter.js, #2497): toggle chips
/// (aria-pressed; one parameter's chips match any, different parameters' all), a labelled sort,
/// the "N of M" count, Clear and a debounced polite status ("2 of 4 shown"). Its state is kept
/// per profile in the browser's storage and in the address (#tasks?is=failed&sort=oldest),
/// keeping the find bar's and other sections' parameters, so a reload or a shared link restores
/// it; an in-page link's address (#plan-41) is the main page's, so the state still reaches it;
/// Clear resets both; live redraws keep the filters and the focus
/// (tests/pane_filter.test.cjs, run in node).
#[test]
fn sections_share_a_filter_and_sort_toolbar_kept_in_storage_and_the_address() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pane_filter.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the pane filter tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the closed set of statuses' cases (tests/status_set.test.cjs, #2620) in
/// node, which loads app.js's functions (tests/app-loader.cjs) and the plan graph's scripts, as
/// the page does, on the small fake page of tests/fake-page.cjs.
fn status_set_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/status_set.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the status set's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The page defines its statuses once (ui/app/12-status.js, #2620), and they are the server's
/// (src/status.rs): its keys in its order, worst first, its words and its outcomes, with the
/// page's own Resumed. Each word is one or two words, no two statuses share a word or an icon,
/// Paused and Skipped have their own, and the plan graph and its layout and timeline say the
/// same words.
#[test]
fn the_page_defines_one_closed_set_of_statuses_as_the_server_does() {
    status_set_cases("set");
}

/// A task's chip shows the server's `state`, so Timed out and Lost contact never read as
/// Failed; from an older boss it keeps Paused apart from Skipped and says Needs you and Lost
/// contact (#2620). A chip is its status's one icon and its word, a status the set doesn't
/// have shows as Waiting, and a roll-up names the worst first with counts in words ("1 failed
/// · 2 need you · 5 done").
#[test]
fn status_chips_come_from_the_set_and_roll_up_worst_first_in_words() {
    status_set_cases("chips");
}

/// Runs one section of Edit / Preview's cases (tests/md_preview.test.cjs) in node, which
/// loads ui/markdown.js, ui/md-preview.js and the code of ui/app.js and ui/tools.js that
/// makes and shows the Markdown text boxes, on a small fake page.
fn md_preview_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/md_preview.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run Edit / Preview's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The chat composer, a sign-off's note, the skill editor and the plan editor's Describe
/// tab (its goal and its note) each have an Edit / Preview switch, and each preview is
/// what the page shows of that text later, drawn by the page's own code (the audit log's
/// note, View skill without its front matter, a task's card, a message's bubble), all
/// through markdownShown and renderMarkdown, the one renderer. Labels still name the boxes.
#[test]
fn markdown_text_boxes_have_a_preview_switch_that_shows_the_text_as_it_is_shown_later() {
    md_preview_cases("boxes");
}

/// The switch is Edit | Preview at the box's top left: one radio group named for what it
/// previews, its two labeled options' aria-checked saying which shows (by click or
/// script), one of them in the tab order, each naming Ctrl+Shift+P; the preview is a named
/// region in the tab order with its own id; the checked option differs from the other in
/// more than color, and the options, the preview's text, code, tables, bubble and focus
/// ring meet WCAG AA in the light, dark and system dark themes, and forced colors.
#[test]
fn the_write_preview_switch_is_a_radio_group_with_its_state_and_meets_wcag_aa_contrast() {
    md_preview_cases("toggle");
}

/// Ctrl+Shift+P switches to the preview from the box and back from the preview (and from
/// either option), moving the focus and keeping the browser's own shortcut from running,
/// whatever the keyboard layout; the arrow keys move between Edit and Preview; other keys,
/// other modifiers and typing with an input method don't switch, and only the box with the
/// focus switches.
#[test]
fn ctrl_shift_p_switches_between_writing_and_preview() {
    md_preview_cases("keys");
}

/// Switching to the preview and back, by keys or by the switch, keeps the text, the cursor
/// and selection (with its direction) and the box's scroll position; the preview opens in
/// the box's size, as far down as the box was; text a script sets redraws the preview, an
/// emptied box (sent or saved) and a script's focus go back to writing.
#[test]
fn switching_to_the_preview_and_back_keeps_the_text_cursor_and_scroll_position() {
    md_preview_cases("keeps");
}

/// Under each Markdown box a muted hint, tied to the box by aria-describedby next to its
/// other descriptions, says Markdown works (bold, italic, a link, code) and Ctrl+Shift+P
/// previews; only the chat composer's adds that `@` mentions a peer and `#` links an issue.
/// In Plan mode the composer, and the plan editor's Text view, show instead that plans are
/// colored as you type, that Ctrl+Space suggests at the caret, and that `@`, `#` and `key=`
/// suggest what to type; the hints meet
/// WCAG AA on every background they sit on in the light, dark and system dark themes.
#[test]
fn markdown_and_plan_boxes_say_what_they_take_in_a_muted_hint() {
    md_preview_cases("hints");
}

/// A knowledge topic's text box starts at 8 lines and grows with its text, its Markdown hint
/// and its size on one line under it. In its preview, `#` to `####` are headings of
/// decreasing sizes, code has no ligatures (`-->` stays three characters, as in the box), and
/// a note says that Mermaid diagrams show as code, only when the text has one.
#[test]
fn a_topics_editor_grows_and_its_preview_shows_headings_code_and_a_diagram_note() {
    md_preview_cases("topic");
}

/// Each agent, digital worker, squad and factory agent has an avatar of its own, drawn from its
/// key: the same every time, mirrored, two near hues, its shape from its kind; this agent's is
/// also the tab's icon (tests/avatars.test.cjs, run in node).
#[test]
fn avatars_are_unique_per_key_and_shaped_by_kind() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/avatars.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the avatar tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Buttons that do a common action show its icon (#1874): every data-icon the web UI uses names
/// an icon ui/app.css draws as a 24 × 24 SVG mask in the text's color, every icon is used, the
/// header's, the Documents dialog's and every dialog's Close carry theirs, and Cancel, OK, Done
/// and Skip have words only (tests/button_icons.test.cjs, run in node).
#[test]
fn buttons_with_an_icon_name_one_the_stylesheet_draws() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/button_icons.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the button icon tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// README.md stays a short front page, at most 50 KiB, so GitHub's repository page shows all
/// of it (#3205); every relative link and #anchor in README.md and docs/**/*.md, and the app's
/// links into the docs (src/repo_fit.rs, src/ui/connect.rs), resolve to a file git tracks with
/// its exact case and to a heading's GitHub anchor or an <a id>/<a name>. The cases
/// (tests/docs_links.test.cjs) run with `node --test`.
#[test]
fn docs_links_resolve_and_the_readme_stays_small() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_links.test.cjs");
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap"])
        .arg(&cases)
        .output()
        .expect("node must be installed to run the docs links' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().any(|line| line.trim() == "# pass 8"),
        "all eight cases must run and pass: {stdout}"
    );
}

#[test]
fn the_page_builds_each_dialog_once_on_first_use() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dialogs.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .output()
        .expect("node must be installed to run the web UI's dialog tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2565: the confirm dialog is an alertdialog with no "Are you sure?" or "OK" of its
/// own, and a confirmation without its own title or action label throws; an irreversible one
/// starts on Cancel, any other on its action. A changed form dialog asks "Discard …?" before
/// Escape or its Cancel closes it, Keep editing (focused) goes back to the field, Discard
/// closes it; unchanged, or a dialog that isn't a form, closes at once.
#[test]
fn confirmations_focus_cancel_only_when_irreversible_and_changed_dialogs_ask_before_discarding() {
    settings_cases("dialogs");
}

/// Runs one section of tests/action_rows.test.cjs in node on ui/app.css (#1116).
fn action_rows_cases(section: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("action_rows.test.cjs"))
        .arg(root.join("ui").join("app.css"))
        .arg(section)
        .output()
        .expect("node must be installed to run the action row tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn buttons_never_break_inside_a_word_and_list_actions_do_not_shrink() {
    action_rows_cases("stylesheet");
}

#[test]
fn in_a_narrow_pane_remove_host_stays_on_one_line_and_the_host_name_wraps() {
    action_rows_cases("narrow");
}

/// In a narrow pane the Tasks head's actions wrap below its title, buttons whole (#1262).
#[test]
fn in_a_narrow_pane_the_tasks_heads_actions_wrap_below_its_title_with_one_line_labels() {
    action_rows_cases("head");
}

/// The icons' outline never reaches text in an inline SVG; the plan graph's text has none (#1168).
#[test]
fn text_in_an_inline_svg_never_inherits_the_icon_outline() {
    action_rows_cases("svgtext");
}

/// Runs one section of tests/ux_screens.test.cjs in node on ui/app.css (#1395).
fn ux_screens_cases(section: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("ux_screens.test.cjs"))
        .arg(root.join("ui").join("app.css"))
        .arg(section)
        .output()
        .expect("node must be installed to run the UX screens tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// No rule of the page's stylesheet draws text under 12 px (#1395): badges, the times and
/// commits of the conversation's notices and a shared folder's checks among them.
#[test]
fn the_page_draws_no_text_under_12_px() {
    ux_screens_cases("text");
}

/// A running plan's card in Tasks keeps each step's and peer's name whole on one line (#1395):
/// in its step chips (never cut off with an ellipsis), its steps' titles, what they wait for
/// and their progress, a name never wraps at its hyphen.
#[test]
fn a_plan_cards_step_and_peer_names_stay_whole_and_are_never_cut_off() {
    ux_screens_cases("names");
}

/// A toast, and an error's, meets WCAG AA contrast in the light and dark themes, chosen or by
/// the system: an error's is the theme's color on its red, never white on the dark theme's
/// light red (2.76:1), as the UX check found it on the conversation (#1744).
#[test]
fn toasts_meet_wcag_aa_contrast_in_light_and_dark() {
    ux_screens_cases("toasts");
}

/// The UX check's fake GitHub CLI (e2e/agent/gh.cjs, tests/ux_fake_gh.test.cjs, #2698) takes
/// back the state's lock a gh call killed while holding it left, and an old one that names no
/// owner; waits on a running writer's lock, never taking it, and keeps its write; leaves the
/// state whole JSON when a write is killed halfway; passes over the break file of a call killed
/// while taking back a lock, but not a running one's; publishes a lock only with its owner's
/// name in it, so a taker delayed while publishing can't take a lock a call is taking back;
/// publishes a break file the same way, so a call delayed while making one isn't passed over;
/// and fails a real filesystem error at once, naming its path and code, never as a lock that
/// stayed.
#[test]
fn the_ux_checks_fake_github_takes_back_a_lock_left_behind_and_writes_its_state_whole() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ux_fake_gh.test.cjs");
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap"])
        .arg(&cases)
        .output()
        .expect("node must be installed to run the fake GitHub CLI's tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().any(|line| line.trim() == "# pass 8"),
        "all eight cases must run and pass: {stdout}"
    );
}

/// Each run of the UX check's test agent (e2e/agent/start.mjs, tests/e2e_agent_isolation.test.cjs,
/// #5195) is its own: two that overlap, beside an agent of neither, have a live agent, port and
/// profile each, whatever settings they inherit; one that stops, fails to start, is cancelled or
/// exits without stopping its agent ends that agent and removes its own folder only; an agent that
/// can't be started doesn't hold its caller; and the Playwright configuration sets no agent's
/// address and can write to a folder of the run's own.
#[test]
fn overlapping_ux_check_runs_each_have_their_own_agent_and_end_only_that_one() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e_agent_isolation.test.cjs");
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap"])
        .arg(&cases)
        .output()
        .expect("node must be installed to run the test agent's isolation tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().any(|line| line.trim() == "# pass 5"),
        "all five cases must run and pass: {stdout}"
    );
}

/// Runs one part of the cases of the page's busy buttons, incomplete forms, inline Undo and
/// typed-name confirm (tests/busy_forms_undo.test.cjs) in node.
fn busy_forms_undo_case(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("busy_forms_undo.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the busy button and Undo tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), format!("ok: {part}"));
}

/// Issue #2670: a busy button is aria-disabled, never disabled, says what it does and keeps its
/// focus; another click, Enter or Space does nothing; it is restored once its request ends, well
/// or not, keeping its idempotency key for a retry after a failure.
#[test]
fn a_busy_button_keeps_its_focus_ignores_repeats_and_is_restored_on_success_and_error() {
    busy_forms_undo_case("busy");
}

/// Issue #2670: an incomplete form's primary action stays enabled and lands on the error
/// summary or the first field in error, each field saying its problem under it; a field that
/// passes is cleared as the owner types; an option that doesn't apply is aria-disabled with its
/// reason.
#[test]
fn an_incomplete_forms_primary_action_stays_enabled_and_lands_on_its_problems() {
    busy_forms_undo_case("form");
}

/// Issue #2672: a recoverable action's timed Undo shows on the row or card it changed, said in a
/// polite status; it calls the restore path, shows a refusal by it, and goes once undone or once
/// the restore window ends.
#[test]
fn a_recoverable_actions_inline_undo_restores_it_until_its_window_ends() {
    busy_forms_undo_case("undo");
}

/// Issue #2672: the confirm dialog asks for a typed name for a rare irreversible action with a
/// wide reach: focus starts in the field, another name is refused under it, Escape cancels.
#[test]
fn a_typed_name_confirm_refuses_another_name_and_escape_cancels_it() {
    busy_forms_undo_case("typed");
}

/// Issue #2670: a button that waits on a request is busy, aria-disabled (busyButton, markBusy,
/// drawnBusy in ui/app/), never disabled, so that it keeps its focus. The page's scripts set
/// `disabled = true` only on the controls listed here, each with why; a new one fails until it
/// is made busy instead, or listed with its reason.
#[test]
fn the_pages_scripts_disable_no_busy_button_only_the_listed_controls() {
    let allowed: &[(&str, &str, &str)] = &[
        (
            "ui/app/10-core.js",
            "for (const c of document.querySelectorAll(\"#composer textarea, #composer button, #composer select, #composer fieldset, #add-peer-btn\")) c.disabled = true;",
            "the session ended: nothing can be sent",
        ),
        (
            "ui/app/23-chat-memory.js",
            "save.disabled = true;",
            "the models are still being listed",
        ),
        (
            "ui/app/30-squads.js",
            "for (const i of inputs) i.disabled = true;",
            "checkboxes, not buttons",
        ),
        (
            "ui/app/35-plan-settings.js",
            "fields.disabled = true;",
            "the release settings' fields while they save, not buttons: Save is busy and has the focus",
        ),
        (
            "ui/app/40-schedules.js",
            "if (box) { box.checked = false; box.disabled = true; }",
            "a fix filed already: a checkbox that no longer applies",
        ),
        (
            "ui/app/45-playbooks.js",
            "submit.disabled = true;",
            "the providers that could draft are still being read",
        ),
        (
            "ui/app/50-health.js",
            "for (const field of held) field.disabled = true;",
            "a knowledge topic's fields while it saves, not buttons: the pressed button is busy",
        ),
        (
            "ui/app/55-github.js",
            "toggle.disabled = true;",
            "a checkbox",
        ),
        (
            "ui/app/55-github.js",
            "$(\"#pr-proof\").disabled = true;",
            "a checkbox, until the commit's record is checked",
        ),
        (
            "ui/app/61-backlog.js",
            "for (const field of fields) field.disabled = true;",
            "backlog settings inputs and select, or the repository input, while a change saves",
        ),
        (
            "ui/docs-reader.js",
            "d.buttons.large.disabled = true;",
            "no diagram to show larger",
        ),
        (
            "ui/docs-reader.js",
            "d.buttons.copySvg.disabled = true;",
            "no diagram to copy",
        ),
        (
            "ui/factory.js",
            "run.disabled = true;",
            "no estimate yet for what changed",
        ),
        (
            "ui/models.js",
            "$(\"#models-save\").disabled = true;",
            "the models are still being listed",
        ),
        ("ui/standin.js", "box.disabled = true;", "a checkbox"),
        ("ui/tools.js", "toggle.disabled = true;", "a checkbox"),
        ("ui/workers.js", "input.disabled = true;", "a text field"),
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut scripts = Vec::new();
    for dir in ["ui", "ui/app"] {
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "js") {
                let name = format!("{dir}/{}", path.file_name().unwrap().to_string_lossy());
                scripts.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut found = Vec::new();
    for (name, text) in &scripts {
        for line in text.lines().map(str::trim) {
            if line.contains("disabled = true") {
                found.push((name.clone(), line.to_owned()));
            }
        }
    }
    let unlisted: Vec<_> = found
        .iter()
        .filter(|(name, line)| !allowed.iter().any(|(f, l, _)| f == name && l == line))
        .collect();
    assert!(
        unlisted.is_empty(),
        "make these busy (markBusy, busyButton or drawnBusy), or list them with why: {unlisted:#?}"
    );
    let gone: Vec<_> = allowed
        .iter()
        .filter(|(f, l, _)| !found.iter().any(|(name, line)| name == f && line == l))
        .collect();
    assert!(gone.is_empty(), "listed, but no longer there: {gone:#?}");
}
