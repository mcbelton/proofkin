//! A lead on this agent (#1813): its turns run with this agent's executor when it serves the
//! session's provider, else with one started for the turn with the profile's own sign-in to
//! Copilot or Claude (see [`crate::plan_draft::signed_in`]), as drafting and the delegated
//! judgment of sign-offs start theirs, and stopped when the turn ends. So a boss that serves
//! no tasks (no `--providers`) still runs its lead with its own account. Starting one doesn't
//! make this agent serve peers' tasks: what its hello offers them is its own executor's alone.

use super::*;
use crate::llm::{ExecutorConfig, SdkExecutor};

/// The providers whose tasks reach the lead tools.
const LEADS: [Provider; 2] = [Provider::Copilot, Provider::Claude];

/// The providers a lead runs with on this agent: those of [`LEADS`] its executor serves or
/// `profile` is signed in to.
pub(super) fn providers(s: &Shared, profile: &Profile) -> Vec<Provider> {
    let own = s
        .executor
        .as_ref()
        .map(|e| e.providers())
        .unwrap_or_default();
    let signed_in = crate::plan_draft::signed_in(profile);
    LEADS
        .into_iter()
        .filter(|p| own.contains(p) || signed_in.contains(p))
        .collect()
}

/// Why a lead's turn can't run on this agent with `provider`, and how to sign in to it.
pub(super) fn refusal(profile: &Profile, provider: Provider) -> String {
    format!(
        "this agent doesn't run {provider} and profile '{}' isn't signed in to it, so a lead \
         can't run here with it: {}",
        profile.name,
        profile.login_hint(provider)
    )
}

/// What runs a lead's turn on this agent.
pub(super) enum Runner {
    /// This agent's executor, which serves the session's provider.
    Own(Arc<dyn Executor>),
    /// An executor started for the turn with the profile's sign-in to this provider.
    Start(Provider),
}

impl Runner {
    /// The executor that runs the turn, with the one started for it (to stop when it ends).
    pub(super) async fn executor(self, s: &Shared) -> Result<(Arc<dyn Executor>, Option<Started>)> {
        match self {
            Runner::Own(executor) => Ok((executor, None)),
            Runner::Start(provider) => {
                let profile = s.profile_now();
                let name = profile.name.clone();
                let started = s
                    .develop
                    .starter()
                    .start(profile, provider)
                    .await
                    .with_context(|| format!("starting {provider} with profile '{name}'"))?;
                Ok((started.executor.clone(), Some(started)))
            }
        }
    }
}

/// An executor started for a lead's turn, stopped when the turn ends: by [`Started::stop`],
/// else (the turn was cancelled, deleted or stopped with the agent, which drops it) in the
/// background when it is dropped.
pub(super) struct Started {
    pub(super) executor: Arc<dyn Executor>,
    stop: Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl Started {
    /// `executor`, which `stop` stops.
    pub(super) fn new(
        executor: Arc<dyn Executor>,
        stop: impl Future<Output = ()> + Send + 'static,
    ) -> Self {
        Self {
            executor,
            stop: Some(Box::pin(stop)),
        }
    }

    pub(super) async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            stop.await;
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(stop);
        }
    }
}

/// Starts an executor for lead turns with the profile's own sign-in (tests set a fake).
#[async_trait]
pub(super) trait StartLead: Send + Sync {
    async fn start(&self, profile: Profile, provider: Provider) -> Result<Started>;
}

/// Starts the provider's own instance, as [`crate::ui::factory`]'s drafting does.
pub(super) struct SdkStart;

#[async_trait]
impl StartLead for SdkStart {
    async fn start(&self, profile: Profile, provider: Provider) -> Result<Started> {
        let sdk = SdkExecutor::start(ExecutorConfig {
            providers: vec![provider],
            bridge_script: crate::setup::resolve_bridge(
                crate::profile::env_setting_os("BRIDGE").map(std::path::PathBuf::from),
            ),
            profile,
        })
        .await?;
        Ok(Started::new(sdk.clone(), async move { sdk.stop().await }))
    }
}

/// Whether a lead runs on this agent, as `GET /api/develop/sessions` says in `here`:
/// `available`, its `providers` (see [`providers`]) and the first (`provider`), with the
/// models set for them (`models`), those the profile's accounts offer (`offers`, each with
/// its reasoning efforts) and the lists still loading (`model_lists`). When it doesn't, why
/// (`why`) and the command that signs the profile in to Copilot (`sign_in`).
pub(super) fn view(s: &Shared) -> Value {
    let profile = s.profile_now();
    let providers = providers(s, &profile);
    let Some(&first) = providers.first() else {
        return json!({
            "available": false,
            "providers": [],
            "provider": null,
            "why": format!(
                "profile '{}' isn't signed in to Copilot or Claude, so a lead can't run on this \
                 agent: sign it in, or run the lead on a peer",
                profile.name
            ),
            "sign_in": profile.login_hint(Provider::Copilot),
        });
    };
    let model_lists = super::super::models::list_in_background(s, &profile, &providers);
    let models: crate::models::Models = profile
        .models()
        .into_iter()
        .filter(|(p, _)| providers.contains(p))
        .collect();
    let offers: crate::models::Offers = s
        .agent
        .offers()
        .into_iter()
        .filter(|(p, _)| providers.contains(p))
        .collect();
    json!({
        "available": true,
        "providers": providers,
        "provider": first,
        "models": models,
        "offers": offers,
        "model_lists": model_lists,
    })
}
