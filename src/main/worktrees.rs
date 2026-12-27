use std::collections::HashMap;
use std::time::SystemTime;

use proofkin::housekeeping::{
    Housekeeping, InUse, Inventory, Plan, Record, SESSION_STATE, size_text,
};

use super::*;

/// Bytes in GiB with one decimal, for the command line.
fn gib_text(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// `proofkin worktrees`: what the agent's work keeps on disk; with `clean`, a housekeeping
/// pass now, or with `dry_run` what one would remove.
pub(super) async fn run_worktrees(profile: &str, clean: bool, dry_run: bool) -> Result<()> {
    let profile = Profile::open(profile)?;
    let keeper = Housekeeping::of(&profile, &profile.worktrees_dir())?;
    if clean {
        return clean_now(&profile, &keeper, dry_run).await;
    }
    let inventory = keeper.inventory();
    list_worktrees(&profile, &inventory);
    let in_use = if inventory.branches.is_empty() {
        InUse::default()
    } else {
        in_use(&profile).await.unwrap_or_else(|error| {
            println!("{error:#}: a branch its resumable plan steps use may be said to go");
            InUse::default()
        })
    };
    let plan = keeper.plan_task_branches(&in_use, SystemTime::now());
    list_branches(&inventory, &plan);
    // The inventory has said which folders it couldn't look at.
    for note in plan.notes.iter().filter(|n| !inventory.notes.contains(n)) {
        println!("{note}");
    }
    list_sessions(&keeper, &inventory);
    for note in &inventory.notes {
        println!("{note}");
    }
    println!("Footprint: {}", inventory.footprint().summary());
    match Record::load(&keeper.record) {
        Ok(Some(record)) => {
            println!(
                "Last cleanup {}: {}",
                ago(unix_now().saturating_sub(record.at)),
                record.cleanup().summary()
            );
            for failed in &record.failed {
                println!("  {failed}");
            }
        }
        Ok(None) => println!("No cleanup yet: the agent cleans up hourly and when a task ends"),
        Err(error) => println!("The last cleanup can't be read: {error:#}"),
    }
    println!("Housekeeping: {}", profile.config.housekeeping.summary());
    Ok(())
}

fn list_worktrees(profile: &Profile, inventory: &Inventory) {
    let worktrees = &inventory.worktrees;
    if worktrees.is_empty() {
        println!("profile '{}' has no task worktrees yet", profile.name);
        return;
    }
    let width = worktrees
        .iter()
        .map(|w| w.worktree.name.len())
        .max()
        .unwrap_or(0);
    let mut total = 0u64;
    for measured in worktrees {
        let worktree = &measured.worktree;
        let size = measured.checkout_bytes.saturating_add(measured.cache_bytes);
        total = total.saturating_add(size);
        let state = if worktree.in_use() { "in use" } else { "idle" };
        let used = worktree
            .used
            .and_then(|at| at.elapsed().ok())
            .map_or_else(|| "never used".to_owned(), |age| used_ago(age.as_secs()));
        println!(
            "  {:<width$}  {state:<6}  {:>10}  {used}",
            worktree.name,
            gib_text(size)
        );
    }
    println!(
        "{}, {} with their build caches",
        plural(worktrees.len(), "worktree", "worktrees"),
        gib_text(total)
    );
}

/// The task branches of the folders shared with worktrees, each with when its commit was made,
/// whether it holds unfinished work or a task works on it, and whether it stays or goes by
/// `plan`, with why.
fn list_branches(inventory: &Inventory, plan: &Plan) {
    let branches = &inventory.branches;
    if branches.is_empty() {
        println!("no task branches");
        return;
    }
    let names: Vec<String> = branches
        .iter()
        .map(|branch| format!("{}: {}", branch.folder, branch.name))
        .collect();
    let width = names.iter().map(String::len).max().unwrap_or(0);
    let stays = plan.kept.iter().map(|item| (item, "stays"));
    let goes = plan
        .items()
        .map(|item| (item, "the next cleanup removes it"));
    let verdicts: HashMap<&str, (&str, &str)> = stays
        .chain(goes)
        .map(|(item, verdict)| (item.name.as_str(), (verdict, item.why.as_str())))
        .collect();
    for (branch, name) in branches.iter().zip(&names) {
        let verdict = verdicts.get(name.as_str());
        // Not twice, where the reason says it.
        let unsaid = |fact: &str| verdict.is_none_or(|(_, why)| !why.contains(fact));
        let mut said = vec![format!("committed {}", ago_at(branch.committed))];
        if branch.unfinished && unsaid("holds unfinished work") {
            said.push("holds unfinished work".to_owned());
        }
        if branch.checked_out && unsaid("task works on it") {
            said.push("a task works on it".to_owned());
        }
        let why = verdict.map_or_else(String::new, |(verdict, why)| format!("; {verdict}: {why}"));
        println!("  {name:<width$}  {}{why}", said.join(", "));
    }
    println!("{}", plural(branches.len(), "task branch", "task branches"));
}

/// The model's session logs, the least recently written first, each with its size, when it
/// was last written and whether its session runs now.
fn list_sessions(keeper: &Housekeeping, inventory: &Inventory) {
    let sessions = &inventory.sessions;
    if sessions.is_empty() {
        println!("no model session logs");
        return;
    }
    let width = sessions.iter().map(|s| s.id.len()).max().unwrap_or(0);
    let mut total = 0u64;
    for session in sessions {
        total = total.saturating_add(session.bytes);
        let written = session.written.map_or_else(
            || "never written".to_owned(),
            |at| format!("last written {}", ago_at(at)),
        );
        let running = if session.live { ", running" } else { "" };
        println!(
            "  {:<width$}  {:>10}  {written}{running}",
            session.id,
            size_text(session.bytes)
        );
    }
    let place = keeper
        .copilot_home
        .as_ref()
        .map(|home| format!(", in {}", home.join(SESSION_STATE).display()))
        .unwrap_or_default();
    println!(
        "{}, {}{place}",
        plural(sessions.len(), "model session log", "model session logs"),
        size_text(total)
    );
}

/// Runs a housekeeping pass now, keeping what the running agent's work uses, or with `dry_run`
/// lists what one would remove and why it keeps each task branch, removing nothing.
async fn clean_now(profile: &Profile, keeper: &Housekeeping, dry_run: bool) -> Result<()> {
    let in_use = match in_use(profile).await {
        Ok(in_use) => in_use,
        Err(error) if dry_run => {
            println!("{error:#}: what its resumable plan steps use may be listed too");
            InUse::default()
        }
        Err(error) => return Err(error.context("nothing was removed")),
    };
    if !dry_run {
        let record = keeper.run(&in_use);
        println!("{}", record.summary());
        return Ok(());
    }
    let plan = keeper.plan(&in_use, SystemTime::now());
    if plan.items.is_empty() {
        println!("Housekeeping would remove nothing now (a dry run: nothing is removed).");
    } else {
        let bytes = plan
            .items()
            .fold(0u64, |bytes, item| bytes.saturating_add(item.bytes));
        println!(
            "Housekeeping would remove these, {} in all (a dry run: nothing is removed):",
            size_text(bytes)
        );
        for item in plan.items() {
            println!("  {}", item.text());
        }
    }
    if !plan.kept.is_empty() {
        println!("It keeps these task branches:");
        for item in &plan.kept {
            println!("  {}: {}", item.name, item.why);
        }
    }
    for note in &plan.notes {
        println!("{note}");
    }
    Ok(())
}

/// What the profile's running agent says its running and resumable work uses: nothing when it
/// doesn't run.
async fn in_use(profile: &Profile) -> Result<InUse> {
    if !profile.is_running() {
        return Ok(InUse::default());
    }
    Agent::request_running_in_use(profile)
        .await
        .context("the running agent didn't say what its running and resumable work uses")
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// How long ago `at` was, as [`ago`] says it.
fn ago_at(at: SystemTime) -> String {
    ago(at.elapsed().map_or(0, |age| age.as_secs()))
}

/// `secs` ago, in the unit that fits: "just now", "5 minutes ago", "3 hours ago", "2 days ago".
fn ago(secs: u64) -> String {
    match secs {
        0..120 => "just now".to_owned(),
        120..7_200 => format!("{} minutes ago", secs / 60),
        7_200..172_800 => format!("{} hours ago", secs / 3_600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

fn used_ago(secs: u64) -> String {
    format!("used {}", ago(secs))
}

/// `n` of a thing, in words: "1 task branch", "3 task branches".
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
