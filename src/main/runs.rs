use super::*;

#[derive(Subcommand)]
pub(super) enum RunsCommand {
    /// List saved runs, newest first.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print a run's evidence report (Markdown).
    Show {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Where the profile's plan runs' time and premium requests went, from their ledgers
    /// (runs/<id>/metrics.json): each run's, largest first, with its totals and its bottleneck
    /// flags; and per day and per member, the tasks, those done and cancelled, premium
    /// requests, model and check hours.
    #[command(after_help = "\
examples:
  proofkin runs stats --profile boss
  proofkin runs stats --since 7d --profile boss
  proofkin runs stats --plan 12 --json --profile boss
A run without a ledger (from before ledgers were kept, or not a plan run) is left out and
counted, and a ledger that can't be read is skipped with a note. Each bottleneck flag (a
step placed over and over, many cancellations, a model that ran into the hour's cap, a
round that ran the whole suite where CI runs it, a long wait for a member or for slots, a
slow check, a docs-only step on the most expensive model) gives its evidence and the plan
change that would have helped. --json prints what the web UI's GET /api/runs/stats
answers, with the same field names.")]
    Stats {
        /// Only the runs that went on within this time, and of their tasks those placed in
        /// it: a number and a unit (m, h or d), like 7d. Default: all runs.
        #[arg(long, value_name = "DURATION", value_parser = proofkin::run_stats::parse_since)]
        since: Option<proofkin::run_stats::Since>,
        /// Only the runs of the plan with this ID (the number on its card in the web UI).
        #[arg(long, value_name = "N")]
        plan: Option<u64>,
        /// Print the stats as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Re-check every signature in a run, from its run.json alone; exits 1 if any fails.
    #[command(after_help = "\
Works on a run from someone else too: a run folder they copied
  proofkin runs verify --dir <folder>
or a run downloaded from the web UI (its patches aren't checked then)
  proofkin runs verify --file <run-id>.json")]
    Verify {
        /// Run id (in the profile's runs folder).
        #[arg(required_unless_present_any = ["dir", "file"])]
        id: Option<String>,
        /// A run folder (with run.json) from anywhere.
        #[arg(long, conflicts_with_all = ["id", "file"])]
        dir: Option<PathBuf>,
        /// A run's run.json file from anywhere, under any name.
        #[arg(long, conflicts_with = "id")]
        file: Option<PathBuf>,
        /// Profile whose runs folder holds the run (with a run id).
        #[arg(long = "profile", required_unless_present_any = ["dir", "file"])]
        profile: Option<String>,
    },
    /// Resume a run that stopped (a step failed, was cancelled or didn't run): a new run of
    /// its plan that reuses the steps that finished, with their signed results and work, and
    /// runs the others; the steps after any step done again run again too.
    #[command(after_help = "\
Each failed step runs again where the plan put it, unless you say otherwise:
  proofkin runs resume <run-id> --profile alice
  proofkin runs resume <run-id> --on review=@fast:app --profile alice
  proofkin runs resume <run-id> --model review=claude-opus-5.5 --effort review=high --profile alice
A step its timeout cut short goes on from the work its member kept, while that member is
connected and may take it. To ignore that work:
  proofkin runs resume <run-id> --start-over build --profile alice
Send a failed step's work back with what it found: the model steps whose work it built on
are done again first (each from its own work, told the failed step's result), then it runs
again:
  proofkin runs resume <run-id> --send-back review --note \"keep the API as it is\" --profile alice
The profile's agent must not be running (resume from its web UI then: Tasks › the run's
card › Resume…). Sign-offs for you (approve @me) are answered here: /approve N [note],
/reject N <why> or /changes N <what>.")]
    Resume {
        /// The run's id (see `proofkin runs list`).
        id: String,
        /// Send this failed step's work back with its result (repeatable).
        #[arg(long = "send-back", value_name = "STEP")]
        send_back: Vec<String>,
        /// Run this failed step again on another peer or folder (repeatable).
        #[arg(long = "on", value_name = "STEP=@peer:folder")]
        on: Vec<String>,
        /// Run this failed step again on another model (repeatable).
        #[arg(long = "model", value_name = "STEP=MODEL")]
        model: Vec<String>,
        /// Run this failed step again at another reasoning effort (repeatable).
        #[arg(long = "effort", value_name = "STEP=EFFORT")]
        effort: Vec<String>,
        /// Start this step over: it ignores its kept work, which its timeout cut short
        /// (repeatable).
        #[arg(long = "start-over", value_name = "STEP")]
        start_over: Vec<String>,
        /// What you add for the steps whose work is sent back.
        #[arg(long)]
        note: Option<String>,
        /// Seconds to wait for the profile's peers to connect.
        #[arg(long, default_value_t = 10)]
        wait: u64,
        /// How to reach peers: over the internet or direct IPs only.
        #[arg(long, value_enum, default_value_t = Network::Internet)]
        network: Network,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum PrCommand {
    /// Try a pull request's conflict update again, resuming its run if it stopped.
    Retry {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        /// Seconds to wait for peers if the run has to resume.
        #[arg(long, default_value_t = 10)]
        wait: u64,
        /// How to reach peers if the run has to resume.
        #[arg(long, value_enum, default_value_t = Network::Internet)]
        network: Network,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Hold a running pull request step's merge: the step keeps it ready, and the boss
    /// doesn't merge it until you release it (needs the profile's web UI running).
    Hold {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Release a pull request's merge hold: the boss merges it once ready, through the
    /// merge queue.
    Release {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ask the boss to try again a merge it left to you: it checks the pull request and
    /// merges it as it would have done itself (needs the profile's web UI running).
    Merge {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        /// The head commit you reviewed and want merged. Without it, or once the pull request
        /// has another head, the boss refuses and says its head now.
        #[arg(long)]
        head: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show what a running pull request step's pull request still needs approved, and by
    /// whom, as its card does (needs the profile's web UI running).
    Approvals {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

pub(super) async fn run_runs(command: RunsCommand) -> Result<()> {
    use proofkin::runs::{RunRecord, utc};
    match command {
        RunsCommand::Resume {
            id,
            send_back,
            on,
            model,
            effort,
            start_over,
            note,
            wait,
            network,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let ask = proofkin::resume::Ask::of_cli(&send_back, &on, &model, &effort, note)?;
            let ask = with_start_over(ask, start_over);
            resume_run(&profile, &id, &ask, Duration::from_secs(wait), network).await?;
        }
        RunsCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let runs = RunRecord::list(&profile.runs_dir())?;
            if runs.is_empty() {
                println!(
                    "profile '{}' has no evidence runs yet (run a plan)",
                    profile.name
                );
            }
            for run in runs {
                let plan = proofkin::runs::plan_label(run.plan, run.resumes_plan)
                    .map(|plan| format!("  {plan}"))
                    .unwrap_or_default();
                println!(
                    "  {}  {} UTC  {}  {}/{} claims proven, {}/{} steps done{plan}",
                    run.id,
                    utc(run.started_unix),
                    if run.passed { "PASS" } else { "FAIL" },
                    run.proven,
                    run.claims,
                    run.steps_done,
                    run.steps
                );
            }
        }
        RunsCommand::Show { id, profile } => {
            let profile = Profile::open(&profile.name)?;
            // A running run's ready pull requests waiting for their turn to merge.
            let places =
                proofkin::plan::merge_queue::places_for_run(&profile.merge_queue_path(), &id);
            // A running run's running steps, and how long their checks have run (#1109).
            let going = proofkin::ui::running_steps(&profile.runs_in_progress_dir(), &id);
            match RunRecord::load(&profile.runs_dir(), &id) {
                Ok(run) => print!("{}", run.render_markdown()),
                Err(error) if places.is_empty() && going.is_none() => return Err(error),
                Err(_) => println!("Run {id} is still running."),
            }
            if let Some(steps) = going.filter(|steps| !steps.is_empty()) {
                println!("\nRunning steps:");
                for (step, peer, progress) in steps {
                    let line = progress_line(&progress, now_ms());
                    println!("- step {step} on {peer}: {line}");
                }
            }
            if !places.is_empty() {
                println!("\nMerge queue:");
                for (step, place) in places {
                    println!("- step {step}: {place}");
                }
            }
        }
        RunsCommand::Stats {
            since,
            plan,
            json,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let filter = proofkin::run_stats::Filter { since, plan };
            let stats = proofkin::run_stats::gather(&profile.runs_dir(), &filter);
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                print!("{}", proofkin::run_stats::render(&stats));
            }
        }
        RunsCommand::Verify {
            id,
            dir,
            file,
            profile,
        } => {
            // A single file has no patches next to it: only signatures and outputs count.
            let (path, dir) = match (file, dir, id, profile) {
                (Some(file), _, _, _) => (file, None),
                (None, Some(dir), _, _) => (dir.join("run.json"), Some(dir)),
                (None, None, Some(id), Some(profile)) => {
                    let dir = Profile::open(&profile)?.runs_dir().join(id);
                    (dir.join("run.json"), Some(dir))
                }
                _ => unreachable!("clap requires a run id with --profile, --dir or --file"),
            };
            let run: RunRecord = serde_json::from_str(
                &std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))?,
            )
            .with_context(|| format!("parsing {}", path.display()))?;
            let mut failed = false;
            let (run, checks) = run.reverified(dir.as_deref());
            for (step, result) in &checks {
                match result {
                    Ok(text) => println!("  ok      {step}: {text}"),
                    Err(e) => {
                        failed = true;
                        println!("  FAILED  {step}: {e:#}");
                    }
                }
            }
            println!("run {}: {}", run.id, run.verdict_line());
            if failed {
                bail!("some evidence doesn't verify");
            }
            println!("all {} signed records verify", checks.len());
            println!(
                "requested by {} ({}); signed by (check these keys are the people you expect):",
                run.boss, run.boss_id
            );
            let signers = run.signers();
            if signers.is_empty() {
                println!("  nobody: no step has signed evidence");
            }
            for (name, id) in signers {
                println!("  {name:<12} {id}");
            }
        }
    }
    Ok(())
}

pub(super) async fn run_pr(command: PrCommand) -> Result<()> {
    use proofkin::pulls::retry::{Requested, request};
    use proofkin::{resume, runs::RunRecord};
    let (pr, wait, network, profile) = match command {
        PrCommand::Retry {
            pr,
            wait,
            network,
            profile,
        } => (pr, wait, network, profile),
        PrCommand::Hold { pr, profile } => return hold_pull(&pr, &profile.name, false).await,
        PrCommand::Release { pr, profile } => return hold_pull(&pr, &profile.name, true).await,
        PrCommand::Merge { pr, head, profile } => {
            return merge_pull(&pr, head.as_deref(), &profile.name).await;
        }
        PrCommand::Approvals { pr, profile } => return pull_approvals(&pr, &profile.name).await,
    };
    let profile = Profile::open(&profile.name)?;
    match request(&profile, &pr)? {
        Requested::Live(pull) => println!(
            "Asked the pull request step for #{} to try again.",
            pull.number
        ),
        Requested::Stopped { run, pull } => {
            // The running web UI can't see which shell asks it.
            let stopped = RunRecord::load(&profile.runs_dir(), &run)?;
            resume::check_shell(&profile, &stopped)?;
            if let Some(message) =
                proofkin::ui::retry_pull_in_running_ui(&profile, &pull.url).await?
            {
                println!("{message}");
            } else {
                resume_run(
                    &profile,
                    &run,
                    &resume::Ask::default(),
                    Duration::from_secs(wait),
                    network,
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// `proofkin pr hold|release`: holds (or releases) a running pull request step's merge
/// through the profile's running web UI, where its plan runs (#1125).
async fn hold_pull(pr: &str, profile: &str, release: bool) -> Result<()> {
    let profile = Profile::open(profile)?;
    match proofkin::ui::hold_pull_in_running_ui(&profile, pr, release).await? {
        Some(message) => println!("{message}"),
        None => bail!(
            "no web UI of '{}' is running: start its agent with --ui, where its plans run, to \
             hold or release a merge",
            profile.name
        ),
    }
    Ok(())
}

/// `proofkin pr merge`: asks the boss to try again a merge it left to its owner, of head `head`
/// (#2623), through the profile's running web UI, where its plan runs (#1132).
async fn merge_pull(pr: &str, head: Option<&str>, profile: &str) -> Result<()> {
    let profile = Profile::open(profile)?;
    match proofkin::ui::merge_pull_in_running_ui(&profile, pr, head).await? {
        Some(message) => println!("{message}"),
        None => bail!(
            "no web UI of '{}' is running: start its agent with --ui, where its plans run, to \
             ask the boss to try a merge again",
            profile.name
        ),
    }
    Ok(())
}

/// `proofkin pr approvals`: what a running pull request step's pull request still needs
/// approved, and by whom, from the profile's running web UI, where its plan runs (#1126).
async fn pull_approvals(pr: &str, profile: &str) -> Result<()> {
    let profile = Profile::open(profile)?;
    match proofkin::ui::approvals_in_running_ui(&profile, pr).await? {
        Some(message) => println!("{message}"),
        None => bail!(
            "no web UI of '{}' is running: start its agent with --ui, where its plans run, to \
             show a pull request's approvals",
            profile.name
        ),
    }
    Ok(())
}

/// `proofkin runs resume`: run `id` of `profile` resumed as `ask` asks (see
/// [`proofkin::resume`]) by an agent of the profile, with the peers connected within `wait`
/// over `network`. The sign-offs it asks of you are answered on this terminal.
async fn resume_run(
    profile: &Profile,
    id: &str,
    ask: &proofkin::resume::Ask,
    wait: Duration,
    network: Network,
) -> Result<()> {
    use proofkin::resume;
    // What can't be resumed as asked is refused before any peer is dialed.
    if let Some(why) = resume::still_going(&profile.runs_in_progress_dir(), id) {
        bail!("{why}");
    }
    let boss = profile.identity()?.public().to_string();
    let resumed = resume::prepare_profile(profile, id, &boss, ask)?;
    resume::check_shell(profile, &resumed.earlier)?;
    let (agent, _instance) = resume::connect(profile, wait, network).await?;
    let ready = match resume::start(&agent, profile, id, ask) {
        Ok(ready) => ready,
        Err(e) => {
            agent.shutdown().await;
            return Err(e);
        }
    };
    // Nothing on this terminal could release the holds it carries over (#2454).
    if let Some(held) = ready.carried.needs_web_ui() {
        agent.shutdown().await;
        bail!(
            "run {id} was not resumed: it would hold {held}, which only the web UI releases. \
             Resume it there (Runs, Resume…): its cards release them"
        );
    }
    let resumed = &ready.resumed;
    let listed = |steps: &[String]| match steps {
        [] => "none".to_owned(),
        steps => steps.join(", "),
    };
    println!(
        "resuming run {id}: reusing {}; running {}",
        listed(&resumed.reused),
        listed(&resumed.runs)
    );
    for (step, place) in &resumed.moved {
        println!("  step {step} runs on {place}");
    }
    for (step, given) in &resumed.models {
        if let Some(model) = &given.model {
            println!("  step {step} runs with model={model}");
        }
        if let Some(effort) = &given.effort {
            println!("  step {step} runs with effort={effort}");
        }
    }
    for (step, rework) in &resumed.redo {
        let found: Vec<String> = rework.found.iter().map(|f| f.step.clone()).collect();
        println!(
            "  step {step} is done again first, told what step {} found",
            found.join(" and ")
        );
    }
    for line in kept_work_lines(&resumed.runs, &ready.retries.now()) {
        println!("  {line}");
    }
    let answering = tokio::spawn(answer_signoffs(agent.clone()));
    let cancellation = RunCancellation::default();
    let run = ready.run_cancellable(&agent, cancellation.clone(), print_step);
    tokio::pin!(run);
    let run = tokio::select! {
        run = &mut run => run,
        interrupted = tokio::signal::ctrl_c() => {
            interrupted?;
            cancellation.request(agent.name());
            run.await
        }
    };
    answering.abort();
    let run = match run {
        Ok(run) => run,
        Err(e) => {
            agent.shutdown().await;
            bail!("run {id} was not resumed: {e:#}");
        }
    };
    println!(
        "=== run {} (resumes run {id}) finished: {} ===",
        run.id,
        run.verdict_line()
    );
    for claim in run.claim_results() {
        println!(
            "  {} {}: {}",
            claim.verdict.label(),
            claim.claim.id,
            claim.claim.text
        );
    }
    proofkin::tracker::close_what_ended(profile, &run).await;
    agent.shutdown().await;
    Ok(())
}

/// `ask`, whose `steps`, one for each `--start-over`, ignore their kept work (#4837).
fn with_start_over(ask: proofkin::resume::Ask, steps: Vec<String>) -> proofkin::resume::Ask {
    proofkin::resume::Ask {
        start_over: steps,
        ..ask
    }
}

/// What `proofkin runs resume` says of each of the steps `runs` with kept work, as the resume
/// decided it in `retries` (#4837): what it goes on from, or why it starts over. The step isn't
/// sent yet, so each says on what that depends: its card and result say what came of it.
fn kept_work_lines(runs: &[String], retries: &proofkin::plan::Retries) -> Vec<String> {
    use proofkin::plan::How;
    let said = |step: &String| {
        let work = retries.goes_on.get(step)?;
        let (kept, member) = (work.kept(), &work.member);
        let why = work.reason.as_ref().map(|why| format!(": {why}"));
        let why = why.unwrap_or_default();
        let said = match work.how {
            How::Member => format!("Goes on from {kept} if {member} takes it"),
            How::Patch => format!(
                "Goes on from {kept}, handed on as a patch, if that applies where it runs. If \
                 not, it starts over"
            ),
            How::Over if work.unless_back => format!(
                "Goes on from {kept} if {member} is back in time. If not, it starts over{why}"
            ),
            How::Over => format!("Starts over{why}"),
        };
        Some(format!("step {step}: {said}"))
    };
    runs.iter().filter_map(said).collect()
}

/// A read waiting for a line must not hold up the exit after Ctrl+C.
pub(super) fn terminal_lines() -> tokio::sync::mpsc::UnboundedReceiver<std::io::Result<String>> {
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let failed = line.is_err();
            if tx.send(line).is_err() || failed {
                break;
            }
        }
    });
    lines
}

/// Shows on this terminal each sign-off asked of `agent`'s user while a run goes (`proofkin
/// runs resume`), and answers it as typed: `/approve N [note]`, `/reject N <why>` or
/// `/changes N <what>`.
async fn answer_signoffs(agent: Agent) {
    let mut lines = terminal_lines();
    let mut shown = std::collections::HashSet::new();
    let mut open = true;
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                for a in agent.approvals() {
                    if shown.insert(a.id) {
                        println!(
                            "=== sign-off #{} from {}: {} ===\n{}\n=== /approve {} [note]{} or /reject {} <why> ===",
                            a.id,
                            a.from,
                            a.title,
                            a.text,
                            a.id,
                            if a.changes {
                                format!(", /changes {} <what to change>", a.id)
                            } else {
                                String::new()
                            },
                            a.id
                        );
                    }
                }
            }
            line = lines.recv(), if open => match line {
                Some(Ok(line)) => answer_signoff(&agent, &line).await,
                Some(Err(e)) => {
                    eprintln!("could not read the terminal: {e}");
                    open = false;
                }
                None => open = false,
            },
        }
    }
}

/// Answers a sign-off as `line` says (see [`answer_signoffs`]).
async fn answer_signoff(agent: &Agent, line: &str) {
    use proofkin::agent::Answer;
    let line = line.trim();
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let answer = match command {
        "" => return,
        "/approve" => Answer::Approve,
        "/reject" => Answer::Reject,
        "/changes" => Answer::Changes,
        _ => {
            eprintln!(
                "answer a sign-off with /approve N [note], /reject N <why> or /changes N <what>"
            );
            return;
        }
    };
    let (n, note) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    match n.parse::<u64>() {
        Err(_) => eprintln!("usage: {command} <n> [note]"),
        Ok(_) if answer == Answer::Reject && note.trim().is_empty() => {
            eprintln!("say why: /reject {n} <why>")
        }
        Ok(_) if answer == Answer::Changes && note.trim().is_empty() => {
            eprintln!("say what to change: /changes {n} <what>")
        }
        Ok(id) => match agent.answer(id, answer, note).await {
            Ok(()) => match answer {
                Answer::Approve => println!("approved request {id}"),
                Answer::Reject => println!("rejected request {id}"),
                Answer::Changes => println!(
                    "asked for changes on request {id}: the work is done again, then you are asked again"
                ),
            },
            Err(e) => eprintln!("{e:#}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_verify_takes_a_folder_alone_or_an_id_with_a_profile() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["proofkin"], args].concat()).is_ok();
        assert!(parse(&["runs", "verify", "--dir", "some/run"]));
        assert!(parse(&[
            "runs",
            "verify",
            "20261115-1",
            "--profile",
            "boss"
        ]));
        assert!(!parse(&["runs", "verify", "20261115-1"]));
        assert!(!parse(&["runs", "verify"]));
    }

    /// Issue #4837: `--start-over` takes one step each time, all of which the resume gets, and
    /// one that isn't a step it runs again is refused by name before any peer is dialed.
    #[test]
    fn runs_resume_start_over_names_one_step_each_time_and_refuses_an_unknown_one() {
        use proofkin::plan::{Plan, StepState};
        use proofkin::resume::{Ask, prepare_profile};

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let text = "build @w:app Build it\ntest @w:app Test it";
        let failed = StepState::failed(Some("w".into()), "it broke".into());
        let states = ["build", "test"].map(|step| (step.to_owned(), failed.clone()));
        let plan = Plan::parse(text).unwrap();
        let mut run =
            proofkin::runs::RunRecord::new("boss", "boss-id", text, &plan, &states.into(), 0);
        run.id = "run-1".into();
        run.save(&profile.runs_dir()).unwrap();

        let ask = |flags: &[&str]| {
            let args = ["proofkin", "runs", "resume", "run-1", "--profile", "boss"];
            let cli = Cli::try_parse_from([&args, flags].concat()).unwrap();
            let Some(Command::Runs(RunsCommand::Resume { start_over, .. })) = cli.command else {
                panic!("not runs resume");
            };
            with_start_over(Ask::default(), start_over)
        };
        let prepare = |ask: &Ask| prepare_profile(&profile, "run-1", "boss-id", ask).map(|_| ());
        let once = ask(&["--start-over", "build"]);
        assert_eq!(once.start_over, ["build"]);
        prepare(&once).unwrap();
        let twice = ask(&["--start-over", "build", "--start-over", "test"]);
        assert_eq!(twice.start_over, ["build", "test"]);
        prepare(&twice).unwrap();
        let unknown = ask(&["--start-over", "build", "--start-over", "biuld"]);
        assert_eq!(
            format!("{:#}", prepare(&unknown).unwrap_err()),
            "step biuld can't start over: it isn't a step this resume of run run-1 runs again"
        );
    }

    /// Issue #4837: a resume says for each step with kept work, in plan order, what it goes on
    /// from or why it starts over, and nothing for a step without.
    #[test]
    fn runs_resume_says_what_each_step_with_kept_work_goes_on_from() {
        use proofkin::plan::{GoesOn, How, Retries};

        let work = |edits, how, reason: Option<&str>| GoesOn {
            edits,
            member: "belton-devbox".into(),
            how,
            reason: reason.map(Into::into),
            unless_back: false,
            elsewhere: false,
        };
        let away = GoesOn {
            unless_back: true,
            ..work(5, How::Over, Some("belton-devbox isn't connected"))
        };
        let retries = Retries {
            goes_on: [
                ("build", work(87, How::Member, None)),
                ("docs", work(1, How::Member, None)),
                ("api", work(87, How::Patch, None)),
                ("test", work(5, How::Over, Some("its owner asked for it"))),
                ("ship", away),
            ]
            .map(|(step, work)| (step.to_owned(), work))
            .into(),
            ..Retries::default()
        };
        let runs = ["test", "build", "lint", "docs", "api", "ship"].map(str::to_owned);
        assert_eq!(
            kept_work_lines(&runs, &retries),
            [
                "step test: Starts over: its owner asked for it",
                "step build: Goes on from 87 edits kept on belton-devbox if belton-devbox takes it",
                "step docs: Goes on from 1 edit kept on belton-devbox if belton-devbox takes it",
                "step api: Goes on from 87 edits kept on belton-devbox, handed on as a patch, if \
                 that applies where it runs. If not, it starts over",
                "step ship: Goes on from 5 edits kept on belton-devbox if belton-devbox is back in \
                 time. If not, it starts over: belton-devbox isn't connected",
            ]
        );
        assert!(kept_work_lines(&runs, &Retries::default()).is_empty());
    }
}
