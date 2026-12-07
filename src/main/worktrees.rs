use super::*;

/// Bytes in GiB with one decimal, for the command line.
fn gib_text(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

pub(super) fn run_worktrees(profile: &str) -> Result<()> {
    let profile = Profile::open(profile)?;
    let worktrees = proofkin::worktree::numbered_worktrees(&profile.worktrees_dir());
    if worktrees.is_empty() {
        println!("profile '{}' has no task worktrees yet", profile.name);
        return Ok(());
    }
    let width = worktrees.iter().map(|w| w.name.len()).max().unwrap_or(0);
    let mut total = 0u64;
    for worktree in &worktrees {
        let size = worktree.size();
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
        "{} worktrees, {} with their build caches",
        worktrees.len(),
        gib_text(total)
    );
    Ok(())
}

fn used_ago(secs: u64) -> String {
    match secs {
        0..120 => "used just now".to_owned(),
        120..7_200 => format!("used {} minutes ago", secs / 60),
        7_200..172_800 => format!("used {} hours ago", secs / 3_600),
        _ => format!("used {} days ago", secs / 86_400),
    }
}
