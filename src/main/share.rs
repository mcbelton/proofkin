use super::*;

#[derive(Subcommand)]
pub(super) enum ShareCommand {
    /// Share a folder with peers (grant it per peer with `peers allow --share`).
    #[command(after_help = "\
examples:
  proofkin share add myrepo D:\\src\\myrepo --access workspace-write --profile alice
  proofkin share add app D:\\src\\app --access full --worktrees --check test=\"cargo test\" --check lint=\"cargo clippy -- -D warnings\"
  proofkin peers allow <bob-ticket> --profile alice --delegate --access workspace-write --share data,myrepo
Every profile also shares its own data folder (.proofkin-data) as 'data' (read-only); peers'
tasks run there unless they name another folder shared with them.
Checks are commands you define; a peer's task can ask your agent to run them after the
model (verify=test in a plan) as signed evidence. They run your folder's code with your
rights, so only peers with full access may request them.")]
    Add {
        /// Name peers use for the folder (e.g. `/delegate copilot@alice:myrepo ...`).
        name: String,
        /// Existing folder to share.
        path: PathBuf,
        /// Most any peer's task may do in this folder.
        #[arg(long, value_enum, default_value_t = Access::ReadOnly)]
        access: Access,
        /// A check peers' tasks may ask for: NAME=COMMAND (repeatable).
        #[arg(long = "check", value_name = "NAME=COMMAND")]
        checks: Vec<String>,
        /// Run each editing task in its own git worktree and branch, and commit its work
        /// (the folder must be a git repository).
        #[arg(long)]
        worktrees: bool,
        /// Editing tasks allowed at once (1 or more, or `any`; default for new folders: any).
        #[arg(long, value_name = "N|any")]
        tasks: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the folders a profile shares.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set how many editing tasks can run at once in a shared folder.
    Tasks {
        /// The shared folder.
        name: String,
        /// A whole number of 1 or more, or `any` for no folder limit.
        #[arg(value_name = "N|any")]
        tasks: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set (or clear) a folder's team plan: what this agent's team does with team steps
    /// peers hand the folder (`name team @you:folder ...` in their plans), or have this
    /// agent's model write the team plan for each one.
    #[command(after_help = "\
A team plan is plan text where {task} is the task handed down, e.g. team.plan:
  claim: T-1 {task} works
  dev #devs:app verify=test attempts=3 claims=T-1 {task}
  review after dev #qa:app apply=dev verify=test claims=T-1 Review this change: {task}
It runs on this agent's own peers, digital workers and squads, under its allowlist;
each of its steps is reported to whoever handed the work down, and the result carries
every step's signed evidence. At most 20 steps.
With --model, this agent's model writes the team plan for each team step instead, from
the task and the peers, squads and skills it may use, reading the folder but changing
nothing; it runs only if it checks out. With --approve too, you approve each plan before
it runs (web UI: Approvals).
examples:
  proofkin share team app team.plan --profile alice
  proofkin share team app --model --approve --profile alice")]
    Team {
        /// The shared folder.
        name: String,
        /// The team plan file (plan text with {task}).
        file: Option<PathBuf>,
        /// This agent's model writes the team plan for each team step.
        #[arg(long, conflicts_with_all = ["file", "clear"])]
        model: bool,
        /// You approve each team plan its model writes before it runs.
        #[arg(long, requires = "model")]
        approve: bool,
        /// Remove the folder's team plan, or stop its model writing them.
        #[arg(long, conflicts_with = "file")]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Let peers with edit access end their plans with a pull request step in a linked
    /// repository's folder (`ship after work pr @you:folder Title`), or stop letting them.
    #[command(after_help = "\
Your agent then pushes the branch their earlier steps committed to and opens the pull
request with your GitHub account, closing the issues the work is for and carrying its
signed proof, and follows it until it is merged or closed. It opens only work it did for
the peer that asks, as it was done. Branch protection still decides what merging needs.
With --approve, it opens each one only once you approve it (web UI: Approvals).
Each round it runs on an open pull request (review comments, conflicts, a failed CI check)
runs the checks the signed work ran. --checks names more of the folder's checks every such
round runs too, as the repository's CI does (--checks \"\" clears them); without them, a CI
fix also runs the folder's check named like the failed CI check, if there is one.
Review rounds act on comments from GitHub's Copilot code review, your account, the account
of the person whose plan asked, and the reviewers the step asked. --review-from names more
GitHub accounts, or Azure DevOps user names on Azure Repos, whose comments they act on
(--review-from \"\" clears them); threads with anyone else's comments wait on the step's card
for a person.
The boss merges a pull request once CI ran on its head. In a repository without a CI
workflow, a step waits for you after 30 minutes; `proofkin repo add-ci <folder>` opens a
pull request that adds one. With --merge-without-ci, your agent instead runs the folder's
pull request checks on the head merged with its base, attaches their signed record to the
pull request, and the boss merges on them once they pass (left out, it is off).
examples:
  proofkin share pull-requests app --profile alice
  proofkin share pull-requests app --approve --profile alice
  proofkin share pull-requests app --checks fmt,clippy,claims --profile alice
  proofkin share pull-requests app --review-from carol,dave --profile alice
  proofkin share pull-requests app --merge-without-ci --profile alice")]
    PullRequests {
        /// The shared folder (a repository linked with `repo link`).
        name: String,
        /// Stop taking pull request steps.
        #[arg(long)]
        off: bool,
        /// You approve each pull request before it is opened.
        #[arg(long, conflicts_with = "off")]
        approve: bool,
        /// The folder's checks every pull request round runs, comma-separated ("" clears
        /// them; left out, they stay as they are).
        #[arg(long, value_name = "NAMES", conflicts_with = "off")]
        checks: Option<String>,
        /// More GitHub accounts whose review comments its rounds act on, comma-separated
        /// ("" clears them; left out, they stay as they are).
        #[arg(long, value_name = "LOGINS", conflicts_with = "off")]
        review_from: Option<String>,
        /// In a repository without a CI workflow, the boss merges on the folder's pull
        /// request checks your agent ran on the head merged with its base, once they pass.
        #[arg(long, conflicts_with = "off")]
        merge_without_ci: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Name the folder's checks its pull requests' CI also runs, so the boss may leave them
    /// to that CI (see `proofkin plan checks`); add the checks its files propose; or try its
    /// checks once.
    #[command(after_help = "\
--ci: a step whose work goes to a pull request of this folder then runs those checks on the
worker, or leaves them to the pull request's CI, as the boss's plan says (`checks:
local|ci|auto`, or `proofkin plan checks`). A check left to CI shows in the step's
evidence as left to the pull request's CI, not as passed: the pull request's CI is its
gate. A CI fix round runs the folder's other checks, and just the tests CI's log names
as failing, not those checks whole. Peers see the setting with the folder's checks.
--ci \"\" clears it. The folder must take pull request steps (share pull-requests).
--detect proposes checks from the folder's files, as `repo link --detect-checks` does: it
prints each with where it came from and asks whether to keep it, edit it or drop it
(without a terminal, and without --yes, it only prints them). With --detect, --try runs
the ones you keep once on the default branch, in a clean checkout, and leaves out each
that fails unless you keep it anyway. Without --detect, --try runs the folder's checks
once that way and changes nothing.
examples:
  proofkin share checks app --ci claims,test --profile alice
  proofkin share checks app --ci \"\" --profile alice
  proofkin share checks app --detect --try --profile alice
  proofkin share checks app --try --profile alice")]
    Checks {
        /// The shared folder.
        name: String,
        /// The folder's checks its pull requests' CI also runs, comma-separated ("" clears
        /// them).
        #[arg(long, value_name = "NAMES", required_unless_present_any = ["detect", "try_checks"])]
        ci: Option<String>,
        /// Propose checks from the folder's files and ask which to keep.
        #[arg(long)]
        detect: bool,
        /// Run checks once on the default branch: those you keep with --detect before adding
        /// them, else the folder's checks.
        #[arg(long = "try")]
        try_checks: bool,
        /// Keep every proposed check without asking (with --try, but for those that fail).
        #[arg(long, requires = "detect")]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Review a repository's pull requests for peers that ask (their plans' pull request
    /// steps), with your GitHub account, and approve them if you allow it; or stop. Off
    /// until you turn it on.
    #[command(after_help = "\
REPO is a shared folder linked to the repository (repo link): its reviews look at the
pull request's head in a worktree of the folder and may run the folder's checks there.
Or it is owner/repo: its reviews read the diff through your GitHub account.
Only the peers --for names are told you review it, with your GitHub login (never a token).
A review is posted from your account: a comment per finding on its line, as a review that
comments or requests changes. It approves only with --approve:
  off   never approves (the default)
  ask   each approval request waits in your Approvals until you approve or decline it
  auto  approves only when every condition holds on the exact head asked about: the
        requester is allowed and GitHub reports that head; the required checks passed,
        with at least one check run; no review thread that counts is unresolved; its own
        review of that head found nothing blocking; no never-approve path is touched and
        the change is within --max-lines (default 1000); --per-hour isn't reached
        (default 10); and the Proofkin evidence the request carries verifies. Its review
        starts \"Automated approval by Proofkin for <your login>: its conditions held\",
        names the conditions and links the evidence. With --comment-only it posts that as
        a comment, never an approval, so it counts toward no required review.
Never-approve paths are always .github/**, CODEOWNERS, **/CODEOWNERS and Proofkin's policy
files; --never-approve adds more (comma-separated globs). Some organizations forbid
automated approvals: check yours before you turn on auto. `proofkin share approve-auto
forbidden` refuses auto for this profile, as an enterprise can for every profile.
A peer whose GitHub login you set (peers github) is that person's agent: turning auto on
for it needs --confirm-person <login>, since approvals of that person's changes with your
account can meet a two-person review rule though no person read the change.
--engine says what reviews:
  skill:code-review   this agent's model with the code-review skill (the default)
  skill:<name>        this agent's model with another of its skills
  agent:<role>        this agent's model working as one of its agent roles
  copilot-review      GitHub's Copilot code review, requested with your account
--model names the model (default: the profile's). off stops reviewing for the peers named.
With on, a running agent asks each peer --for names whether it can use these reviews, for a
few seconds at most, and the command prints what it says, with the step that is missing.
examples:
  proofkin share reviews app on --for boss --profile alice
  proofkin share reviews acme/app on --for boss,carol --engine agent:security --model claude-opus-5.5 --profile alice
  proofkin share reviews app on --for boss --approve auto --never-approve 'migrations/**' --max-lines 400 --profile alice
  proofkin share reviews app on --for carol --approve auto --comment-only --confirm-person octocat --profile alice
  proofkin share reviews app off --for carol --profile alice")]
    Reviews {
        /// A shared folder linked to the repository, or owner/repo.
        repo: String,
        /// on or off.
        #[arg(value_parser = ["on", "off"])]
        state: String,
        /// The peers it reviews for, comma-separated.
        #[arg(
            long = "for",
            value_name = "PEERS",
            value_delimiter = ',',
            required = true
        )]
        requesters: Vec<String>,
        /// What reviews: skill:code-review, skill:<name>, agent:<role> or copilot-review.
        #[arg(long, value_name = "ENGINE")]
        engine: Option<String>,
        /// The model that reviews (default: the profile's).
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
        /// Whether it approves their pull requests: off, ask or auto (default: as it was,
        /// off at first).
        #[arg(long, value_parser = ["off", "ask", "auto"])]
        approve: Option<String>,
        /// Paths it never approves automatically, comma-separated globs, added to the
        /// defaults.
        #[arg(long, value_name = "GLOBS", value_delimiter = ',')]
        never_approve: Vec<String>,
        /// The most changed lines it approves automatically (default 1000).
        #[arg(long, value_name = "N")]
        max_lines: Option<u32>,
        /// The most pull requests it approves automatically per hour (default 10).
        #[arg(long, value_name = "N")]
        per_hour: Option<u32>,
        /// With --approve auto: post its automatic decisions as a comment review, never an
        /// approval, so that they count toward no required review.
        #[arg(long)]
        comment_only: bool,
        /// Confirms approving automatically for another person's agent: that person's
        /// GitHub login (comma-separated for several).
        #[arg(long, value_name = "LOGINS", value_delimiter = ',')]
        confirm_person: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Allow or forbid this profile's automatic approvals (share reviews --approve auto), or
    /// show whether they are allowed.
    #[command(after_help = "\
forbidden refuses --approve auto, here and in the web UI and its API, and turns every
`auto` into `ask`: each request then waits in your Approvals. A running agent does that
with a notice in its feed; otherwise this command does and prints it. allowed (the
default) lets you choose auto again, and changes no setting back.
An enterprise forbids them for every profile on a machine with the environment variable
PROOFKIN_APPROVE_AUTO=forbidden, or a managed settings file holding
{\"approve_auto\": \"forbidden\"}: the one PROOFKIN_MANAGED_SETTINGS names, or
%ProgramData%\\Proofkin\\managed-settings.json on Windows,
/Library/Application Support/Proofkin/managed-settings.json on macOS and
/etc/proofkin/managed-settings.json elsewhere. A digital worker follows its owner's
profile too. Any of them that forbids it wins, and one that can't be read forbids it.
examples:
  proofkin share approve-auto --profile alice
  proofkin share approve-auto forbidden --profile alice")]
    ApproveAuto {
        /// allowed or forbidden (leave it out to show the setting).
        #[arg(value_parser = ["allowed", "forbidden"])]
        state: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop sharing a folder.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

fn share_tasks_text(limit: Option<std::num::NonZeroU32>) -> String {
    let tasks = limit.map_or_else(|| "any".to_owned(), |n| n.to_string());
    format!("editing tasks at once: {tasks}")
}

/// Details after the path of a share listing.
pub(super) fn share_extras(share: &proofkin::shares::Share) -> String {
    let mut extras = String::new();
    if share.name != proofkin::shares::DATA_SHARE {
        extras += "; ";
        extras += &share_tasks_text(share.task_limit);
    }
    if !share.checks.is_empty() {
        extras += &format!(
            "; checks: {}",
            share
                .checks
                .iter()
                .map(|(name, cmd)| format!("{name} ({cmd})"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if share.worktrees {
        extras += "; a git worktree per editing task";
    }
    if share.pull_requests {
        extras += if share.pull_request_approval {
            "; takes pull request steps, each once you approve it"
        } else {
            "; takes pull request steps"
        };
        if !share.pull_request_checks.is_empty() {
            extras += &format!(
                "; pull request rounds also run: {}",
                share.pull_request_checks.join(", ")
            );
        }
        if !share.ci_checks.is_empty() {
            extras += &format!(
                "; its pull requests' CI also runs: {}",
                share.ci_checks.join(", ")
            );
        }
        if !share.review_from.is_empty() {
            extras += &format!(
                "; review rounds also act on comments from: {}",
                share.review_from.join(", ")
            );
        }
    }
    if !share.mcp.is_empty() {
        extras += &format!(
            "; MCP servers: {}",
            share.mcp.keys().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    if let Some(plan) = &share.team {
        let steps = proofkin::plan::Plan::parse(plan).map_or(0, |p| p.steps.len());
        extras += &format!(
            "; team plan ({steps} step{}) for team steps",
            if steps == 1 { "" } else { "s" }
        );
    } else if share.team_model {
        extras += if share.team_approval {
            "; team plans written by its model for team steps (you approve each)"
        } else {
            "; team plans written by its model for team steps"
        };
    }
    extras
}

/// Says what a change of `profile`'s shared folders came to on its digital workers: here, and
/// in its agent's feed.
pub(super) fn print_followed(profile: &Profile, followed: &proofkin::workers::follow::Followed) {
    for note in followed.notes() {
        if note.warn {
            eprintln!("{}", note.text);
        } else {
            println!("{}", note.text);
        }
    }
    if let Err(e) = followed.tell(profile) {
        eprintln!("could not have your agent say it in its feed: {e:#}");
    }
}

/// Has the running workers that lost a folder `profile` stopped sharing use what it may still do
/// on them, and says which have to be restarted for that.
pub(super) async fn print_restarts(
    profile: &Profile,
    followed: &proofkin::workers::follow::Followed,
) {
    let names = followed.changed.iter().map(|c| c.worker.as_str()).collect();
    for note in proofkin::workers::restart_notes(profile, &names).await {
        println!("{note}");
    }
}

pub(super) async fn run_share(command: ShareCommand) -> Result<()> {
    use proofkin::shares::{parse_checks, parse_task_limit};
    use proofkin::workers::follow;
    match command {
        ShareCommand::Add {
            name,
            path,
            access,
            checks,
            worktrees,
            tasks,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let checks = parse_checks(&checks)?;
            let tasks = tasks.as_deref().map(parse_task_limit).transpose()?;
            let (_, shares, followed) = follow::update_shares(&profile, |shares| {
                shares.add_with(&name, &path, access, checks, worktrees)?;
                if let Some(limit) = tasks {
                    shares.set_task_limit(&name, limit)?;
                }
                Ok(())
            })?;
            let share = shares.get(&name).expect("just added the share");
            println!(
                "profile '{}': sharing {} as '{name}' (at most {access}){}. Grant it to a peer with: proofkin peers allow <peer> --profile {} --delegate --share data,{name}",
                profile.name,
                share.path.display(),
                share_extras(share),
                profile.name
            );
            print_followed(&profile, &followed);
            hint_detected_checks(&profile, &name)?;
        }
        ShareCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            for share in profile.shares()?.shares {
                println!(
                    "  {:<12} at most {:<16} {}{}",
                    share.name,
                    share.max_access.to_string(),
                    share.path.display(),
                    share_extras(&share)
                );
            }
        }
        ShareCommand::Tasks {
            name,
            tasks,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let limit = parse_task_limit(&tasks)?;
            let (_, _, followed) =
                follow::update_shares(&profile, |shares| shares.set_task_limit(&name, limit))?;
            println!(
                "profile '{}': '{name}' {}",
                profile.name,
                share_tasks_text(limit)
            );
            print_followed(&profile, &followed);
        }
        ShareCommand::Team {
            name,
            file,
            model,
            approve,
            clear,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let data = profile.data_folder();
            if model {
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    shares.set_team_model(&name, approve)
                })?;
                println!(
                    "profile '{}': '{name}' takes team steps; its model writes the team plan for each one{}; peers hand them over with: name team @{}:{name} what to do",
                    profile.name,
                    if approve {
                        ", and you approve each plan before it runs"
                    } else {
                        ""
                    },
                    profile.name
                );
                return Ok(());
            }
            let plan = match (file, clear) {
                (Some(file), _) => Some(
                    std::fs::read_to_string(&file)
                        .with_context(|| format!("reading {}", file.display()))?,
                ),
                (None, true) => None,
                (None, false) => bail!(
                    "give the team plan file, --model to have its model write each one, or --clear to remove it"
                ),
            };
            let steps = plan
                .as_deref()
                .map(proofkin::team::validate_template)
                .transpose()?
                .map(|p| p.steps.len());
            proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                shares.set_team(&name, plan)
            })?;
            match steps {
                Some(n) => println!(
                    "profile '{}': '{name}' takes team steps with a team plan of {n} step{}; peers hand them over with: name team @{}:{name} what to do",
                    profile.name,
                    if n == 1 { "" } else { "s" },
                    profile.name
                ),
                None => println!(
                    "profile '{}': '{name}' has no team plan any more",
                    profile.name
                ),
            }
        }
        ShareCommand::PullRequests {
            name,
            off,
            approve,
            checks,
            review_from,
            merge_without_ci,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            if !off {
                proofkin::github::RepoStore::load(&profile.repos_path())?
                    .get(&name)
                    .with_context(|| {
                        format!(
                            "pull requests need a GitHub repository linked as '{name}' (repo link)"
                        )
                    })?;
            }
            let data = profile.data_folder();
            let ((round_checks, review_logins), _) =
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    shares.set_pull_requests(&name, !off, approve)?;
                    if !off {
                        shares.set_merge_without_ci(&name, merge_without_ci)?;
                    }
                    if let Some(checks) = &checks {
                        let names: Vec<String> = checks.split(',').map(str::to_owned).collect();
                        shares.set_pull_request_checks(&name, &names)?;
                    }
                    if let Some(logins) = &review_from {
                        let logins: Vec<String> = logins
                            .split(',')
                            .map(str::trim)
                            .filter(|login| !login.is_empty())
                            .map(str::to_owned)
                            .collect();
                        shares.set_review_from(&name, &logins)?;
                    }
                    Ok(shares
                        .get(&name)
                        .map(|s| (s.pull_request_checks.clone(), s.review_from.clone()))
                        .unwrap_or_default())
                })?;
            if off {
                println!(
                    "profile '{}': '{name}' no longer takes pull request steps",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': '{name}' takes pull request steps from peers with edit access{}; they end a plan with: ship after <steps> pr @{}:{name} <title>",
                    profile.name,
                    if approve {
                        ", each opened once you approve it (web UI: Approvals)"
                    } else {
                        ""
                    },
                    profile.name
                );
                if round_checks.is_empty() {
                    println!("pull request rounds run the checks the signed work ran");
                } else {
                    println!(
                        "pull request rounds run the checks the signed work ran and: {}",
                        round_checks.join(", ")
                    );
                }
                if review_logins.is_empty() {
                    println!(
                        "review rounds act on comments from Copilot, you, the person who asked and the reviewers the step asked"
                    );
                } else {
                    println!(
                        "review rounds act on comments from Copilot, you, the person who asked, the reviewers the step asked and: {}",
                        review_logins.join(", ")
                    );
                }
                if merge_without_ci {
                    println!(
                        "in a repository without a CI workflow, the boss merges its pull requests on the folder's pull request checks this agent ran on the head merged with its base, once they pass"
                    );
                }
            }
        }
        ShareCommand::Checks {
            name,
            ci,
            detect,
            try_checks,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            if detect {
                add_detected_checks(&profile, &name, try_checks, yes).await?;
            } else if try_checks {
                try_folder_checks(&profile, &name).await?;
            }
            let Some(ci) = ci else {
                return Ok(());
            };
            let data = profile.data_folder();
            let names: Vec<String> = ci
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .collect();
            let (ci_checks, _) =
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    shares.set_ci_checks(&name, &names)?;
                    Ok(shares
                        .get(&name)
                        .map(|s| s.ci_checks.clone())
                        .unwrap_or_default())
                })?;
            if ci_checks.is_empty() {
                println!(
                    "profile '{}': '{name}' names no checks its pull requests' CI also runs; steps run all their checks on the worker",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': '{name}' pull requests' CI also runs: {}; the boss's `plan checks` says whether steps leave them to it",
                    profile.name,
                    ci_checks.join(", ")
                );
            }
        }
        ShareCommand::Reviews {
            repo,
            state,
            requesters,
            engine,
            model,
            approve,
            never_approve,
            max_lines,
            per_hour,
            comment_only,
            confirm_person,
            profile,
        } => {
            use proofkin::pulls::peer_approve::{ApproveMode, ApprovePolicy, confirm_people};
            use proofkin::pulls::peer_review::{PeerReviewer as _, ProfileReviewer, ReviewEngine};
            let profile = Profile::open(&profile.name)?;
            let on = state == "on";
            let engine = engine.as_deref().map(ReviewEngine::parse).transpose()?;
            let limits = !never_approve.is_empty() || max_lines.is_some() || per_hour.is_some();
            let approve = approve.as_deref().map(ApproveMode::parse).transpose()?;
            if !on && (approve.is_some() || limits || comment_only) {
                bail!(
                    "turning reviews off stops approving too: leave out --approve and its limits"
                );
            }
            if limits && approve.is_none_or(|mode| mode == ApproveMode::Off) {
                bail!("--never-approve, --max-lines and --per-hour go with --approve ask or auto");
            }
            if comment_only && approve != Some(ApproveMode::Auto) {
                bail!("--comment-only goes with --approve auto");
            }
            if let Some(mode) = approve {
                // Refused while this profile, its owner or the enterprise forbids it (#1209).
                profile.auto_approvals().check(mode)?;
            }
            let trust = profile.trust()?;
            let own = proofkin::trust::Own::of(&profile);
            let signed_in = ProfileReviewer::new(profile.clone(), None)
                .account()
                .is_some();
            let data = profile.data_folder();
            let (offer, _) =
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    if approve == Some(ApproveMode::Auto) {
                        // Another person's agent: its approvals post with this account (#1209).
                        let people = shares.auto_for_other_people(&repo, &requesters, &trust, &own);
                        confirm_people(&people, &confirm_person, "--confirm-person {login}")?;
                    }
                    shares.set_reviews(&repo, on, &requesters, engine, model)?;
                    if let Some(mode) = approve {
                        let policy = ApprovePolicy {
                            mode,
                            never: never_approve
                                .iter()
                                .map(|g| g.trim().to_owned())
                                .filter(|g| !g.is_empty())
                                .collect(),
                            max_lines,
                            per_hour,
                            comment_only,
                        };
                        shares.set_approve(&repo, &requesters, policy)?;
                    }
                    Ok(shares
                        .reviews
                        .iter()
                        .find(|o| o.repo.eq_ignore_ascii_case(repo.trim()))
                        .cloned())
                })?;
            match &offer {
                Some(offer) => println!(
                    "profile '{}': reviews {}'s pull requests for {} ({}{})",
                    profile.name,
                    offer.repo,
                    offer.requesters.join(", "),
                    offer.engine.label(),
                    offer
                        .model
                        .as_deref()
                        .map(|m| format!(", {m}"))
                        .unwrap_or_default()
                ),
                None => println!(
                    "profile '{}': doesn't review {}'s pull requests for anyone",
                    profile.name,
                    repo.trim()
                ),
            }
            if let Some(offer) = &offer {
                let auto = profile.auto_approvals();
                for name in &offer.requesters {
                    let Some(policy) = offer.approve_for(name) else {
                        continue;
                    };
                    let how = match auto.effective(policy.mode) {
                        ApproveMode::Auto if policy.comment_only => {
                            "comments automatically, never approving (comment-only)"
                        }
                        mode => mode.describe(),
                    };
                    println!(
                        "  for {name}, it {how} (never: {}; at most {} changed lines, {} an hour)",
                        policy.never_approve().join(", "),
                        policy.max_lines(),
                        policy.per_hour()
                    );
                }
            }
            if profile.is_running() {
                // Turned off, there is nothing for them to use.
                let mut asked: Vec<String> = Vec::new();
                for name in requesters.iter().map(|name| name.trim()) {
                    if on && !asked.iter().any(|a| a == name) {
                        asked.push(name.to_owned());
                    }
                }
                match Agent::request_running_shares(&profile, repo.trim(), &asked).await {
                    Ok(replies) => {
                        println!("The running agent took the change and told its connected peers.");
                        for (name, reply) in &replies {
                            if trust.get_by_name(name).is_none() {
                                println!("  {name} isn't on this profile's allowlist.");
                            } else if signed_in {
                                // Signed out it offers none, as said below.
                                println!("  {}", reply.in_words(name));
                            }
                        }
                    }
                    Err(error) => println!(
                        "The running agent didn't confirm that it took the change ({error:#}). \
                         The change is saved: restart the agent if its peers don't see it."
                    ),
                }
            } else {
                println!("No agent runs with this profile: the change applies at its next start.");
            }
            if on && !signed_in {
                println!(
                    "it reviews once this profile is signed in to GitHub: proofkin github login --gh-user <login> --profile {}",
                    profile.name
                );
            }
        }
        ShareCommand::ApproveAuto { state, profile } => {
            use proofkin::pulls::peer_approve::AutoApprove;
            let profile = Profile::open(&profile.name)?;
            if let Some(state) = state {
                let value = AutoApprove::parse(&state)?;
                profile.set_approve_auto(value)?;
                println!(
                    "profile '{}': this profile's setting: automatic approvals {}",
                    profile.name,
                    value.as_str()
                );
            }
            let profile = profile.reload()?;
            let Some(by) = profile.auto_approvals().forbidden_by else {
                println!(
                    "profile '{}': automatic approvals are allowed (share reviews --approve auto)",
                    profile.name
                );
                return Ok(());
            };
            println!(
                "profile '{}': automatic approvals are forbidden by {by}",
                profile.name
            );
            if profile.is_running() {
                println!(
                    "its running agent turns every `auto` into `ask`, with a notice in its feed"
                );
            } else {
                let (changed, _) = profile.update_shares(|shares| Ok(shares.forbid_auto()))?;
                for change in changed {
                    println!("  {change}");
                }
            }
        }
        ShareCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let (_, _, followed) = follow::update_shares(&profile, |shares| {
                if !shares.remove(&name)? {
                    bail!("profile '{}' shares no folder named '{name}'", profile.name);
                }
                Ok(())
            })?;
            println!("profile '{}': stopped sharing '{name}'", profile.name);
            print_followed(&profile, &followed);
            print_restarts(&profile, &followed).await;
        }
    }
    Ok(())
}
