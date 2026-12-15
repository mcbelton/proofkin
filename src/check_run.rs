//! Running a folder's checks on demand (#1038): any of the checks a peer's folder offers,
//! now and with no model, on the folder's default branch or on a pull request's branch. The
//! web UI starts it from the peer's card (Run checks…), the CLI with
//! `proofkin checks run <peer>:<folder> <check>…`. The peer runs them as it runs a step's
//! checks, each in a check slot, sends their output as it comes and signs the result, which
//! this agent keeps as an evidence run.

use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::agent::{Network, PeerInfo};
use crate::llm::{Access, LlmTask};
use crate::profile::Profile;
use crate::runs::RunRecord;

/// How much of a check run's live output its task card keeps.
pub const KEPT_OUTPUT: usize = 16 * 1024;

/// `peer:folder` as its two names.
pub fn parse_target(text: &str) -> Result<(String, String)> {
    text.trim()
        .trim_start_matches('@')
        .split_once(':')
        .filter(|(peer, folder)| !peer.trim().is_empty() && !folder.trim().is_empty())
        .map(|(peer, folder)| (peer.trim().to_owned(), folder.trim().to_owned()))
        .ok_or_else(|| anyhow!("say where to run them as <peer>:<folder>, e.g. alice:app"))
}

/// The checks asked for, in order: comma-separated or not, without blanks or repeats.
pub fn clean_checks<S: AsRef<str>>(checks: &[S]) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::new();
    for check in checks.iter().flat_map(|c| c.as_ref().split(',')) {
        let check = check.trim();
        if !check.is_empty() && !cleaned.iter().any(|c| c == check) {
            cleaned.push(check.to_owned());
        }
    }
    cleaned
}

/// The task that runs `checks` in folder `share` of `peer` (on `branch`, else its default
/// branch), or why it can't: `check_runs` says whether the peer runs checks on demand.
pub fn task_for(
    peer: &PeerInfo,
    check_runs: bool,
    share: &str,
    checks: &[String],
    branch: Option<&str>,
) -> Result<LlmTask> {
    if !check_runs {
        bail!(
            "{} doesn't run checks on demand: it needs a newer Proofkin",
            peer.name
        );
    }
    if let Some(pause) = peer.pause() {
        bail!("{pause}");
    }
    let folder = peer
        .shares
        .iter()
        .find(|f| f.name == share)
        .ok_or_else(|| anyhow!("{} shares no folder named '{share}' with you", peer.name))?;
    if checks.is_empty() {
        bail!("pick at least one check to run");
    }
    for check in checks {
        if check == crate::spec::DEPS {
            bail!("'{check}' updates the folder's Cargo.lock, so it runs only in a model's step");
        }
        if check == crate::spec::CHANGED {
            bail!(
                "'{check}' runs the tests a step's change adds or edits, so it runs only in a \
                 model's step"
            );
        }
        if check == crate::spec::HOOKS {
            bail!(
                "'{check}' runs the repository's commit hooks on a step's change, so it runs \
                 only in a model's step"
            );
        }
        if !folder.checks.contains(check) && !crate::spec::is_built_in(check) {
            bail!(
                "folder '{share}' on {} has no check named '{check}' (it has: {})",
                peer.name,
                if folder.checks.is_empty() {
                    "none".to_owned()
                } else {
                    folder.checks.join(", ")
                }
            );
        }
    }
    if checks
        .iter()
        .any(|c| folder.checks.contains(c) || c == crate::spec::HOOKS)
        && folder.access < Access::Full
    {
        bail!(
            "its checks run the folder's code, so they need full access; you have {} in '{share}'",
            folder.access
        );
    }
    if let Some(branch) = branch
        && !crate::worktree::branch_name_ok(branch)
    {
        bail!("'{branch}' isn't a branch name");
    }
    Ok(LlmTask::check_run(
        share,
        checks.to_vec(),
        branch.map(str::to_owned),
    ))
}

/// `kept` output with `chunk` added, keeping its last [`KEPT_OUTPUT`] bytes.
pub fn append_output(kept: Option<&str>, chunk: &str) -> String {
    let mut output = kept.unwrap_or_default().to_owned();
    output.push_str(chunk);
    if output.len() <= KEPT_OUTPUT {
        return output;
    }
    let mut cut = output.len() - KEPT_OUTPUT;
    while !output.is_char_boundary(cut) {
        cut += 1;
    }
    // From the start of a line, when one starts soon.
    if let Some(line) = output[cut..].find('\n').filter(|&n| n < 200) {
        cut += line + 1;
    }
    format!("…\n{}", &output[cut..])
}

/// What `proofkin checks run` asks for.
pub struct CliRun {
    /// `peer:folder`.
    pub target: String,
    pub checks: Vec<String>,
    pub branch: Option<String>,
    /// Seconds to wait for the peer to connect (without a running web UI).
    pub wait: u64,
    pub network: Network,
}

