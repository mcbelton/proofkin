// The tests of the idea dialog: its repository, peers and reviewers, its checks, and the preview
// of its stages and plans.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// From an idea's A new repository on a connected worker that isn't a digital worker: the
/// hint names such workers, a peer that doesn't link a new repository for you says so under
/// the name, the server's refusal shows inline keeping what was typed, declining makes
/// nothing, and once confirmed the flow is asked for on that worker with the new repository
/// (tests/idea_new_repo.test.cjs, run in node).
#[test]
fn an_ideas_new_repository_can_go_to_a_connected_worker_that_links_it() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/idea_new_repo.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the From an idea tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// New from an idea's Peer or squad offers the connected peers that run coding tasks and the
/// squads with such a member, marking paused and offline ones and never picking one of them by
/// default; it leaves out Microsoft 365 workers (m365-reader, ux-m365), peers that run no tasks
/// or share nothing they may edit, and squads of only those. Reviewers come only from the
/// existing squads that can review (qa only when it exists), each labeled by how many members
/// it has and how many are connected, with their names in its title and the hint; with none,
/// the field says how to make one and Start refuses inline. The last peer, folder and reviewers
/// picked are kept by the browser for each profile (tests/idea_peers.test.cjs, run in node).
#[test]
fn an_ideas_peers_and_reviewers_are_ones_that_can_do_the_work() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/idea_peers.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the From an idea tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// #1688: New from an idea says why a choice can't work next to its field as soon as it is
/// made, in the agent's words (`POST /api/ideas/check`): a folder you may only read, a squad
/// with no connected member that can do the work, a reviewers squad that no longer exists, a
/// worker that can't have the new repository, and checks the owner named that the folder
/// doesn't have, naming those to pick instead (defaults are never warned about). Start runs
/// the same check and stops on what blocks before asking for anything; checks don't block. A
/// folder's plan conventions pick its squad and fill Test and Lint with their verify checks,
/// offered with the folder's own and the built-in checks. A check's answer that comes after a
/// later one is dropped (tests/idea_check.test.cjs, run in node).
#[test]
fn an_ideas_impossible_choice_is_flagged_before_start() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/idea_check.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the From an idea tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// #1688: New from an idea's Next previews the three stages before anything runs: each stage's
/// plans and their steps, where each step runs and its checks, its model runs and about how
/// long it takes where recent runs show it (`POST /api/ideas/preview` only: no flow, run or
/// repository is asked for). The first stage's plan is edited there and checked like any other
/// plan; Start stops on its errors, sends it as edited, and Back keeps the edit while the
/// choices give the same plan. Both steps keep the header, the section cards in a body that
/// alone scrolls, and the footer (#2551). Knowledge is empty until the owner picks topics,
/// and Microsoft 365 content a member may not have offers Run without that content before the
/// folded grant commands (#2562) (tests/idea_preview.test.cjs, run in node).
#[test]
fn an_ideas_stages_and_plans_are_previewed_before_anything_runs() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/idea_preview.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the From an idea tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// #2551: New from an idea meets WCAG 2.2 AA. It is named by its heading and opens on its first
/// field; Next with a problem focuses the first field that has one, marked invalid and described by
/// the error; its body keeps a focused field clear of the footer; errors and warnings say what
/// they are in words, in colors that read at 4.5:1 in both themes; and Escape, the browser's close
/// request or a backdrop click ask before the dialog goes with what was typed
/// (tests/idea_a11y.test.cjs, run in node).
#[test]
fn the_idea_dialog_is_accessible_and_asks_before_closing_with_typed_text() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/idea_a11y.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the From an idea tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
