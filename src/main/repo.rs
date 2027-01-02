use super::*;

#[derive(Subcommand)]
pub(super) enum RepoCommand {
    /// Clone a repository with the profile's GitHub account and share it with peers
    /// (a git worktree per task).
    #[command(after_help = "\
examples:
  proofkin github login --gh-user alice --profile alice
  proofkin repo link acme/shop --access full --check test=\"npm test\" --check lint=\"npm run lint\" --profile alice
  proofkin repo link acme/shop --access full --detect-checks --try --profile alice
  proofkin peers allow <boss-ticket> --profile alice --delegate --access full --share data,shop
Agents' tasks commit on p2p/... branches; review them with repo branches and open a
pull request with repo pr.
--detect-checks proposes checks from the repository's files (package.json scripts, run with
the package manager its lockfile names; pyproject.toml, tox.ini or requirements with pytest;
go.mod; a .NET solution or project; pom.xml or build.gradle; Cargo.toml; a Makefile's test
and lint targets; the run: steps of .github/workflows/*.yml). It prints each with where it
came from and asks whether to keep it, edit it or drop it: nothing runs before you keep it.
--try then runs the kept ones once on the default branch, in a clean checkout, and leaves
out each that fails unless you keep it anyway.")]
    Link {
        /// owner/repo, host/owner/repo or an https URL.
        repo: String,
        /// Folder name peers use (default: the repository name).
        #[arg(long = "as")]
        name: Option<String>,
        #[arg(long, value_enum, default_value_t = Access::WorkspaceWrite)]
        access: Access,
        #[arg(long = "check", value_name = "NAME=COMMAND")]
        checks: Vec<String>,
        /// Propose checks from the repository's files and ask which to keep.
        #[arg(long)]
        detect_checks: bool,
        /// Run the checks you keep once on the default branch before adding them.
        #[arg(long = "try", requires = "detect_checks")]
        try_checks: bool,
        /// Keep every proposed check without asking (with --try, but for those that fail).
        #[arg(long, requires = "detect_checks")]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Create a GitHub repository with the profile's account, seed its first commit from a
    /// starter, and link it as a folder with the starter's checks. It says what it will make
    /// and asks before making anything (--yes answers for you).
    #[command(after_help = "\
starters:
  empty    a README, a .gitignore and the --license you pick (no checks)
  node     a Node and TypeScript service
  python   a Python service
  go       a Go service
  dotnet   a .NET API
  static   a static web app
Each stack starter has the checks test and lint, and a CI workflow that runs them.

examples:
  proofkin repo create shop --starter node --profile alice
  proofkin repo create site --public --owner acme --starter static --license mit --profile alice
  proofkin repo create wishlist --starter python --spec --worker builder --profile alice")]
    Create {
        /// The repository's name on GitHub.
        name: String,
        /// Only its owner and those they invite see it (the default).
        #[arg(long, conflicts_with = "public")]
        private: bool,
        /// Anyone can see it.
        #[arg(long)]
        public: bool,
        /// The account or organization that owns it (default: the profile's account).
        #[arg(long)]
        owner: Option<String>,
        #[arg(long, value_enum, default_value_t = proofkin::repo_new::Starter::Empty)]
        starter: proofkin::repo_new::Starter,
        /// A license GitHub knows, by its key: mit, apache-2.0, gpl-3.0…
        #[arg(long)]
        license: Option<String>,
        /// Also Proofkin's spec and design starters.
        #[arg(long)]
        spec: bool,
        /// Folder name peers use (default: the repository name).
        #[arg(long = "as")]
        folder: Option<String>,
        #[arg(long, value_enum, default_value_t = Access::WorkspaceWrite)]
        access: Access,
        /// Link it on this digital worker of the profile instead, with full access for you
        /// and pull request steps, for a flow from an idea.
        #[arg(long, conflicts_with = "access")]
        worker: Option<String>,
        /// Don't ask: you confirm the name, the visibility and the owner.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Fetch and fast-forward the clone.
    Sync {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Connect an existing GitHub repository: clone it on your digital workers and your own
    /// peers, find how to build, test and lint it, draft its skill, find its CI and offer a
    /// first plan. Each stage says what it found and asks before it changes anything (--yes
    /// answers for you).
    #[command(after_help = "\
stages:
  clone    clone it on each worker with the repository's account and share it there as a
           folder (full access for you, pull request steps). Your own peers on other
           machines clone it with the same account signed in there (az login or gh auth);
           one that can't is named with what to run there, and the others go on
  checks   a task that follows the build-run-discovery skill finds how to build, test and
           lint it, starting from the checks its build files propose: keep, edit or drop each
  skill    Learn this repository drafts its skill: save it for the folder, or not
  ci       its GitHub Actions workflows; without one, Add CI's pull request. On Azure
           Repos, its Azure Pipelines: its pipeline YAML and the pipelines az lists
  plan     a first plan (the discover playbook on the first worker), saved as your playbook

The account it uses: on GitHub, --gh-user (an account the GitHub CLI signed in) or --token
(kept in the OS credential store); on Azure DevOps, --az-user (the account the Azure CLI
signed in with az login) or --token (an Azure DevOps token, kept in the OS credential
store); or the one it was connected to before. Your own peers are asked through your
agent's running web UI, and need a gh auth or az login account: no token leaves this machine.

examples:
  proofkin repo connect https://github.com/acme/shop --worker builder --gh-user alice --profile alice
  proofkin repo connect git@github.com:acme/shop.git --squad devs --token --profile alice
  proofkin repo connect https://dev.azure.com/acme/shop/_git/shop --worker builder --az-user alice@example.com --profile alice")]
    Connect(Box<ConnectArgs>),
    /// Branches agents' tasks committed to, newest first.
    Branches {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// How well Proofkin fits a connected repository: a row each for its host, tracker, CI,
    /// merge rules and workers, saying whether it works fully, works partly, needs a person or
    /// is missing, why, and the fix. It uses what Connect a repository and doctor read, and
    /// changes nothing.
    #[command(after_help = "\
The rows come from what Connect a repository's CI stage found (workflows, pipelines and, on
Azure Repos, the branch's policies) and what proofkin doctor --profile <worker> found (the
branch's rulesets and protection on GitHub, and the tools each folder's checks need). A row
whose results they haven't kept says so, and its fix is to run them.

examples:
  proofkin repo show shop --profile alice
  proofkin repo show https://dev.azure.com/acme/shop/_git/shop --profile alice")]
    Show {
        /// The folder the repository is linked as, on you or your digital workers, or its URL.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Push a task branch and open a pull request into the repository's branch. Its
    /// description closes the issues the branch's commit is for (its `Refs:` lines)
    /// and ends with the proof the commit carries: the record its agent signed (who
    /// made it, the checks that ran on it) and the claims of your evidence run that
    /// has it.
    Pr {
        name: String,
        branch: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "")]
        body: String,
        /// Leave the proof out of the description.
        #[arg(long)]
        no_proof: bool,
        /// Don't close the issues the commit is for.
        #[arg(long)]
        no_close: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add CI to a repository without a GitHub Actions workflow: open a pull request that adds
    /// .github/workflows/proofkin-checks.yml, which runs the folder's checks, a job each, on
    /// pull requests and on pushes to the default branch, on the OS and with the toolchains of
    /// its stack. It shows the workflow and asks before pushing anything (--yes answers for
    /// you).
    #[command(after_help = "\
Once it has merged, the boss merges a plan's pull request there once CI has run on its head,
as in any repository with CI. Pushing a workflow needs the GitHub account's workflow scope.
Without CI, the boss can instead merge on the checks the step's worker ran and signed:
proofkin share pull-requests <folder> --merge-without-ci.

examples:
  proofkin repo add-ci shop --profile alice
  proofkin repo add-ci shop --yes --profile alice")]
    AddCi {
        name: String,
        /// Don't ask: you confirm the workflow.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop sharing a repository and forget it (--delete also removes the clone).
    Unlink {
        name: String,
        #[arg(long)]
        delete: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Development lessons from verified work: turn them on or off for a linked repository, set
    /// who merges its lessons pull requests (merge auto|ask|off), or, with neither, show
    /// whether they are on and the repository's lessons.
    #[command(after_help = "\
When a plan's pull request merges in a linked repository that keeps skills in
.proofkin/skills/, the boss's model draws development lessons from its CI-fix rounds, its
review rounds and the checks its plan's steps fixed between attempts. Once 5 lessons wait, or
the oldest has waited a week, one pull request adds them to the repository's development
skill, a line each with its evidence in its ## Lessons section, for you to review: edit a line
to keep its lesson, remove it to reject the lesson. A rejected lesson, and each lesson of a
lessons pull request closed without merging, is never proposed again. Lessons are on by
default; while they are off, the repository's merged pull requests aren't gathered, sent to a
model or proposed.

merge says who merges a ready lessons pull request that changes only lessons: auto, the boss
once it has been ready for an hour, unless you hold or close it; ask (the default), the boss
once you approve its merge in the web UI; off, you.

examples:
  proofkin repo lessons --repo shop --profile alice
  proofkin repo lessons off --repo acme/shop --profile alice
  proofkin repo lessons merge auto --repo shop --profile alice")]
    Lessons {
        /// on, off, or merge; without it, shows whether they are on and the lessons.
        #[arg(value_enum)]
        setting: Option<LessonsSetting>,
        /// With merge: auto, ask or off.
        #[arg(value_enum, required_if_eq("setting", "merge"))]
        mode: Option<LessonsMerge>,
        /// The linked repository: its folder name, or owner/name.
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Dependabot and Renovate pull requests: let the boss take them over for a linked GitHub
    /// repository (on, off), take one over now (take N), or, with neither, show the setting and
    /// what the boss did with each.
    #[command(after_help = "\
To take over a bot's pull request, the boss drafts a plan that redoes the bot's update in the
plan's own pull request and fixes what the update breaks, and starts it. The plan supersedes
the bot's pull request (supersedes:), which the bot closes once the plan's pull request merges.
take does it now, for any of them, through the running web UI.

With on, the boss also looks at the repository's open bot pull requests every half hour, and
takes over each whose CI fails. A major version update, or one whose versions Proofkin can't
read, waits for you: the activity says so once, with the take command. It is off by default,
and kept with the repository's merge settings.

examples:
  proofkin repo deps on --repo shop --profile alice
  proofkin repo deps --repo acme/shop --profile alice
  proofkin repo deps take 42 --repo shop --profile alice")]
    Deps {
        /// on, off, or take; without it, shows the setting and the bots' pull requests.
        #[arg(value_enum)]
        setting: Option<DepsSetting>,
        /// With take: the pull request's number.
        #[arg(required_if_eq("setting", "take"))]
        pull: Option<u64>,
        /// The linked repository: its folder name, or owner/name.
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Messages in Teams and by mail that ask a pull request's code owners for their approval:
    /// turn them on or off for a repository or each of a project's, change or reset one value,
    /// mail yourself a test, or ask for the approval of pull requests you name. With none of
    /// these, show what is set, where each value comes from, what limits it and the last
    /// messages.
    #[command(after_help = "\
They are off by default and need a Teams channel, or mail turned on. While they are on, a
plan's pull request steps ask there once only someone else's approval is missing (tell=off on a
step: not for that one). test shows you what one looks like.

With --mail on, the same message also goes by mail to those who can approve and whose address
you confirmed (proofkin repo notify people): at most 5 for each pull request, never its author
or who pushed to it last. Mail is off by default, also when the channel is on.

With --remind, one reminder follows a message after that many working hours without the
approval, the same way the message went; --working-hours says which those are, Monday to
Friday from 9 to 17 in this machine's time zone by default.

on first checks through your Work IQ account that you may post in the channel, if one is
chosen, then says what is sent, where and as whom, and turns them on only once you type yes.
set changes only the values you give, and asks the same when messages that are on would go to
another channel, start to mention the whole one or start to go by mail. off keeps the other
values. reset gives one value its default again. test mails a made-up message to your Work IQ
account's own address and to no one else, with the values you give, which it doesn't save.

With --project, on, set, off and reset change each of its repositories or, on an error, none.
One that isn't connected and has no settings stops on and set; the others leave it out and
say so.

ask shows the message for any open pull requests of one repository, and sends it with --send
once you type yes, also while the automatic ones are off: see proofkin repo notify ask --help.

Only you can change them, send a test or send a message with ask: never a model's step, a
peer, an MCP tool or a digital worker. on, set, reset and ask --send need a terminal; off and
test don't. Exits with 1 when messages are on but can't be sent, or the test wasn't sent.

examples:
  proofkin repo notify --repo shop --profile alice
  proofkin repo notify on --repo acme/shop --channel \"Payments/Reviews\" --profile alice
  proofkin repo notify set --repo shop --mention-channel on --profile alice
  proofkin repo notify set --repo shop --mail on --profile alice
  proofkin repo notify set --repo shop --remind 8h --profile alice
  proofkin repo notify set --repo shop --working-hours \"mon-thu 08:00-16:30 Europe/Berlin\" \\
    --profile alice
  proofkin repo notify reset mention-channel --repo shop --profile alice
  proofkin repo notify off --project checkout --profile alice
  proofkin repo notify test --repo shop --json --profile alice
  proofkin repo notify ask https://github.com/acme/shop/pull/7 --send --profile alice")]
    Notify(Box<NotifyArgs>),
    /// Merge a linked repository's pull requests only after a worker reviewed the head (on, off),
    /// or, with neither on, off nor --limit, show the setting.
    #[command(after_help = "\
With on, the boss merges a plan's pull request only once a peer that offers reviews of the
repository reviewed its newest commit. The boss waits for that review for up to --limit
minutes (60 by default) from when the peer takes the request, or from when it asked while no
peer can take it, and then goes on without it; the plan's card says so. A review by an agent
that did the work doesn't count. Open review threads, requested changes that have no thread
and the branch's own rules hold the merge past that limit too.

examples:
  proofkin repo merge-after-review on --repo shop --profile alice
  proofkin repo merge-after-review on --limit 90 --repo acme/shop --profile alice
  proofkin repo merge-after-review --repo shop --profile alice")]
    MergeAfterReview {
        /// on or off.
        #[arg(value_enum)]
        setting: Option<OnOff>,
        /// The most minutes a merge waits for the review.
        #[arg(long, value_name = "MINUTES")]
        limit: Option<std::num::NonZeroU32>,
        /// The linked repository: its folder name, or owner/name.
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// What `proofkin repo deps` does.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum DepsSetting {
    On,
    Off,
    /// Take over a bot's pull request now.
    Take,
}

/// Whether a setting is on.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum OnOff {
    On,
    Off,
}

/// What `proofkin repo lessons` changes.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum LessonsSetting {
    On,
    Off,
    /// Who merges its lessons pull requests.
    Merge,
}

/// Who merges a repository's lessons pull requests (`proofkin repo lessons merge`).
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum LessonsMerge {
    /// The boss, once one has been ready for an hour.
    Auto,
    /// The boss, once you approve it in the web UI.
    Ask,
    /// You.
    Off,
}

impl From<LessonsMerge> for proofkin::repo_lessons::MergeMode {
    fn from(mode: LessonsMerge) -> Self {
        match mode {
            LessonsMerge::Auto => Self::Auto,
            LessonsMerge::Ask => Self::Ask,
            LessonsMerge::Off => Self::Off,
        }
    }
}

/// `proofkin repo connect`'s arguments.
#[derive(ClapArgs)]
pub(super) struct ConnectArgs {
    /// The repository's URL: https://github.com/owner/repo, git@github.com:owner/repo.git,
    /// owner/repo, or on Azure DevOps https://dev.azure.com/org/project/_git/repo.
    url: String,
    /// A digital worker of yours, or one of your own peers, that works on it (repeatable, or
    /// comma-separated).
    #[arg(long = "worker", value_delimiter = ',', value_name = "NAME")]
    workers: Vec<String>,
    /// A squad whose members that are your digital workers or your own peers work on it. Your
    /// own peers are asked through your agent's running web UI.
    #[arg(long)]
    squad: Option<String>,
    /// Folder name on each worker (default: the repository name).
    #[arg(long = "as")]
    folder: Option<String>,
    /// Connect it with this account of the GitHub CLI (gh auth login) first.
    #[arg(long, conflicts_with_all = ["token", "az_user"], value_name = "LOGIN")]
    gh_user: Option<String>,
    /// Connect an Azure DevOps repository with the account the Azure CLI signed in (az login)
    /// first, by its user name.
    #[arg(long, conflicts_with = "token", value_name = "NAME")]
    az_user: Option<String>,
    /// Connect it with a GitHub token, or an Azure DevOps token for an Azure DevOps
    /// repository, first: asked for on a hidden prompt (or read from stdin when it is piped),
    /// and kept in the OS credential store.
    #[arg(long)]
    token: bool,
    /// The provider whose model finds its checks and drafts its skill (default: the first
    /// the profile is signed in to).
    #[arg(long, value_enum)]
    using: Option<Provider>,
    /// Don't ask: you OK every stage, and keep every proposed check.
    #[arg(long)]
    yes: bool,
    #[command(flatten)]
    profile: ProfileArg,
    #[command(flatten)]
    bridge: BridgeArg,
}

/// A token from a hidden prompt asking for `what`, or from stdin when it is piped.
fn read_token(what: &str) -> Result<String> {
    let token = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("{what}: "))?
    } else {
        let mut text = String::new();
        std::io::stdin().read_line(&mut text)?;
        text
    };
    let token = token.trim().to_owned();
    if token.is_empty() {
        bail!("no token was given");
    }
    Ok(token)
}

/// Your own peers, as `proofkin repo connect` asks them: through your agent's running web UI,
/// which is connected to them.
struct PeersThroughUi {
    me: Profile,
}

#[async_trait::async_trait]
impl proofkin::repo_connect::member::Members for PeersThroughUi {
    async fn ask(
        &self,
        peer: &str,
        ask: proofkin::repo_connect::member::MemberAsk,
    ) -> Result<proofkin::repo_connect::member::MemberAnswer> {
        proofkin::ui::repo_connect_member_in_running_ui(&self.me, peer, &ask)
            .await?
            .with_context(|| {
                format!(
                    "the web UI of '{}' isn't running, so it can't ask {peer}: start the agent \
                     with `--ui --profile {}`, then Connect again",
                    self.me.name, self.me.name
                )
            })
    }
}

/// `proofkin repo connect`: the account first, then each stage of Connect a repository, which
/// says what it found and asks for the owner's OK at the terminal before it changes anything.
async fn connect_repo(args: ConnectArgs) -> Result<()> {
    use proofkin::llm::{ExecutorConfig, SdkExecutor};
    use proofkin::repo_account::{Cli, OsCredentialStore, RepoAccount, RepoHost};
    use proofkin::repo_connect::{Answer, Connector, Detail, Model, Request, STAGES, Stage};
    let ConnectArgs {
        url,
        workers,
        squad,
        folder,
        gh_user,
        az_user,
        token,
        using,
        yes,
        profile,
        bridge,
    } = args;
    let me = Profile::open(&profile.name)?;
    let host = proofkin::repo_connect::recognize(&url)?.host_kind();
    if !yes && !std::io::stdin().is_terminal() {
        bail!(
            "proofkin repo connect asks for your OK at each stage on the terminal: run it in \
             one, or add --yes"
        );
    }
    // A work repository is cloned only on managed machines (#2311): this one's digital workers
    // by what it is.
    super::device::find_out(&me).await;
    let store = OsCredentialStore::new(me.clone());
    let cli = Cli::for_host(host);
    let peers = PeersThroughUi { me: me.clone() };
    let connector = Connector::new(&me, me.identity()?.public(), &store, &cli).with_members(&peers);
    let account = match (gh_user, az_user, token, host) {
        (Some(user), _, _, _) => Some((RepoAccount::GhAuth { user }, None)),
        (None, Some(user), _, _) => Some((RepoAccount::AzLogin { user }, None)),
        (None, None, true, RepoHost::Github) => {
            Some((RepoAccount::GithubToken, Some(read_token("GitHub token")?)))
        }
        (None, None, true, RepoHost::AzureRepos) => Some((
            RepoAccount::AzureToken,
            Some(read_token("Azure DevOps token")?),
        )),
        (None, None, false, _) => None,
    };
    if let Some((account, token)) = account {
        let (repo, reach) = connector
            .connect_account(&url, account, token.as_deref())
            .await?;
        let can = match reach.permission {
            proofkin::repo_access::RepoPermission::Write => "read and write",
            _ => "only read",
        };
        println!("{repo}: connected to its account, which can {can} it");
    }
    let executor = match proofkin::plan_draft::provider_for(&me, using) {
        Ok(provider) => {
            let started = SdkExecutor::start(ExecutorConfig {
                providers: vec![provider],
                bridge_script: bridge.path(),
                profile: me.clone(),
            })
            .await;
            match started {
                Ok(executor) => Some((provider, executor)),
                Err(e) => {
                    println!("{provider}'s model didn't start ({e:#}): no task runs");
                    None
                }
            }
        }
        Err(e) => {
            println!("{e:#}: no task runs");
            None
        }
    };
    let model = executor.as_ref().map(|(provider, executor)| Model {
        executor: executor.as_ref(),
        provider: *provider,
    });
    let request = Request {
        url,
        workers,
        squad,
        folder,
    };
    let progress = |line: String| println!("  {line}");
    let by = "the owner (CLI)";
    let ran = async {
        for (n, stage) in STAGES.into_iter().enumerate() {
            println!("\n{}. {}", n + 1, stage.title());
            if stage == Stage::Skill && model.is_none() {
                println!("  Not drafted: there is no model to draft it");
                continue;
            }
            let found = match connector
                .find(stage, &request, model.as_ref(), by, &progress)
                .await
            {
                Ok(found) => found,
                Err(e) if stage == Stage::Clone => return Err(e),
                Err(e) => {
                    println!("  {e:#}");
                    continue;
                }
            };
            for line in &found.lines {
                println!("  {line}");
            }
            match &found.detail {
                Detail::Checks {
                    findings: Some(findings),
                    ..
                } => println!("\n{findings}\n"),
                Detail::Skill { draft, .. } => println!("\n{}\n", draft.text),
                Detail::Ci {
                    add_ci: Some(offer),
                    ..
                } => println!("{}:\n{}", offer.path, offer.workflow),
                Detail::Ci {
                    starter: Some(starter),
                    ..
                } if starter.may => {
                    println!("{}:\n{}", starter.pipeline.path, starter.pipeline.yaml)
                }
                Detail::Plan {
                    text: Some(text), ..
                } => println!("\n{text}"),
                _ => {}
            }
            let Some(ask) = &found.ask else {
                continue;
            };
            let answer = match &found.detail {
                Detail::Checks { proposals, .. } => {
                    let kept = keep_or_edit(proposals.clone(), yes)?;
                    if kept.is_empty() {
                        println!("  No checks were kept");
                        continue;
                    }
                    Answer {
                        checks: Some(kept),
                        ..Answer::default()
                    }
                }
                _ => {
                    if !confirmed(yes, ask)? {
                        if stage == Stage::Clone {
                            println!(
                                "  Nothing was cloned, so the other stages have nothing to do"
                            );
                            return Ok(());
                        }
                        println!("  Left as it is");
                        continue;
                    }
                    match &found.detail {
                        // Added only as it was printed above.
                        Detail::Ci {
                            starter: Some(starter),
                            ..
                        } => Answer::starter(starter),
                        _ => Answer::default(),
                    }
                }
            };
            match connector.apply(stage, &request, &answer).await {
                Ok(done) => {
                    for line in &done.lines {
                        println!("  {line}");
                    }
                }
                Err(e) if stage == Stage::Clone => return Err(e),
                Err(e) => println!("  {e:#}"),
            }
        }
        // Its last stage: how well Proofkin fits it, from what the stages and doctor found.
        println!("\nHow well Proofkin fits it");
        match proofkin::repo_fit::fit(&me, &request.url) {
            Ok(report) => print!("{}", report.text()),
            Err(e) => println!("  {e:#}"),
        }
        Ok(())
    }
    .await;
    if let Some((_, executor)) = &executor {
        executor.stop().await;
    }
    ran
}

/// Shared folder `name` of `profile`, for its checks.
fn shared_folder(profile: &Profile, name: &str) -> Result<proofkin::shares::Share> {
    profile
        .shares()?
        .get(name)
        .cloned()
        .ok_or_else(|| anyhow!("profile '{}' shares no folder named '{name}'", profile.name))
}

/// After a folder is shared without `--detect`: the checks its files propose, if any, and how
/// to add them.
pub(super) fn hint_detected_checks(profile: &Profile, name: &str) -> Result<()> {
    let share = shared_folder(profile, name)?;
    let proposals =
        proofkin::check_detect::new_to(&share.checks, proofkin::check_detect::detect(&share.path));
    if !proposals.is_empty() {
        let names: Vec<&str> = proposals.iter().map(|p| p.name.as_str()).collect();
        println!(
            "its files propose the checks {}: see them and pick which to keep with \
             proofkin share checks {name} --detect --try --profile {}",
            names.join(", "),
            profile.name
        );
    }
    Ok(())
}

/// What Try checks did, a line for each check, with the end of a failing one's output.
fn print_tried(tried: &proofkin::check_detect::Tried) {
    println!("tried on {}:", tried.on);
    for r in &tried.results {
        let result = if r.passed { "passed" } else { "FAILED" };
        println!("  {result} {}: {} ({})", r.name, r.outcome(), r.command);
        if !r.passed {
            let lines: Vec<&str> = r.output.lines().collect();
            for line in &lines[lines.len().saturating_sub(8)..] {
                println!("      {line}");
            }
        }
    }
}

/// Asks about each of `proposals` on the terminal: keep it, edit its command, or drop it
/// (`yes` keeps them all). The checks kept, by name.
fn keep_or_edit(
    proposals: Vec<proofkin::check_detect::Proposal>,
    yes: bool,
) -> Result<std::collections::BTreeMap<String, String>> {
    let mut accepted = std::collections::BTreeMap::new();
    for p in proposals {
        let answer = if yes {
            "y".to_owned()
        } else {
            answer_to(&format!("keep {}: {}? [y/N, e to edit]", p.name, p.command))?
        };
        match answer.to_ascii_lowercase().as_str() {
            "y" | "yes" => {
                accepted.insert(p.name, p.command);
            }
            "e" | "edit" => {
                let command = answer_to(&format!("command for {} [{}]:", p.name, p.command))?;
                let command = if command.is_empty() {
                    p.command
                } else {
                    command
                };
                accepted.insert(p.name, command);
            }
            _ => {}
        }
    }
    Ok(accepted)
}

/// Proposes checks for shared folder `name` from its files (#1152) and adds those its owner
/// keeps: each printed with where it came from, then asked about on the terminal, to keep,
/// edit or drop (`yes` keeps them all; without a terminal, it only prints them). With
/// `try_them`, the kept ones run once on the default branch first, and each that fails is
/// left out unless the owner keeps it anyway (never with `yes`).
pub(super) async fn add_detected_checks(
    profile: &Profile,
    name: &str,
    try_them: bool,
    yes: bool,
) -> Result<()> {
    use proofkin::check_detect::{detect, kept_after_try, new_to, try_checks};
    let share = shared_folder(profile, name)?;
    let proposals = new_to(&share.checks, detect(&share.path));
    if proposals.is_empty() {
        println!("'{name}': its files propose no checks it doesn't have");
        return Ok(());
    }
    println!("'{name}': its files propose these checks:");
    for p in &proposals {
        println!("  {}: {}\n      from {}", p.name, p.command, p.source);
    }
    if !yes && !std::io::stdin().is_terminal() {
        println!(
            "No checks were added: there is no terminal to ask on; add --yes to keep them all"
        );
        return Ok(());
    }
    let mut accepted = keep_or_edit(proposals, yes)?;
    if try_them && !accepted.is_empty() {
        let root = profile.worktrees_dir().join(name);
        let timeout = proofkin::evidence::CHECK_TIMEOUT;
        let tried = try_checks(&share.path, &root, &accepted, timeout).await?;
        print_tried(&tried);
        let mut keep_failing = Vec::new();
        for r in tried.results.iter().filter(|r| !r.passed) {
            let question = format!("{} failed on the default branch. Keep it anyway?", r.name);
            if !yes && confirmed(false, &question)? {
                keep_failing.push(r.name.clone());
            }
        }
        let (kept, left_out) = kept_after_try(&accepted, &tried.results, &keep_failing);
        if !left_out.is_empty() {
            println!(
                "left out, as it failed on the default branch: {} (fix it, or keep it anyway \
                 with proofkin share checks {name} --detect)",
                left_out.join(", ")
            );
        }
        accepted = kept;
    }
    if accepted.is_empty() {
        println!("'{name}': no checks were added");
        return Ok(());
    }
    let added: Vec<String> = accepted.keys().cloned().collect();
    let (checks, _, followed) = proofkin::workers::follow::update_shares(profile, |shares| {
        let mut checks = shares
            .get(name)
            .map(|s| s.checks.clone())
            .unwrap_or_default();
        checks.extend(accepted);
        shares.set_checks(name, checks)?;
        Ok(shares
            .get(name)
            .map(|s| s.checks.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default())
    })?;
    println!(
        "profile '{}': '{name}' adds the checks {}; its checks: {}",
        profile.name,
        added.join(", "),
        checks.join(", ")
    );
    print_followed(profile, &followed);
    Ok(())
}

/// Try checks for a shared folder's own checks: runs each once on the default branch and
/// says how each did, changing nothing. Fails if one of them did.
pub(super) async fn try_folder_checks(profile: &Profile, name: &str) -> Result<()> {
    let share = shared_folder(profile, name)?;
    if share.checks.is_empty() {
        bail!(
            "'{name}' has no checks to try; propose some from its files with: proofkin share \
             checks {name} --detect"
        );
    }
    let root = profile.worktrees_dir().join(name);
    let tried = proofkin::check_detect::try_checks(
        &share.path,
        &root,
        &share.checks,
        proofkin::evidence::CHECK_TIMEOUT,
    )
    .await?;
    print_tried(&tried);
    let failed: Vec<&str> = tried
        .results
        .iter()
        .filter(|r| !r.passed)
        .map(|r| r.name.as_str())
        .collect();
    if !failed.is_empty() {
        bail!(
            "'{name}': {} failed on the default branch, so a plan step that runs it fails too",
            failed.join(", ")
        );
    }
    Ok(())
}

pub(super) async fn run_repo(command: RepoCommand) -> Result<()> {
    use proofkin::github::{RepoStore, link, task_branches, unlink};
    use proofkin::repo_account::RepoRef;
    use proofkin::repo_settings::describe_keeps;
    match command {
        RepoCommand::Link {
            repo,
            name,
            access,
            checks,
            detect_checks,
            try_checks,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let checks = proofkin::shares::parse_checks(&checks)?;
            // A work repository is cloned only on a managed machine (#2311).
            super::device::find_out(&profile).await;
            let (repo, _) = link(&profile, &repo, name.as_deref(), access, checks).await?;
            println!(
                "profile '{}': linked {} ({}) as folder '{}' at {} (at most {access}, a worktree per task)",
                profile.name,
                repo.slug,
                repo.branch,
                repo.name,
                repo.path.display()
            );
            if detect_checks {
                add_detected_checks(&profile, &repo.name, try_checks, yes).await?;
            } else {
                hint_detected_checks(&profile, &repo.name)?;
            }
            println!(
                "grant it to a peer: proofkin peers allow <peer> --profile {} --delegate --access {access} --share data,{}",
                profile.name, repo.name
            );
        }
        RepoCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            for r in RepoStore::load(&profile.repos_path())?.repos {
                let repo = RepoRef {
                    host: r.host,
                    slug: r.slug,
                };
                println!(
                    "  {:<14} {repo} ({})  {}  {}",
                    r.name,
                    r.branch,
                    r.path.display(),
                    describe_keeps(&profile, &repo)
                );
            }
        }
        RepoCommand::Create {
            name,
            private: _,
            public,
            owner,
            starter,
            license,
            spec,
            folder,
            access,
            worker,
            yes,
            profile,
        } => {
            use proofkin::repo_new::{self, NewRepo};
            let me = Profile::open(&profile.name)?;
            let new = NewRepo {
                name,
                owner,
                private: !public,
                starter,
                license,
                spec,
                folder,
            };
            let target = match &worker {
                Some(worker) => proofkin::workers::worker_of(&me, worker)?,
                None => me.clone(),
            };
            // A work repository is made for a managed machine only (#2311).
            super::device::find_out(&target).await;
            let planned = repo_new::plan(&target, &new).await?;
            println!("{}", planned.summary);
            println!("  first commit: {}", planned.files.join(", "));
            for (check, command) in &planned.checks {
                println!("  check {check}: {command}");
            }
            if !confirmed(yes, "Create it?")? {
                println!("Nothing was created.");
                return Ok(());
            }
            let mut restart = String::new();
            let (made, on) = match &worker {
                Some(worker) => {
                    let owner_id = me.identity()?.public();
                    let (on, made) =
                        repo_new::create_for_worker(&me, owner_id, worker, &new).await?;
                    if proofkin::workers::must_restart(&me, &on).await {
                        restart = format!("restart {worker} so it lets you use the folder, then ");
                    }
                    (made, worker.clone())
                }
                None => (
                    repo_new::create(&me, &new, access, None).await?,
                    format!("profile '{}'", me.name),
                ),
            };
            println!("{}", repo_new::made_text(&made, &on));
            println!("  clone: {} ({})", made.path.display(), made.branch);
            match &worker {
                Some(worker) => println!(
                    "next: {restart}start a flow on it: proofkin idea new --peer {worker} \
                     --folder {} --problem \"...\" --profile {}",
                    made.folder, me.name
                ),
                None => println!(
                    "next: open the Lead tab in the web UI on folder {}, or grant it to a peer: \
                     proofkin peers allow <peer> --profile {} --delegate --access {access} \
                     --share data,{}",
                    made.folder, me.name, made.folder
                ),
            }
        }
        RepoCommand::Connect(args) => connect_repo(*args).await?,
        RepoCommand::Show { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let seen = proofkin::repo_fit::gather(&profile, &name)?;
            print!("{}", proofkin::repo_fit::report(&seen).text());
            println!("{}", describe_keeps(&profile, &seen.repo));
        }
        RepoCommand::Sync { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            let head = profile.github()?.sync(&repo).await?;
            println!("{name}: {} at {head}", repo.branch);
        }
        RepoCommand::Branches { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            for b in task_branches(&repo).await? {
                println!(
                    "  {:<36} {}  {}",
                    b.name,
                    proofkin::runs::utc(b.unix),
                    b.subject
                );
            }
        }
        RepoCommand::Pr {
            name,
            branch,
            title,
            mut body,
            no_proof,
            no_close,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            let creds = profile.github()?;
            let found = task_branches(&repo)
                .await?
                .into_iter()
                .find(|b| b.name == branch);
            let title = match title {
                Some(t) => t,
                None => found.as_ref().map(|b| b.subject.clone()).with_context(|| {
                    format!("{name} has no branch {branch} (see repo branches)")
                })?,
            };
            if !no_close && let Some(b) = &found {
                let closes = proofkin::tracker::closing_lines(&b.issues, &repo.slug);
                if !closes.is_empty() {
                    println!("closes: {}", b.issues.join(", "));
                    body = format!("{closes}\n{body}");
                }
            }
            creds.push(&repo, &branch).await?;
            if !no_proof {
                match creds.pr_proof(&repo, &branch, &profile).await {
                    Ok(Some(proof)) => {
                        println!("with its proof: {}", proof.summary);
                        body += &proof.markdown;
                    }
                    Ok(None) => println!("without proof: its commit has no signed record"),
                    Err(e) => println!("without proof: {e:#}"),
                }
            }
            println!("{}", creds.create_pr(&repo, &branch, &title, &body).await?);
        }
        RepoCommand::AddCi { name, yes, profile } => {
            use proofkin::add_ci;
            let profile = Profile::open(&profile.name)?;
            let Some(offer) = add_ci::offer_for(&profile, &name)? else {
                println!(
                    "'{name}' has a CI workflow already: the boss merges a pull request there \
                     once CI has run on its head"
                );
                return Ok(());
            };
            println!("{}", offer.summary(&name));
            println!("{}:\n{}", offer.path, offer.workflow);
            if !confirmed(yes, "Open the pull request?")? {
                println!("Nothing was pushed.");
                return Ok(());
            }
            let (_, url) = add_ci::open_pull_request(&profile, &name).await?;
            println!("opened: {url}");
        }
        RepoCommand::Unlink {
            name,
            delete,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let (_, followed) = unlink(&profile, &name, delete)?;
            println!("profile '{}': unlinked {name}", profile.name);
            print_followed(&profile, &followed);
            print_restarts(&profile, &followed).await;
        }
        RepoCommand::Lessons {
            setting,
            mode,
            repo,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let repo = linked_repo(&profile, &repo)?;
            match (setting, mode) {
                (Some(LessonsSetting::Merge), Some(mode)) => {
                    set_lessons_merge(&profile, &repo, mode.into())?
                }
                (Some(_), Some(_)) => bail!("only merge takes auto, ask or off"),
                (Some(setting), None) => {
                    switch_lessons(&profile, &repo, setting == LessonsSetting::On)?
                }
                (None, _) => print_lessons(&profile, &repo)?,
            }
        }
        RepoCommand::Deps {
            setting,
            pull,
            repo,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let repo = linked_repo(&profile, &repo)?;
            match (setting, pull) {
                (Some(DepsSetting::Take), Some(pull)) => take_deps(&profile, &repo, pull).await?,
                (Some(DepsSetting::Take), None) => bail!("take needs the pull request's number"),
                (Some(_), Some(_)) => bail!("only take takes a pull request's number"),
                (Some(setting), None) => switch_deps(&profile, &repo, setting == DepsSetting::On)?,
                (None, Some(_)) => bail!("say take to take over a pull request"),
                (None, None) => print_deps(&profile, &repo)?,
            }
        }
        RepoCommand::Notify(args) => run_notify(*args).await?,
        RepoCommand::MergeAfterReview {
            setting,
            limit,
            repo,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let repo = linked_repo(&profile, &repo)?;
            merge_after_review(&profile, &repo, setting, limit)?;
        }
    }
    Ok(())
}

/// Changes, as its owner asked from the command line, whether linked repository `repo`'s pull
/// requests merge only after a worker's review and how long they wait for it, and says what is
/// set now.
fn merge_after_review(
    profile: &Profile,
    repo: &proofkin::github::Repo,
    setting: Option<OnOff>,
    limit: Option<std::num::NonZeroU32>,
) -> Result<()> {
    use proofkin::repo_settings::{MergeAfterReview, MergeAfterReviewChange};
    let change = MergeAfterReviewChange {
        merge_after_peer_review: setting.map(|s| s == OnOff::On),
        peer_review_limit_minutes: limit,
    };
    let now = if change == MergeAfterReviewChange::default() {
        MergeAfterReview::read(profile, repo)?
    } else {
        let by = proofkin::repo_lessons::By {
            name: profile.name.clone(),
            id: profile.identity()?.public().to_string(),
        };
        change.save(profile, repo, &by, "the command line")?
    };
    let limit = now.peer_review_limit_minutes;
    let what = if now.merge_after_peer_review {
        format!("on: a merge waits up to {limit} min for a worker's review of the head")
    } else {
        format!("off (its limit is {limit} min)")
    };
    println!(
        "profile '{}': merging {} only after a worker's review is {what}",
        profile.name, repo.slug
    );
    Ok(())
}

/// Lets the boss take over linked repository `repo`'s dependency bot pull requests, or stops
/// it, as its owner asked from the command line: audited.
fn switch_deps(profile: &Profile, repo: &proofkin::github::Repo, on: bool) -> Result<()> {
    use proofkin::repo_lessons::{By, set_deps};
    let by = By {
        name: profile.name.clone(),
        id: profile.identity()?.public().to_string(),
    };
    let changed = set_deps(profile, repo, on, &by, "the command line")?;
    let was = if changed { "" } else { " (it was already)" };
    let what = if on {
        "on: the boss takes over its Dependabot and Renovate pull requests whose CI fails, merges \
         those whose CI passes once their diff passes its review, and major version updates \
         wait for you"
    } else {
        "off: the boss neither takes over nor merges its Dependabot and Renovate pull requests \
         on its own"
    };
    println!(
        "profile '{}': dependency bot pull requests of {} {what}{was}",
        profile.name, repo.slug
    );
    Ok(())
}

/// `proofkin repo deps take`: takes over a bot's pull request through the profile's running
/// web UI, where its plans run.
async fn take_deps(profile: &Profile, repo: &proofkin::github::Repo, pull: u64) -> Result<()> {
    match proofkin::ui::deps_take_in_running_ui(profile, &repo.name, pull).await? {
        Some(message) => println!("{message}"),
        None => bail!(
            "no web UI of '{}' is running: start its agent with --ui, where its plans run, to \
             take over a pull request",
            profile.name
        ),
    }
    Ok(())
}

/// Says whether the boss takes over linked repository `repo`'s dependency bot pull requests,
/// and what it did with each.
fn print_deps(profile: &Profile, repo: &proofkin::github::Repo) -> Result<()> {
    use proofkin::repo_deps::{State, handled};
    let on = if proofkin::repo_lessons::deps_on(profile, repo)? {
        "on"
    } else {
        "off"
    };
    println!("dependency bot pull requests of {}: {on}", repo.slug);
    for (number, pull) in handled(profile, repo)? {
        let what = match &pull.state {
            State::Waiting { why } => format!("waits for you: {why}"),
            State::Taking { .. } => "its plan is being drafted".to_owned(),
            State::Taken { plan, run, .. } => format!("taken over by plan {plan} (run {run})"),
            State::Failed { why, .. } => format!("couldn't be taken over: {why}"),
            State::Held { why, .. } => format!("waits for you: {why}"),
            State::Merged { head, .. } => format!("merged by the boss at {head}"),
            State::Queued { head, .. } => format!("in the merge queue at {head}"),
            State::Rebasing { head, .. } => {
                format!("behind its base branch at {head}: its bot was asked to rebase it")
            }
        };
        println!("  #{number} ({}) {}: {what}", pull.bot, pull.title);
    }
    Ok(())
}

/// The repository linked to `profile` that `input` names: its folder name, or its owner/name
/// (or host/owner/name, or its URL).
pub(super) fn linked_repo(profile: &Profile, input: &str) -> Result<proofkin::github::Repo> {
    let repos = proofkin::github::RepoStore::load(&profile.repos_path())?;
    if let Ok(repo) = repos.get(input) {
        return Ok(repo.clone());
    }
    let host = profile
        .github_host()
        .unwrap_or_else(|| proofkin::profile::DEFAULT_GITHUB_HOST.to_owned());
    proofkin::github::parse_repo(input, &host)
        .ok()
        .and_then(|(host, slug)| {
            repos.repos.into_iter().find(|repo| {
                repo.host.eq_ignore_ascii_case(&host) && repo.slug.eq_ignore_ascii_case(&slug)
            })
        })
        .with_context(|| {
            format!(
                "profile '{}' has no linked repository '{input}' (see repo list)",
                profile.name
            )
        })
}

/// Turns development lessons of linked repository `repo` on or off, as its owner asked from
/// the command line: audited.
fn switch_lessons(profile: &Profile, repo: &proofkin::github::Repo, on: bool) -> Result<()> {
    use proofkin::repo_lessons::{By, listing, set_on};
    let by = By {
        name: profile.name.clone(),
        id: profile.identity()?.public().to_string(),
    };
    let changed = set_on(profile, repo, on, &by, "the command line")?;
    let what = match (on, changed) {
        (true, true) => {
            "are on: when a plan's pull request merges there, the boss's model draws \
                         lessons from its rounds, to propose by pull request"
        }
        (false, true) => {
            "are off: its merged pull requests aren't gathered, sent to a model or \
                          proposed"
        }
        (true, false) => "were on already",
        (false, false) => "were off already",
    };
    println!(
        "profile '{}': development lessons of {} {what}",
        profile.name, repo.slug
    );
    if on && !listing(profile, repo)?.skills {
        println!(
            "its clone keeps no skills in .proofkin/skills/ yet: lessons start once the \
             repository has a development skill there"
        );
    }
    Ok(())
}

/// Sets who merges linked repository `repo`'s lessons pull requests to `mode`, as its owner
/// asked from the command line: audited.
fn set_lessons_merge(
    profile: &Profile,
    repo: &proofkin::github::Repo,
    mode: proofkin::repo_lessons::MergeMode,
) -> Result<()> {
    use proofkin::repo_lessons::{By, MergeMode, set_mode};
    let by = By {
        name: profile.name.clone(),
        id: profile.identity()?.public().to_string(),
    };
    let changed = set_mode(profile, repo, mode, &by, "the command line")?;
    let what = match mode {
        MergeMode::Auto => {
            "the boss merges a ready lessons pull request once it has been ready for an hour, \
             unless you hold or close it"
        }
        MergeMode::Ask => {
            "the boss asks you to approve the merge of a ready lessons pull request in the web UI"
        }
        MergeMode::Off => "you merge its lessons pull requests yourself",
    };
    let was = if changed { "" } else { " (it was already)" };
    println!(
        "profile '{}': development lessons merge of {} is {}{was}: {what}",
        profile.name,
        repo.slug,
        mode.name()
    );
    Ok(())
}

/// Says whether development lessons are on for linked repository `repo`, and lists its lessons
/// with their evidence and state.
fn print_lessons(profile: &Profile, repo: &proofkin::github::Repo) -> Result<()> {
    use proofkin::repo_lessons::{LessonState, listing};
    let listed = listing(profile, repo)?;
    let on = if listed.on { "on" } else { "off" };
    println!(
        "development lessons of {}: {on}, merge {}",
        listed.repository,
        listed.merge.name()
    );
    if !listed.skills {
        println!(
            "its clone keeps no skills in .proofkin/skills/: lessons need a development skill \
             there"
        );
    }
    if let Some(pull) = &listed.pull_request {
        println!("lessons pull request open: {} ({})", pull.url, pull.file);
        if let Some(why) = &pull.waiting {
            println!("  {why}");
        }
    }
    if listed.lessons.is_empty() {
        println!("no lessons yet");
    }
    for lesson in &listed.lessons {
        let pull = lesson.pull_request.as_deref().unwrap_or("its pull request");
        let state = match lesson.state {
            LessonState::Waiting => "waiting".to_owned(),
            LessonState::InPullRequest => format!("in {pull}"),
            LessonState::Rejected => format!(
                "rejected: {} ({pull})",
                lesson.why.as_deref().unwrap_or("its owner rejected it")
            ),
        };
        println!("  {}\n      {state}", lesson.line);
    }
    Ok(())
}