/// Runs `run`'s checks, printing their output as it comes and the evidence run kept of them:
/// through the profile's running web UI if there is one, else with its agent for the time
/// being. Whether every check passed.
pub async fn run_cli(profile: &Profile, run: CliRun) -> Result<bool> {
    let (peer, share) = parse_target(&run.target)?;
    let checks = clean_checks(&run.checks);
    if checks.is_empty() {
        bail!("name the checks to run, e.g. proofkin checks run {peer}:{share} test");
    }
    let branch = run
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_owned);
    let ran = in_running_ui(profile, &peer, &share, &checks, branch.as_deref()).await?;
    if let Some(passed) = ran {
        return Ok(passed);
    }
    let trusted = profile
        .trust()?
        .get_by_name(&peer)
        .cloned()
        .ok_or_else(|| anyhow!("{peer} isn't on profile '{}''s allowlist", profile.name))?;
    let (agent, _instance) = crate::factory::manage::peer_agent(
        profile,
        run.network,
        "run checks",
        "the peer's card › Run checks…",
    )
    .await?;
    let connecting = {
        let (agent, addr) = (agent.clone(), trusted.addr());
        tokio::spawn(async move { agent.connect(addr).await })
    };
    let result = async {
        let deadline = Instant::now() + Duration::from_secs(run.wait);
        let info = loop {
            if let Some(info) = agent.peers().into_iter().find(|p| p.id == trusted.id) {
                break info;
            }
            if Instant::now() >= deadline {
                bail!("{peer} didn't connect within {} s", run.wait);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let check_runs = agent.check_run_peers().contains(&info.id);
        let task = task_for(&info, check_runs, &share, &checks, branch.as_deref())?;
        let started = crate::runs::unix_now();
        eprintln!("{}", task.prompt.replace("Run checks", "Running checks"));
        let mut said = String::new();
        let delivered = agent
            .send_task(info.id, task.clone(), None)?
            .finish(|progress| {
                print_progress(&mut said, progress.output.as_deref(), &progress.text)
            })
            .await?;
        let passed = delivered.ok;
        println!("\n{}", delivered.output.trim_end());
        if delivered.evidence.is_none() {
            bail!("{} sent no evidence: nothing was kept", info.name);
        }
        let mut record = RunRecord::for_task(
            agent.name(),
            &agent.id().to_string(),
            &info.name,
            &task,
            delivered,
            started,
        );
        record.peer_ids = crate::runs::peer_ids(&agent);
        record.save(&profile.runs_dir())?;
        println!("Evidence run {}: {}", record.id, record.verdict_line());
        Ok(passed)
    }
    .await;
    connecting.abort();
    agent.shutdown().await;
    result
}

/// Prints a progress message: its output to stdout, what it does now (once) to stderr.
fn print_progress(said: &mut String, output: Option<&str>, text: &str) {
    if let Some(output) = output {
        print!("{output}");
        let _ = std::io::stdout().flush();
    } else if !text.is_empty() && text != said {
        eprintln!("· {text}");
        *said = text.to_owned();
    }
}

/// Runs the checks through the profile's running web UI, as its page does: whether they
/// passed, or `None` if no web UI is running.
async fn in_running_ui(
    profile: &Profile,
    peer: &str,
    share: &str,
    checks: &[String],
    branch: Option<&str>,
) -> Result<Option<bool>> {
    let Some(link) = crate::ui::running_link(profile).await? else {
        return Ok(None);
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    // Checks may run for a long time: the run ends when the peer answers.
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(24 * 3600))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let body = json!({
        "peer": peer,
        "share": share,
        "checks": checks,
        "branch": branch,
        "stream": true,
    });
    let mut reply = client
        .post(format!("{base}/api/checks/run"))
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_string(&body)?)
        .send()
        .await?;
    if !reply.status().is_success() {
        let answer: Value = serde_json::from_slice(&reply.bytes().await?).unwrap_or_default();
        bail!(
            "{}",
            answer["error"]
                .as_str()
                .unwrap_or("the web UI refused to run the checks")
        );
    }
    let (mut buffer, mut said) = (Vec::new(), String::new());
    while let Some(chunk) = reply.chunk().await? {
        buffer.extend_from_slice(&chunk);
        while let Some(end) = buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if message["done"] == json!(true) {
                if let Some(output) = message["output"].as_str() {
                    println!("\n{}", output.trim_end());
                }
                match message["run"].as_str() {
                    Some(run) => println!("Evidence run {run} (proofkin runs show {run})"),
                    None => println!("No evidence run was kept."),
                }
                return Ok(Some(message["ok"] == json!(true)));
            }
            print_progress(
                &mut said,
                message["output"].as_str(),
                message["text"].as_str().unwrap_or_default(),
            );
        }
    }
    bail!("the web UI stopped before the checks finished")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_runs_live_output_keeps_its_latest_part() {
        let mut kept = append_output(None, "first line\n");
        assert_eq!(kept, "first line\n");
        let long = "x".repeat(100) + "\n";
        for _ in 0..400 {
            kept = append_output(Some(&kept), &long);
        }
        kept = append_output(Some(&kept), "last line\n");
        assert!(kept.len() <= KEPT_OUTPUT + 4, "{}", kept.len());
        assert!(
            kept.starts_with("…\nxxx"),
            "starts at a line: {:?}",
            &kept[..10]
        );
        assert!(kept.ends_with("last line\n"));
        assert!(!kept.contains("first line"));
    }

    #[test]
    fn a_check_run_names_its_peer_folder_and_checks() {
        assert_eq!(
            parse_target("@alice:app").unwrap(),
            ("alice".to_owned(), "app".to_owned())
        );
        assert!(parse_target("alice").is_err());
        assert!(parse_target(":app").is_err());
        assert_eq!(
            clean_checks(&["test,e2e", " test ", "", "lint"]),
            vec!["test", "e2e", "lint"]
        );
    }
}
