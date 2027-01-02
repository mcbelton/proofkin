//! Another Copilot CLI once the token of the one that runs go on is no longer GitHub's (#4634),
//! or once this machine has another PowerShell 7, Node.js or Python for its models' shells (#4895).
//!
//! A CLI keeps the token it started with until it ends. The GitHub CLI says nothing of a
//! token's expiry, but renews one that has expired or soon will before it gives it: so a token
//! that isn't the CLI's own is the sign that new runs need another CLI. A run whose credentials
//! are refused all the same goes on once on another CLI, in its session unless that is gone.
//! It keeps its `PATH` too, and the sandbox of its sessions lets them read the tools on it: so a
//! tool that came, moved or went since is such a sign as well. If no other CLI starts then, new
//! runs go on on this one, with its own tools.
//! Runs under way keep the CLI they are on, which ends with the last of them.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use copilot_sdk::session::Session;
use copilot_sdk::types::{CreateSessionOptions, ResumeSessionOptions, SessionId};
use serde_json::Value;

use super::{CopilotBackend, PrivateOutputs, TempFolderGuard};
use crate::llm::images::ImageFiles;
use crate::llm::{ActivityReporter, LlmTask, Provider, Ran, SdkExecutor, TaskContext};
use crate::profile::{CopilotCredentials, Profile};

/// What a run that goes on in its session on another CLI tells the model.
pub(super) const GO_ON: &str = "The sign-in to GitHub Copilot was renewed, and this session goes \
     on where it stopped. A tool call that was running then may have been cut short: check what \
     it did before you run it again. Go on with the task until it is done, and answer as it asks.";

/// Gives the credentials of an agent's Copilot CLIs, and starts them.
#[async_trait]
pub(in crate::llm) trait CliSource: Send + Sync {
    /// What another CLI starts with now.
    async fn credentials(&self) -> Result<CopilotCredentials>;
    /// [`Self::credentials`], if the GitHub CLI gives their token.
    async fn gh_credentials(&self) -> Result<Option<CopilotCredentials>>;
    async fn start(&self, creds: CopilotCredentials) -> Result<CopilotBackend>;
}

#[async_trait]
impl CliSource for Profile {
    async fn credentials(&self) -> Result<CopilotCredentials> {
        let profile = self.clone();
        tokio::task::spawn_blocking(move || profile.copilot_credentials()).await?
    }

    async fn gh_credentials(&self) -> Result<Option<CopilotCredentials>> {
        let profile = self.clone();
        let read = move || {
            if !profile.copilot_from_gh()? {
                return Ok(None);
            }
            profile.copilot_credentials().map(Some)
        };
        tokio::task::spawn_blocking(read).await?
    }

    async fn start(&self, creds: CopilotCredentials) -> Result<CopilotBackend> {
        let backend = CopilotBackend::start(creds).await?;
        Ok(backend.of_profile(self.clone()))
    }
}

/// A run that failed, and what another CLI goes on with, if its credentials were refused.
pub(super) struct Failed {
    pub(super) error: anyhow::Error,
    pub(super) left: Option<Box<LeftOff>>,
}

impl From<anyhow::Error> for Failed {
    fn from(error: anyhow::Error) -> Self {
        Self { error, left: None }
    }
}

/// What a run whose credentials were refused leaves to the run that goes on for it.
pub(super) struct LeftOff {
    /// Its session, if it had one.
    pub(super) session: Option<SessionId>,
    /// Its images. They are in `temp`, so they go first.
    pub(super) images: ImageFiles,
    pub(super) temp: Option<TempFolderGuard>,
    /// Its private folder for long outputs, whose files its model was told of.
    pub(super) outputs: Option<PrivateOutputs>,
}

/// Whether `error` says that GitHub no longer takes the CLI's credentials: not that a policy,
/// the quota or the model refuses the run, nor that the network failed.
pub(super) fn refuses_credentials(error: &copilot_sdk::Error) -> bool {
    let field = |name| error.rpc_data().and_then(|data| data.get(name));
    match field("errorType").and_then(Value::as_str) {
        Some("authentication") => return true,
        Some("policy" | "quota" | "rate_limit" | "context_limit" | "session_limits") => {
            return false;
        }
        _ => {}
    }
    let text = error.to_string().to_ascii_lowercase();
    field("statusCode").and_then(Value::as_u64) == Some(401)
        || text.contains("authorization error")
        || text.contains("credentials may be expired or invalid")
}

/// [`refuses_credentials`], of what a request failed with.
pub(super) fn credentials_refused(error: &anyhow::Error) -> bool {
    error.downcast_ref().is_some_and(refuses_credentials)
}

/// Whether `error`, the CLI's reply about a session, says that it has no such session.
pub(super) fn lost_session(error: &copilot_sdk::Error) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    !error.is_transport_failure() && text.contains("session not found")
}

/// How often a session is resumed before its run fails.
pub(super) const RESUME_TRIES: usize = 3;
pub(super) const RESUME_RETRY: Duration = Duration::from_millis(200);

/// The options that resume session `id` with those a new one would get.
pub(super) fn resume_options(id: SessionId, new: CreateSessionOptions) -> ResumeSessionOptions {
    let mut options = ResumeSessionOptions::new(id);
    options.model = new.model;
    options.system_message = new.system_message;
    options.working_directory = new.working_directory;
    options.tools = new.tools;
    options.permissions = new.permissions;
    options.hooks = new.hooks;
    options.mcp = new.mcp;
    options.policy = new.policy;
    options.inference = new.inference;
    options
}

/// How often the history of a resumed session is asked for before its run fails.
const HISTORY_TRIES: usize = 3;
const HISTORY_RETRY: Duration = Duration::from_millis(200);

/// Whether the resumed `session` has its task's message already. An error doesn't say that it
/// hasn't: sent again, the task could do its work twice.
pub(super) async fn was_asked(session: &Session) -> Result<bool> {
    let mut tries = 1;
    loop {
        match session.get_raw_events().await {
            Ok(events) => return Ok(events.iter().any(|event| event["type"] == "user.message")),
            Err(_) if tries < HISTORY_TRIES => {
                tries += 1;
                tokio::time::sleep(HISTORY_RETRY).await;
            }
            Err(error) => {
                return Err(error).context("reading what the resumed Copilot session was asked");
            }
        }
    }
}

/// Says why the GitHub CLI didn't give the token (`why`) before a request that failed.
fn note_unread(why: Option<&anyhow::Error>) {
    if let Some(why) = why {
        eprintln!("  copilot: its token couldn't be read from the GitHub CLI again: {why:#}");
    }
}

/// Why there is no other CLI.
enum NoOther {
    /// The credentials don't come from the GitHub CLI, so none can be newer.
    NotFromGh,
    Unread(anyhow::Error),
    NotStarted(anyhow::Error),
}

impl NoOther {
    /// `error`, the refusal of the credentials, with why nothing goes on on another CLI.
    fn told_with(self, error: anyhow::Error) -> anyhow::Error {
        let (what, why) = match self {
            Self::NotFromGh => return error,
            Self::Unread(why) => ("its token couldn't be read from the GitHub CLI again", why),
            Self::NotStarted(why) => (
                "no other CLI started with the token the GitHub CLI gives now",
                why,
            ),
        };
        anyhow!("{error:#} ({what}: {why:#})")
    }
}

impl SdkExecutor {
    /// Another Copilot CLI with `creds`. It must be signed in to the agent's account.
    async fn start_copilot(
        &self,
        source: &dyn CliSource,
        creds: CopilotCredentials,
    ) -> Result<CopilotBackend> {
        let backend = source.start(creds).await?;
        let account = (Provider::Copilot, backend.account().await?);
        if !self.accounts.contains(&account) {
            let account = account.1;
            bail!("Copilot is signed in as {account} now; restart the agent to use it");
        }
        Ok(backend)
    }

    /// Its Copilot CLI, or another one if that is frozen or this machine's tools changed.
    async fn working_copilot(&self) -> Result<Arc<CopilotBackend>> {
        let copilot = self.copilot.as_ref().context("Copilot isn't enabled")?;
        let start = || async {
            let source = self.copilot_source.as_deref();
            let source = source.context("no profile to start it with")?;
            let creds = source.credentials().await?;
            let backend = self.start_copilot(source, creds).await?;
            eprintln!("  copilot: started another CLI, as the last one stopped answering");
            Ok(backend)
        };
        // Starting one is rare and its future large.
        let current = Box::pin(copilot.working(CopilotBackend::is_frozen, start)).await?;
        let (Some(source), Some(look)) = (self.copilot_source.as_deref(), &self.shell_folders)
        else {
            return Ok(current);
        };
        let look = look.clone();
        // It asks programs their version.
        let folders = tokio::task::spawn_blocking(move || look()).await?;
        let with_tools = |_| async move {
            let started = async {
                let creds = source.credentials().await?;
                self.start_copilot(source, creds).await
            };
            match started.await {
                Ok(backend) => {
                    eprintln!("  copilot: started another CLI, as this machine's tools changed");
                    Ok(Some(backend))
                }
                // The run goes on with its CLI's own, or, if it needs a shell and the PowerShell 7
                // among them is gone, is refused.
                Err(why) => {
                    eprintln!("  copilot: no CLI started with this machine's new tools: {why:#}");
                    Ok(None)
                }
            }
        };
        let lacks_tools = |cli: &CopilotBackend| !cli.has_tools(&folders);
        Box::pin(copilot.renewed(lacks_tools, with_tools)).await
    }

    /// Its Copilot CLI for a new run: another one if it is frozen, or if the GitHub CLI gives
    /// another token than it started with. If gh gives none, the CLI stays, and why comes with
    /// it, to be told if the run fails.
    async fn current_copilot(&self) -> Result<(Arc<CopilotBackend>, Option<anyhow::Error>)> {
        let current = self.working_copilot().await?;
        let Some(source) = &self.copilot_source else {
            return Ok((current, None));
        };
        match source.gh_credentials().await {
            Ok(Some(creds)) if !current.started_with(&creds) => {}
            Ok(_) => return Ok((current, None)),
            Err(why) => return Ok((current, Some(why))),
        }
        match Box::pin(self.replace_copilot(None)).await {
            Ok(next) => Ok((next, None)),
            Err(NoOther::NotFromGh) => Ok((current, None)),
            Err(NoOther::Unread(why)) => Ok((current, Some(why))),
            Err(NoOther::NotStarted(why)) => {
                eprintln!("  copilot: no CLI started with the renewed token: {why:#}");
                Ok((current, None))
            }
        }
    }

    /// The CLI with the token the GitHub CLI gives now: the current one if it has it and isn't
    /// `refused`, the one a run's credentials were refused on; else another one, which the runs
    /// that wait for it here share.
    async fn replace_copilot(
        &self,
        refused: Option<&Arc<CopilotBackend>>,
    ) -> Result<Arc<CopilotBackend>, NoOther> {
        let (Some(copilot), Some(source)) = (&self.copilot, self.copilot_source.as_deref()) else {
            return Err(NoOther::NotFromGh);
        };
        let _replacing = copilot.replacing.lock().await;
        let current = copilot.get();
        let usable =
            !current.is_frozen() && refused.is_none_or(|refused| !Arc::ptr_eq(refused, &current));
        if refused.is_some() {
            crate::gh_auth::refused();
        }
        // Read only now: a token from before the wait may be older than the current CLI's.
        let creds = match source.gh_credentials().await {
            Ok(Some(creds)) => creds,
            Ok(None) => return Err(NoOther::NotFromGh),
            // Another run's CLI, started since this one's was refused.
            Err(_) if usable && refused.is_some() => return Ok(current),
            Err(why) => return Err(NoOther::Unread(why)),
        };
        if usable && current.started_with(&creds) {
            return Ok(current);
        }
        let next = self.start_copilot(source, creds).await;
        let next = Arc::new(next.map_err(NoOther::NotStarted)?);
        *copilot.current.write().unwrap() = next.clone();
        eprintln!("  copilot: started another CLI with the token the GitHub CLI gives now");
        Ok(next)
    }

    /// What `ask` gets of its Copilot CLI for a new run or for its owner: asked once more of
    /// another one if GitHub refuses the CLI's credentials. If it refuses the other's too, it
    /// fails as it did at first.
    pub(in crate::llm) async fn ask_copilot<T, F>(
        &self,
        ask: impl Fn(Arc<CopilotBackend>) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let (copilot, unread) = self.current_copilot().await?;
        let error = match ask(copilot.clone()).await {
            Err(error) if credentials_refused(&error) => error,
            answered => return answered.inspect_err(|_| note_unread(unread.as_ref())),
        };
        let next = match Box::pin(self.replace_copilot(Some(&copilot))).await {
            Ok(next) => next,
            Err(none) => return Err(none.told_with(error)),
        };
        match ask(next).await {
            Err(again) if credentials_refused(&again) => Err(error),
            answered => answered,
        }
    }

    /// Runs `task` on its Copilot CLI, and goes on once on another one if GitHub refuses the
    /// CLI's credentials. If it refuses the other's too, the run fails as it did at first.
    pub(in crate::llm) async fn run_on_copilot(
        &self,
        task: &LlmTask,
        ctx: &TaskContext,
        allowed: &[String],
        activity: Option<&ActivityReporter>,
    ) -> Result<Ran> {
        let run = async |copilot: &CopilotBackend, left| {
            Box::pin(copilot.run_from(
                task,
                ctx.access,
                &ctx.workspace,
                &ctx.mcp,
                allowed,
                activity,
                ctx.sessions.as_ref(),
                ctx.timing.as_ref(),
                left,
            ))
            .await
        };
        let (copilot, unread) = self.current_copilot().await?;
        let (error, left) = match run(&copilot, None).await {
            Ok(ran) => return Ok(ran),
            Err(Failed {
                error,
                left: Some(left),
            }) => (error, left),
            Err(failed) => {
                note_unread(unread.as_ref());
                return Err(failed.error);
            }
        };
        let next = match Box::pin(self.replace_copilot(Some(&copilot))).await {
            Ok(next) => next,
            Err(none) => return Err(none.told_with(error)),
        };
        // The refused CLI ends once no other run is on it.
        drop(copilot);
        if let Some(activity) = activity {
            activity.calls_ended();
        }
        eprintln!("  copilot: a run goes on on another CLI, as its credentials were refused");
        match run(&next, Some(left)).await {
            Ok(ran) => Ok(ran),
            Err(Failed { left: Some(_), .. }) => Err(error),
            Err(failed) => Err(failed.error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use serde_json::json;

    use super::*;
    use crate::gh_auth::GhCli;
    use crate::gh_auth::expiring_gh::ExpiringGh;
    use crate::llm::copilot::fake_cli::{FAILS_AT_LENGTH, FakeCli, GitHub, HOLDS, SEES, SEES_TOO};
    use crate::llm::copilot::granted_folders;
    use crate::llm::policy::tools::FoundTool;
    use crate::llm::policy::{PRIVATE_OUTPUTS, temp_folder};
    use crate::llm::sandbox_notice::FIRST_WORDS;
    use crate::llm::{Access, Executor};
    use crate::mcp::McpServer;

    const HOST: &str = "github.com";
    const LOGIN: &str = "octo";
    const HOUR: u64 = 3600;
    const REFUSED: &str = "Copilot task failed: Authorization error. \
                           Your credentials may be expired or invalid.";

    /// An agent's fake CLIs, with the token a fake gh gives or, without one, always the same.
    struct Source {
        gh: Option<GhCli>,
        github: GitHub,
        folder: PathBuf,
        /// The Copilot home of its CLIs.
        home: PathBuf,
        /// The tokens of the CLIs it started, in order.
        started: Mutex<Vec<String>>,
        /// Whether none starts any more.
        broken: AtomicBool,
        /// The folders of the tools its machine has for its models' shells now, the PowerShell 7
        /// first, then a Node.js, a Python and its `python3`: none, as off Windows, unless the
        /// agent [`Agent::on_windows`] is told of some.
        tools: Arc<Mutex<Vec<PathBuf>>>,
        /// The one of them that the sandbox may not be granted while a CLI starts.
        refused: Mutex<Option<PathBuf>>,
        windows: AtomicBool,
    }

    #[async_trait]
    impl CliSource for Source {
        async fn credentials(&self) -> Result<CopilotCredentials> {
            let token = match &self.gh {
                Some(gh) => gh.token(HOST, LOGIN).await?.into_string(),
                None => "a token of its own".to_owned(),
            };
            Ok(CopilotCredentials {
                token,
                host: HOST.to_owned(),
                home: self.home.clone(),
            })
        }

        async fn gh_credentials(&self) -> Result<Option<CopilotCredentials>> {
            match &self.gh {
                Some(_) => self.credentials().await.map(Some),
                None => Ok(None),
            }
        }

        async fn start(&self, creds: CopilotCredentials) -> Result<CopilotBackend> {
            if self.broken.load(Ordering::SeqCst) {
                bail!("the Copilot CLI is gone");
            }
            self.started.lock().unwrap().push(creds.token.clone());
            // Long enough that runs that need another CLI at once would each start one.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let folder = self.folder.clone();
            let cli = FakeCli::signed_in(folder, &creds.token, &self.github);
            let mut backend = cli.in_home(creds.home).backend;
            let mut tools = self.tools.lock().unwrap().clone().into_iter();
            let mut next = || {
                let folder = tools.next()?;
                Some(FoundTool {
                    folder,
                    version: [7, 7, 1],
                    brought: false,
                })
            };
            backend.tools.powershell = next();
            backend.tools.node = next();
            backend.tools.python = next();
            backend.tools.python3 = next().map(|found| found.folder);
            let refused = self.refused.lock().unwrap().clone();
            let mut granted = granted_folders(&backend.tools);
            granted.retain(|folder| Some(folder) != refused.as_ref());
            backend.on_path = backend.tools.first_on_path(&granted);
            let powershell = backend.tools.powershell.as_ref();
            backend.powershell = powershell.map(|found| found.folder.join("pwsh.exe"));
            backend.needs_powershell = self.windows.load(Ordering::SeqCst);
            Ok(backend)
        }
    }

    /// An agent whose Copilot CLI is signed in through a fake gh.
    struct Agent {
        dir: tempfile::TempDir,
        gh: ExpiringGh,
        github: GitHub,
        source: Arc<Source>,
        executor: Arc<SdkExecutor>,
    }

    impl Agent {
        /// With a sign-in whose token lasts `lifetime` seconds (none: for good), and its first
        /// CLI started; the CLI's token comes from gh if `from_gh`.
        async fn new(lifetime: Option<u64>, from_gh: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let gh = ExpiringGh::new(dir.path());
            gh.sign_in(HOST, LOGIN, lifetime);
            let (program, prefix) = gh.command();
            let cli = GhCli::with_program(program, prefix).with_locks(gh.locks());
            let folder = dir.path().join("work");
            std::fs::create_dir(&folder).unwrap();
            let github = GitHub::default();
            let source = Arc::new(Source {
                gh: from_gh.then_some(cli),
                github: github.clone(),
                folder,
                home: dir.path().join("copilot"),
                started: Mutex::default(),
                broken: AtomicBool::default(),
                tools: Arc::default(),
                refused: Mutex::default(),
                windows: AtomicBool::default(),
            });
            let executor = SdkExecutor::with_source(source.clone()).await;
            Self {
                dir,
                gh,
                github,
                source,
                executor,
            }
        }

        /// One on Windows, whose runs look for the tools their models' shells need.
        async fn on_windows() -> Self {
            let mut agent = Self::new(None, false).await;
            agent.source.windows.store(true, Ordering::SeqCst);
            let tools = agent.source.tools.clone();
            let look = move || tools.lock().unwrap().clone();
            Arc::get_mut(&mut agent.executor).unwrap().shell_folders = Some(Arc::new(look));
            agent
        }

        /// The machine's tools are in `folders` from now on, a PowerShell 7 in the first, and no
        /// more where they were.
        fn has_tools(&self, folders: &[&str]) {
            let mut tools = self.source.tools.lock().unwrap();
            for gone in tools.drain(..) {
                std::fs::remove_dir_all(gone).unwrap();
            }
            for folder in folders {
                let folder = self.dir.path().join(folder);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("pwsh.exe"), "").unwrap();
                tools.push(folder);
            }
        }

        fn folder(&self) -> &Path {
            &self.source.folder
        }

        async fn run(&self, prompt: &str) -> Result<String> {
            self.run_at(Access::ReadOnly, prompt).await
        }

        async fn run_at(&self, access: Access, prompt: &str) -> Result<String> {
            let task = LlmTask::new(Provider::Copilot, prompt);
            let ctx = TaskContext::new(access, self.folder());
            let ran = self.executor.execute(&task, &ctx).await;
            ran.map(|ran| ran.output)
        }

        async fn fails(&self, prompt: &str) -> String {
            format!("{:#}", self.run(prompt).await.unwrap_err())
        }

        fn started(&self) -> Vec<String> {
            self.source.started.lock().unwrap().clone()
        }

        fn token(&self) -> String {
            self.gh.kept_token(HOST, LOGIN)
        }

        /// The token expires: GitHub takes it no more, and gh renews it when it is asked.
        fn expire(&self) {
            self.github.refuse(&self.token());
            self.gh.pass(HOUR);
        }

        /// Signs in again once the first CLI was asked for a session or the models `times`
        /// times, and lets go what GitHub holds.
        async fn sign_in_after(&self, times: usize) {
            let first = self.started()[0].clone();
            until(|| self.github.opened(&first).len() == times).await;
            self.gh.sign_in(HOST, LOGIN, None);
            self.github.let_go();
        }
    }

    /// Waits, as long as a busy machine may take, until `done`.
    async fn until(done: impl Fn() -> bool) {
        let wait = async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(60), wait).await;
        waited.expect("it never happened");
    }

    /// #4895: a CLI's `PATH` is fixed when it starts, so one from before the tools came can't
    /// give them to a new run's shell, nor one from before they moved to a folder that the
    /// sandbox reads instead.
    #[tokio::test]
    async fn runs_after_new_tools_came_get_another_cli_and_the_one_under_way_keeps_its_own() {
        let agent = Agent::on_windows().await;
        agent.run("nothing changed").await.unwrap();
        assert_eq!(agent.started().len(), 1);

        let prompt = format!("mend the roof {HOLDS}");
        let meanwhile = async {
            until(|| agent.github.asked().len() == 2).await;
            agent.has_tools(&["tools/powershell/7.7.1"]);
            assert_eq!(agent.run("paint the door").await.unwrap(), "done");
            assert_eq!(agent.started().len(), 2);
            agent.github.let_go();
        };
        let (ran, ()) = tokio::join!(agent.run(&prompt), meanwhile);
        assert_eq!(ran.unwrap(), "done");
        assert_eq!(agent.github.asked().len(), 3, "it wasn't asked again");
        agent.run("the other one stays").await.unwrap();
        assert_eq!(agent.started().len(), 2);

        // The owner installed one for all users.
        agent.has_tools(&["Program Files/PowerShell/7"]);
        agent.run("sweep the yard").await.unwrap();
        assert_eq!(agent.started().len(), 3);
    }

    /// Issue #4894: where no `python3` could be made when a CLI started, its `PATH` has none.
    #[tokio::test]
    async fn a_run_after_the_python3_of_the_same_python_came_gets_another_cli_once() {
        let agent = Agent::on_windows().await;
        let mut tools = vec!["PowerShell/7", "nodejs", "Python313"];
        for (python3, started) in [(None, 2), (Some("tools/python3/1"), 3)] {
            tools.extend(python3);
            agent.has_tools(&tools);
            for prompt in ["mend the roof", "paint the door"] {
                agent.run(prompt).await.unwrap();
                assert_eq!(agent.started().len(), started, "{python3:?}");
            }
        }
    }

    /// Issue #4894: the `PATH` of a CLI that started while the sandbox couldn't be granted Python's
    /// folder stays without it, whatever may be granted by now.
    #[tokio::test]
    async fn a_run_after_the_same_python_came_to_be_granted_gets_another_cli_once() {
        let agent = Agent::on_windows().await;
        agent.has_tools(&["PowerShell/7", "nodejs", "Python313", "tools/python3/1"]);
        let python = agent.dir.path().join("Python313");
        std::fs::write(python.join("python.exe"), "").unwrap();
        let runs_python = || {
            let copilot = agent.executor.copilot.as_ref().unwrap();
            copilot.get().runs_python()
        };

        *agent.source.refused.lock().unwrap() = Some(python);
        agent.run("mend the roof").await.unwrap();
        assert_eq!(agent.started().len(), 2);
        assert!(!runs_python(), "it isn't on its PATH");

        *agent.source.refused.lock().unwrap() = None;
        for prompt in ["paint the door", "sweep the yard"] {
            agent.run(prompt).await.unwrap();
            assert_eq!(agent.started().len(), 3);
            assert!(runs_python());
        }
    }

    /// #4895: a Copilot CLI without a `pwsh` on its `PATH` starts Windows PowerShell 5.1. No run
    /// gets that for its shell, whatever happened since its task was taken.
    #[tokio::test]
    async fn a_run_with_a_shell_is_refused_without_powershell_7_and_a_read_only_one_goes_on() {
        let agent = Agent::on_windows().await;
        agent.has_tools(&["tools/powershell/7.7.1"]);
        let edits = async |prompt| agent.run_at(Access::Full, prompt).await;
        assert_eq!(edits("mend the roof").await.unwrap(), "done");

        let refused = async |prompt| {
            let asked = agent.github.asked().len();
            let error = edits(prompt).await.unwrap_err();
            assert_eq!(crate::audit::refused_by(&error), Some("powershell"));
            let said = format!("{error:#}");
            assert!(said.contains("has no PowerShell 7"), "{said}");
            assert_eq!(agent.github.asked().len(), asked, "no model was asked");
        };
        // No other CLI starts as it goes: the one there is would start Windows PowerShell.
        agent.source.broken.store(true, Ordering::SeqCst);
        agent.has_tools(&[]);
        refused("it is gone, and the CLI isn't").await;
        assert_eq!(agent.started().len(), 2);
        agent.source.broken.store(false, Ordering::SeqCst);
        refused("it is gone").await;
        assert_eq!(agent.started().len(), 3);
        assert_eq!(agent.run("look at the roof").await.unwrap(), "done");
        let edits_only = agent.run_at(Access::WorkspaceWrite, "write").await;
        assert_eq!(edits_only.unwrap(), "done", "it has no shell");

        // It is back, but no CLI starts with it.
        agent.has_tools(&["tools/powershell/7.7.1"]);
        agent.source.broken.store(true, Ordering::SeqCst);
        refused("the CLI there is has none").await;
        assert_eq!(agent.run("look again").await.unwrap(), "done");
        agent.source.broken.store(false, Ordering::SeqCst);
        assert_eq!(edits("mend it now").await.unwrap(), "done");
    }

    /// #4895: the sandbox lets a model's shell read the tools on its CLI's `PATH`, not newer ones
    /// that no CLI started with.
    #[tokio::test]
    async fn a_run_on_a_cli_from_before_new_tools_came_is_granted_that_clis_own() {
        let agent = Agent::on_windows().await;
        agent.has_tools(&["tools/powershell/7.7.1"]);
        let granted = async |prompt| {
            let ran = agent.run_at(Access::Full, prompt).await;
            assert_eq!(ran.unwrap(), "done");
            let opened = agent.github.saves();
            let sandbox = opened.last().unwrap().sandbox.to_string();
            ["7.7.1", "7.8.0"].map(|version| sandbox.contains(version))
        };
        assert_eq!(granted("mend the roof").await, [true, false]);

        let newer = agent.dir.path().join("PowerShell").join("7.8.0");
        std::fs::create_dir_all(&newer).unwrap();
        std::fs::write(newer.join("pwsh.exe"), "").unwrap();
        *agent.source.tools.lock().unwrap() = vec![newer];
        agent.source.broken.store(true, Ordering::SeqCst);
        assert_eq!(granted("no other CLI starts").await, [true, false]);
        agent.source.broken.store(false, Ordering::SeqCst);
        assert_eq!(granted("another one starts").await, [false, true]);
    }

    /// #4634: the expired token's CLI gets no message, and the agent isn't restarted.
    #[tokio::test]
    async fn a_run_after_the_token_expired_works_without_a_restart() {
        let agent = Agent::new(Some(HOUR), true).await;
        assert_eq!(agent.run("first").await.unwrap(), "done");
        let old = agent.token();
        agent.expire();
        assert_eq!(agent.run("second").await.unwrap(), "done");
        let new = agent.token();
        assert_ne!(old, new);
        assert_eq!(agent.started(), [old.clone(), new.clone()]);
        let asked = agent.github.asked();
        let asked: Vec<_> = asked.iter().map(|m| m.token.as_str()).collect();
        assert_eq!(asked, [old, new]);
    }

    #[tokio::test]
    async fn a_cli_whose_token_is_near_its_expiry_is_replaced_before_the_run() {
        let agent = Agent::new(Some(HOUR), true).await;
        let old = agent.token();
        agent.gh.pass(HOUR / 2);
        agent.run("while it lasts").await.unwrap();
        assert_eq!(agent.started(), [old.as_str()]);

        // GitHub still takes the old token.
        agent.gh.pass(HOUR / 2 - 30);
        agent.run("near its end").await.unwrap();
        let new = agent.token();
        assert_eq!(agent.started(), [old.as_str(), new.as_str()]);
        assert_eq!(agent.github.asked()[1].token, new);
        until(|| agent.github.closed() == BTreeSet::from([old.clone()])).await;
    }

    /// The run goes on in its session, without its task again; or, if that is gone,
    /// from the start in the same folder; or, refused before it had a session, with a first one.
    #[tokio::test]
    async fn a_token_refused_in_the_middle_of_a_run_is_recovered_once() {
        let prompt = format!("mend the roof {HOLDS}");
        for (resumes, methods) in [
            (true, &["session.resume"][..]),
            (false, &["session.resume", "session.create"][..]),
        ] {
            let agent = Agent::new(Some(HOUR), true).await;
            let old = agent.token();
            let renew = async {
                until(|| agent.github.asked().len() == 1).await;
                if !resumes {
                    agent.github.lose_sessions();
                }
                agent.expire();
                agent.github.let_go();
            };
            let (ran, ()) = tokio::join!(agent.run(&prompt), renew);
            assert_eq!(ran.unwrap(), "done");
            let new = agent.token();
            assert_eq!(agent.started(), [old, new.clone()]);
            assert_eq!(agent.github.opened(&new), methods);
            let asked = agent.github.asked();
            assert_eq!(asked.len(), 2);
            assert_eq!(asked[0].session == asked[1].session, resumes);
            assert_eq!(asked[0].folder.as_deref(), agent.folder().to_str());
            assert_eq!(asked[0].folder, asked[1].folder);
            if resumes {
                assert_eq!(asked[1].prompt, GO_ON);
            } else {
                assert!(asked[1].prompt.contains("mend the roof"));
                assert_eq!(asked[0].prompt, asked[1].prompt);
            }
        }

        let agent = Agent::new(None, true).await;
        agent.github.refuse_sessions(&agent.token());
        // GitHub takes the new token, which gh has only once the run was refused.
        let renew = async {
            until(|| !agent.github.opened(&agent.started()[0]).is_empty()).await;
            agent.gh.sign_in(HOST, LOGIN, None);
            agent.github.let_go();
        };
        let (ran, ()) = tokio::join!(agent.run("paint the door"), renew);
        assert_eq!(ran.unwrap(), "done");
        assert_eq!(agent.github.opened(&agent.token()), ["session.create"]);
        assert_eq!(agent.github.asked().len(), 1);
    }

    /// Issue #4915: once per session, as one that is resumed has it already. Only a session with
    /// a shell gets it, and only one with the checks' server is told of `run_check`.
    #[tokio::test]
    async fn a_session_with_a_shell_is_told_once_what_the_runtimes_sandbox_text_is_worth() {
        let told = |prompt: &str| prompt.matches(FIRST_WORDS).count();
        for (access, checks, lost, notes) in [
            (Access::Full, true, false, [1, 0]),
            (Access::Full, false, true, [1, 1]),
            (Access::WorkspaceWrite, true, false, [0, 0]),
        ] {
            let agent = Agent::new(Some(HOUR), true).await;
            let task = LlmTask::new(Provider::Copilot, format!("mend the roof {HOLDS}"));
            let mut ctx = TaskContext::new(access, agent.folder());
            if checks {
                let server = McpServer::remote("http://127.0.0.1:1234/mcp", false);
                let name = crate::checks_mcp::SERVER.to_owned();
                ctx.mcp.insert(name, server);
            }
            let renew = async {
                until(|| agent.github.asked().len() == 1).await;
                if lost {
                    agent.github.lose_sessions();
                }
                agent.expire();
                agent.github.let_go();
            };
            let (ran, ()) = tokio::join!(agent.executor.execute(&task, &ctx), renew);
            assert_eq!(ran.unwrap().output, "done");
            let asked = agent.github.asked();
            let counts: Vec<_> = asked.iter().map(|asked| told(&asked.prompt)).collect();
            assert_eq!(counts, notes, "{access}");
            assert_eq!(asked[0].session == asked[1].session, !lost, "{access}");
            let of_tool = asked[0].prompt.contains("runs with `run_check`");
            assert_eq!(of_tool, access == Access::Full && checks, "{access}");
        }
    }

    /// Issue #4836: a step's session saves long outputs in the same private folder when it is
    /// created and when it is resumed, and its shell's sandbox grants it both times. A script that
    /// its model runs can put a link in place of its temp folder meanwhile, and nothing is written
    /// where the link leads.
    #[tokio::test]
    async fn a_steps_session_saves_no_long_output_through_a_link_its_model_makes() {
        use crate::llm::policy::tests::link_dir;
        for access in [Access::WorkspaceWrite, Access::Full] {
            let agent = Agent::new(Some(HOUR), true).await;
            let elsewhere = tempfile::tempdir().unwrap();
            std::fs::write(elsewhere.path().join("notes.txt"), "the owner's").unwrap();
            let prompt = format!("mend the roof {HOLDS} {FAILS_AT_LENGTH}");
            let task = LlmTask::new(Provider::Copilot, prompt);
            let ctx = TaskContext::new(access, agent.folder());
            let renew = async {
                until(|| agent.github.asked().len() == 1).await;
                link_dir(elsewhere.path(), &temp_folder(agent.folder()));
                agent.expire();
                agent.github.let_go();
            };
            let (ran, ()) = tokio::join!(agent.executor.execute(&task, &ctx), renew);
            assert_eq!(ran.unwrap().output, "done");

            let saves = agent.github.saves();
            let methods: Vec<_> = saves.iter().map(|saves| saves.method.as_str()).collect();
            assert_eq!(methods, ["session.create", "session.resume"], "{access}");
            let folder = saves[0].folder.clone().unwrap();
            let all = agent.source.home.join(PRIVATE_OUTPUTS);
            assert_eq!(folder.parent(), Some(all.as_path()), "{access}");
            for saves in &saves {
                assert_eq!(saves.folder.as_ref(), Some(&folder), "{access}");
                assert!(saves.made, "{access}");
                let reads = &saves.sandbox["userPolicy"]["filesystem"]["readonlyPaths"];
                let granted = reads
                    .as_array()
                    .is_some_and(|reads| reads.contains(&json!(folder)));
                assert_eq!(granted, access == Access::Full, "{reads}");
            }
            let told = agent.github.told.lock().unwrap().clone();
            assert_eq!(told.len(), 1, "{access}");
            let saved = told[0].saved.clone().unwrap();
            assert_eq!(saved.parent(), Some(folder.as_path()), "{access}");
            assert!(told[0].reads.contains(&(saved, true)), "{access}");
            assert!(!folder.exists(), "{access}");
            let left = std::fs::read_dir(elsewhere.path()).unwrap();
            let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
            assert_eq!(left, ["notes.txt"], "{access}");
        }
    }

    /// Issue #4836: a session that may only read its workspace leaves nothing there, neither
    /// created, nor resumed, nor started again as its first one is gone. It saves a long output
    /// in the same private folder all along, which its model may read, and which goes with the
    /// run. If the folder can't be made, no file is saved, and its model is told that the output
    /// was cut.
    #[tokio::test]
    async fn a_read_only_session_leaves_nothing_in_its_workspace_created_or_resumed() {
        const CREATED: &str = "session.create";
        const RESUMED: &str = "session.resume";
        for (lost, blocked) in [(false, false), (true, false), (false, true)] {
            let agent = Agent::new(Some(HOUR), true).await;
            std::fs::write(agent.folder().join("notes.txt"), "the owner's").unwrap();
            let all = agent.source.home.join(PRIVATE_OUTPUTS);
            if blocked {
                std::fs::create_dir_all(&agent.source.home).unwrap();
                std::fs::write(&all, "in the way").unwrap();
            }
            let renew = async {
                until(|| agent.github.asked().len() == 1).await;
                if lost {
                    agent.github.lose_sessions();
                }
                agent.expire();
                agent.github.let_go();
            };
            let prompt = format!("review it {HOLDS} {FAILS_AT_LENGTH}");
            let (ran, ()) = tokio::join!(agent.run(&prompt), renew);
            assert_eq!(ran.unwrap(), "done");

            let left = std::fs::read_dir(agent.folder()).unwrap();
            let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
            assert_eq!(left, ["notes.txt"]);
            let saves = agent.github.saves();
            let methods: Vec<_> = saves.iter().map(|saves| saves.method.as_str()).collect();
            let opened = [CREATED, RESUMED, CREATED];
            assert_eq!(methods, opened[..if lost { 3 } else { 2 }]);
            let told = agent.github.told.lock().unwrap().clone();
            assert_eq!(told.len(), 1);
            if blocked {
                assert!(saves.iter().all(|saves| saves.folder.is_none()));
                assert_eq!(told[0].saved, None);
                assert!(told[0].output.contains("[Proofkin cut this output: "));
                continue;
            }
            let folder = saves[0].folder.clone().unwrap();
            assert_eq!(folder.parent(), Some(all.as_path()));
            for saves in &saves {
                assert_eq!(saves.folder.as_ref(), Some(&folder));
                assert!(saves.made);
            }
            let saved = told[0].saved.clone().unwrap();
            assert_eq!(saved.parent(), Some(folder.as_path()));
            assert!(told[0].reads.contains(&(saved, true)));
            assert!(!folder.exists());
        }
    }

    /// A resumed session whose history can't be read may have the task already.
    #[tokio::test]
    async fn a_resumed_run_gets_its_task_again_only_if_its_history_says_it_hasnt_it() {
        for (failures, goes_on) in [(1, true), (usize::MAX, false)] {
            let agent = Agent::new(Some(HOUR), true).await;
            let renew = async {
                until(|| agent.github.asked().len() == 1).await;
                agent.github.fail_histories(failures);
                agent.expire();
                agent.github.let_go();
            };
            let prompt = format!("mend the roof {HOLDS}");
            let (ran, ()) = tokio::join!(agent.run(&prompt), renew);
            let asked = agent.github.asked();
            if goes_on {
                assert_eq!(ran.unwrap(), "done");
                assert_eq!(asked.len(), 2);
                assert_eq!(asked[1].prompt, GO_ON);
            } else {
                let error = format!("{:#}", ran.unwrap_err());
                let told = "reading what the resumed Copilot session was asked: ";
                assert!(error.starts_with(told), "{error}");
                assert_eq!(asked.len(), 1);
            }
        }
    }

    /// The session is still there, with what the task did, so the task isn't given to another.
    #[tokio::test]
    async fn a_session_that_cant_be_resumed_for_now_never_starts_its_task_again() {
        for (failures, resumes, goes_on) in [(1, 2, true), (usize::MAX, RESUME_TRIES, false)] {
            let agent = Agent::new(Some(HOUR), true).await;
            let renew = async {
                until(|| agent.github.asked().len() == 1).await;
                agent.github.fail_resumes(failures);
                agent.expire();
                agent.github.let_go();
            };
            let prompt = format!("mend the roof {HOLDS}");
            let (ran, ()) = tokio::join!(agent.run(&prompt), renew);
            let opened = agent.github.opened(&agent.token());
            assert_eq!(opened, vec!["session.resume"; resumes]);
            let asked = agent.github.asked();
            if goes_on {
                assert_eq!(ran.unwrap(), "done");
                assert_eq!(asked.len(), 2);
                assert_eq!(asked[1].prompt, GO_ON);
            } else {
                let error = format!("{:#}", ran.unwrap_err());
                let told = "resuming the Copilot session: ";
                assert!(error.starts_with(told), "{error}");
                assert_eq!(asked.len(), 1);
            }
        }
    }

    #[tokio::test]
    async fn a_session_is_resumed_without_the_effort_its_model_refuses() {
        let agent = Agent::new(Some(HOUR), true).await;
        let mut task = LlmTask::new(Provider::Copilot, format!("mend the roof {HOLDS}"));
        task.effort = Some("high".to_owned());
        let ctx = TaskContext::new(Access::ReadOnly, agent.folder());
        let renew = async {
            until(|| agent.github.asked().len() == 1).await;
            agent.github.refuse_efforts();
            agent.expire();
            agent.github.let_go();
        };
        let (ran, ()) = tokio::join!(agent.executor.execute(&task, &ctx), renew);
        assert_eq!(ran.unwrap().output, "done");
        let opened = agent.github.opened(&agent.token());
        assert_eq!(opened, ["session.resume", "session.resume"]);
        assert_eq!(agent.github.asked()[1].prompt, GO_ON);
    }

    /// The first CLI's list is refused, so only the other one's says which tier that is.
    #[tokio::test]
    async fn a_run_whose_models_list_is_refused_keeps_its_context_window() {
        let agent = Agent::new(None, true).await;
        let old = agent.token();
        agent.github.refuse(&old);
        let mut task = LlmTask::new(Provider::Copilot, "paint the door");
        task.model = Some(SEES_TOO.to_owned());
        task.context_window = Some("max".to_owned());
        let ctx = TaskContext::new(Access::ReadOnly, agent.folder());
        let (ran, ()) = tokio::join!(agent.executor.execute(&task, &ctx), agent.sign_in_after(1));
        let context = ran.unwrap().context.unwrap();
        assert_eq!(context.tier.as_deref(), Some("long_context"));
        assert_eq!(agent.github.opened(&old), ["models.list"]);
        let opened = agent.github.opened(&agent.token());
        assert_eq!(opened, ["models.list", "session.create"]);
        assert_eq!(agent.github.asked().len(), 1);
    }

    #[tokio::test]
    async fn a_token_refused_once_the_model_ran_at_its_own_effort_is_recovered() {
        let agent = Agent::new(None, true).await;
        agent.github.refuse_efforts();
        agent.github.refuse_sessions(&agent.token());
        let mut task = LlmTask::new(Provider::Copilot, "paint the door");
        task.effort = Some("high".to_owned());
        let ctx = TaskContext::new(Access::ReadOnly, agent.folder());
        let (ran, ()) = tokio::join!(agent.executor.execute(&task, &ctx), agent.sign_in_after(2));
        assert_eq!(ran.unwrap().output, "done");
        assert_eq!(agent.started().len(), 2);
        assert_eq!(agent.github.asked().len(), 1);
    }

    #[tokio::test]
    async fn a_refused_run_says_why_no_other_cli_started() {
        let agent = Agent::new(None, true).await;
        agent.github.refuse(&agent.token());
        agent.source.broken.store(true, Ordering::SeqCst);
        let told = "no other CLI started with the token the GitHub CLI gives now";
        assert_eq!(
            agent.fails("try").await,
            format!("{REFUSED} ({told}: the Copilot CLI is gone)")
        );
        assert_eq!(agent.github.asked().len(), 1);
    }

    #[tokio::test]
    async fn a_token_refused_for_the_models_is_recovered_once() {
        // For the owner's list.
        let agent = Agent::new(None, true).await;
        agent.github.refuse(&agent.token());
        let (models, ()) = tokio::join!(agent.executor.copilot_models(), agent.sign_in_after(1));
        let models: Vec<_> = models.unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(models, [SEES, SEES_TOO]);
        assert_eq!(agent.started().len(), 2);

        // To see whether a run's model takes its images.
        let agent = Agent::new(None, true).await;
        agent.github.refuse(&agent.token());
        let mut task = LlmTask::new(Provider::Copilot, "look");
        task.model = Some(SEES_TOO.to_owned());
        task.images = crate::llm::images::tests::sent();
        let ctx = TaskContext::new(Access::ReadOnly, agent.folder());
        let (ran, ()) = tokio::join!(agent.executor.execute(&task, &ctx), agent.sign_in_after(1));
        let output = ran.unwrap().output;
        assert!(output.starts_with("done: I was given"), "{output}");
        assert_eq!(agent.started().len(), 2);

        // Refused again, as gh has no other token.
        let agent = Agent::new(None, true).await;
        agent.github.refuse(&agent.token());
        agent.github.let_go();
        let error = format!("{:#}", agent.executor.copilot_models().await.unwrap_err());
        assert!(error.contains("Authorization error"), "{error}");
        assert_eq!(agent.started().len(), 2);
    }

    /// The images of a run that starts again on another CLI are still there for its model.
    #[tokio::test]
    async fn a_run_that_starts_again_on_another_cli_keeps_its_images() {
        let agent = Agent::new(None, true).await;
        let old = agent.token();
        let mut task = LlmTask::new(Provider::Copilot, format!("look {HOLDS}"));
        task.model = Some(SEES.to_owned());
        task.images = crate::llm::images::tests::sent();
        let ctx = TaskContext::new(Access::ReadOnly, agent.folder());
        let renew = async {
            until(|| agent.github.asked().len() == 1).await;
            agent.github.lose_sessions();
            agent.github.refuse(&old);
            agent.gh.sign_in(HOST, LOGIN, None);
            agent.github.let_go();
        };
        let (ran, ()) = tokio::join!(agent.executor.execute(&task, &ctx), renew);
        let output = ran.unwrap().output;
        assert!(output.starts_with("done: I was given"), "{output}");
        assert!(!output.contains("(sha256 none)"), "{output}");
    }

    #[tokio::test]
    async fn a_fresh_token_refused_too_fails_with_the_sign_in_error_and_no_further_retry() {
        let agent = Agent::new(Some(HOUR), true).await;
        agent.github.refuse_all(json!({
            "errorType": "authentication",
            "message": "Authorization error. Your credentials may be expired or invalid.",
            "statusCode": 401,
        }));
        assert_eq!(agent.fails("try").await, REFUSED);
        assert_eq!(agent.started().len(), 2);
        assert_eq!(agent.github.asked().len(), 2);
    }

    #[tokio::test]
    async fn a_new_sign_in_is_used_by_the_next_run() {
        let agent = Agent::new(None, true).await;
        agent.run("first").await.unwrap();
        let old = agent.token();
        agent.gh.sign_in(HOST, LOGIN, None);
        let new = agent.token();
        agent.run("second").await.unwrap();
        assert_eq!(agent.started(), [old, new.clone()]);
        assert_eq!(agent.github.asked()[1].token, new);
    }

    #[tokio::test]
    async fn a_run_under_way_finishes_on_its_cli_which_ends_after_it() {
        let agent = Agent::new(Some(HOUR), true).await;
        let old = agent.token();
        let long = format!("a long one {HOLDS}");
        let meanwhile = async {
            until(|| agent.github.asked().len() == 1).await;
            agent.gh.pass(HOUR);
            agent.run("a short one").await.unwrap();
            assert_eq!(agent.started(), [old.clone(), agent.token()]);
            assert_eq!(agent.github.closed(), BTreeSet::new());
            agent.github.let_go();
        };
        let (ran, ()) = tokio::join!(agent.run(&long), meanwhile);
        assert_eq!(ran.unwrap(), "done");
        let asked = agent.github.asked();
        assert_eq!(asked.len(), 2, "the long run was asked once");
        assert_eq!(asked[0].token, old);
        until(|| agent.github.closed() == BTreeSet::from([old.clone()])).await;
    }

    #[tokio::test]
    async fn two_runs_at_once_start_one_new_cli() {
        let agent = Agent::new(Some(HOUR), true).await;
        agent.expire();
        let (one, two) = tokio::join!(agent.run("one"), agent.run("two"));
        assert_eq!((one.unwrap(), two.unwrap()), ("done".into(), "done".into()));
        assert_eq!(agent.started().len(), 2);

        // So do two whose credentials were refused on one CLI.
        let refused = agent.executor.copilot.as_ref().unwrap().get();
        let (one, two) = tokio::join!(
            agent.executor.replace_copilot(Some(&refused)),
            agent.executor.replace_copilot(Some(&refused)),
        );
        let (one, two) = (one.ok().unwrap(), two.ok().unwrap());
        assert!(Arc::ptr_eq(&one, &two) && !Arc::ptr_eq(&one, &refused));
        assert_eq!(agent.started().len(), 3);
    }

    #[tokio::test]
    async fn a_token_that_doesnt_expire_causes_no_replacement() {
        let agent = Agent::new(None, true).await;
        for prompt in ["one", "two"] {
            agent.run(prompt).await.unwrap();
            agent.gh.pass(1000 * HOUR);
        }
        agent.run("three").await.unwrap();
        assert_eq!(agent.started(), [agent.token()]);
    }

    #[tokio::test]
    async fn a_failed_read_from_gh_keeps_a_cli_that_works_and_is_told_only_if_the_run_fails() {
        let agent = Agent::new(Some(HOUR), true).await;
        let old = agent.token();
        agent.gh.pass(HOUR);
        agent.gh.refuse(HOST, LOGIN);
        assert_eq!(agent.run("still fine").await.unwrap(), "done");
        assert_eq!(agent.started(), [old.as_str()]);

        agent.github.refuse(&old);
        let error = agent.fails("no more").await;
        let told = format!("{REFUSED} (its token couldn't be read from the GitHub CLI again: ");
        assert!(error.starts_with(&told), "{error}");
        assert!(!error.contains(&old), "{error}");
        assert_eq!(agent.started(), [old.as_str()]);
        assert_eq!(agent.github.asked().len(), 2);
    }

    #[tokio::test]
    async fn only_an_authorization_error_starts_another_cli() {
        let agent = Agent::new(Some(HOUR), true).await;
        for (kind, status, message) in [
            ("quota", 402, "You have no premium requests left"),
            (
                "policy",
                403,
                "Your organization's policy blocks this request",
            ),
            ("rate_limit", 429, "Too many requests"),
            ("query", 400, "The requested model is not supported"),
            ("query", 502, "Failed to reach the model: fetch failed"),
        ] {
            agent.github.refuse_all(json!({
                "errorType": kind, "message": message, "statusCode": status,
            }));
            let error = agent.fails("try").await;
            // A refused model is told as one.
            let told = format!("Copilot task failed: {message}");
            assert!(error.ends_with(&told), "{error}");
        }
        assert_eq!(agent.started().len(), 1);
        assert_eq!(agent.github.asked().len(), 5);
    }

    #[tokio::test]
    async fn a_token_that_isnt_from_gh_is_not_renewed_and_a_frozen_cli_is_still_replaced() {
        let agent = Agent::new(Some(HOUR), false).await;
        agent.run("first").await.unwrap();
        let first = agent.executor.copilot.as_ref().unwrap().get();
        first.frozen.store(true, Ordering::SeqCst);
        agent.run("second").await.unwrap();
        let token = "a token of its own";
        assert_eq!(agent.started(), [token, token]);

        agent.github.refuse(token);
        assert_eq!(agent.fails("third").await, REFUSED);
        assert_eq!(agent.started().len(), 2);
        assert_eq!(agent.github.asked().len(), 3);
        assert_eq!(agent.gh.report().asked, 0);
        assert!(agent.dir.path().is_dir());
    }
}
