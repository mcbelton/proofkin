use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::{Agent, ControlState, ControlStatus, Profile};
use crate::agent::OfferReply;
use crate::agent::peer_accounts::ANSWER_WAIT;
use crate::protocol::ResourceLimits;
use crate::workers::{Supervisor, worker_of};

const COMMAND_WAIT: Duration = Duration::from_secs(8);
/// How long `proofkin peers verify` waits: the peer has [`ANSWER_WAIT`] to prove its account,
/// and GitHub is asked about it.
const VERIFY_WAIT: Duration = Duration::from_secs(ANSWER_WAIT.as_secs() + 40);

#[derive(Deserialize, Serialize)]
struct Command {
    peer: String,
    state: ControlState,
    now: bool,
    expires: u64,
}

/// A limits request for a peer (`proofkin peers limits`), in a `.limits` file.
#[derive(Deserialize, Serialize)]
struct LimitsCommand {
    peer: String,
    limits: ResourceLimits,
    reset: bool,
    expires: u64,
}

/// A request for the connected peers' machines (`proofkin machines`), in a `.machines` file.
#[derive(Deserialize, Serialize)]
struct MachinesCommand {
    expires: u64,
}

/// A request for what the agent's running and resumable work uses, which housekeeping keeps
/// (`proofkin worktrees --clean`), in an `.in-use` file.
#[derive(Deserialize, Serialize)]
struct InUseCommand {
    expires: u64,
}

/// A request to check a peer's GitHub account now (`proofkin peers verify`), in a `.verify`
/// file.
#[derive(Deserialize, Serialize)]
struct VerifyCommand {
    peer: String,
    expires: u64,
}

/// A peer to drop at once and tell (`proofkin peers revoke`), in a `.revoke` file.
#[derive(Deserialize, Serialize)]
struct RevokeCommand {
    peer: iroh::EndpointId,
    expires: u64,
}

/// A peer whose allowlist entry a command changed or removed (`proofkin peers allow`, `peers
/// own`, `peers remove`...), for the running agent to take from the saved allowlist (#2205,
/// #4420), in an `.allowlist` file. It says whose entry changed, never how: that is only in the
/// owner's own file.
#[derive(Deserialize, Serialize)]
struct AllowlistCommand {
    peer: iroh::EndpointId,
    expires: u64,
}

/// Squads `proofkin squad create`, `squad remove` or `worker remove` changed, for the running
/// agent to take from the saved ones (#4420), in a `.squads` file.
#[derive(Deserialize, Serialize)]
struct SquadsCommand {
    /// The worker that was deleted (see [`Agent::take_saved_squads`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gone: Option<String>,
    expires: u64,
}

/// Shares `proofkin share reviews` changed, for the running agent to take as they are saved
/// and tell its connected peers (#4770), in a `.shares` file; it answers with what `peers` say
/// of the reviews of `repo` it offers them.
#[derive(Deserialize, Serialize)]
struct SharesCommand {
    repo: String,
    peers: Vec<String>,
    expires: u64,
}

/// How long the running agent waits for its peers to say whether they use its reviews, within
/// [`COMMAND_WAIT`]: one of an earlier release never does.
const REVIEW_REPLY_WAIT: Duration = Duration::from_secs(4);

/// How long `proofkin peers revoke` waits for the running agent to tell the peer.
const REVOKE_WAIT: Duration = Duration::from_secs(30);

fn inbox(profile: &Profile) -> PathBuf {
    profile.dir.join("peer-control-requests")
}

/// Leaves `command` in the running profile's inbox in a file ending in `.kind`, and waits
/// up to `wait` for the agent's reply.
async fn ask_running<Reply: DeserializeOwned>(
    profile: &Profile,
    kind: &str,
    command: &impl Serialize,
    wait: Duration,
) -> Result<Reply> {
    ask_running_for(profile, kind, command, wait).await
}

/// Like [`ask_running`], waiting up to `wait`.
async fn ask_running_for<Reply: DeserializeOwned>(
    profile: &Profile,
    kind: &str,
    command: &impl Serialize,
    wait: Duration,
) -> Result<Reply> {
    ensure!(
        profile.is_running(),
        "profile '{}' is not running",
        profile.name
    );
    let file = inbox(profile).join(uuid::Uuid::new_v4().to_string());
    let request = file.with_extension(kind);
    let reply = file.with_extension("reply");
    crate::store::write_atomic_private(&request, &serde_json::to_vec(command)?)?;
    let result = tokio::time::timeout(wait, async {
        loop {
            match fs::read(&reply) {
                Ok(bytes) => {
                    break serde_json::from_slice::<std::result::Result<Reply, String>>(&bytes)
                        .context("reading the agent's control reply");
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("reading the agent's control reply"),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    let _ = fs::remove_file(request);
    let _ = fs::remove_file(reply);
    result
        .context("the running agent did not answer the control command")??
        .map_err(anyhow::Error::msg)
}

/// Writes the agent's reply to the command in `file`.
fn answer(file: &Path, result: &std::result::Result<impl Serialize, String>) {
    let saved = serde_json::to_vec(result)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            crate::store::write_atomic_private(&file.with_extension("reply"), &bytes)
        });
    if let Err(error) = saved {
        eprintln!("could not answer the peer control command: {error:#}");
    }
}

impl Agent {
    /// Ask through the running profile's connections, including without a web UI.
    pub async fn request_running_peer_control(
        profile: &Profile,
        peer: &str,
        state: ControlState,
        now: bool,
    ) -> Result<ControlStatus> {
        let command = Command {
            peer: peer.into(),
            state,
            now,
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "request", &command, COMMAND_WAIT).await
    }

    /// Asks `peer` through the running profile's connections to change its resource
    /// limits (see [`Agent::request_peer_limits`]).
    pub async fn request_running_peer_limits(
        profile: &Profile,
        peer: &str,
        limits: ResourceLimits,
        reset: bool,
    ) -> Result<ResourceLimits> {
        limits.validate()?;
        let command = LimitsCommand {
            peer: peer.into(),
            limits,
            reset,
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "limits", &command, COMMAND_WAIT).await
    }

    /// Asks the running profile for its connected peers' machines and the last hour of
    /// each (`proofkin machines`).
    pub async fn request_running_machines(
        profile: &Profile,
    ) -> Result<crate::telemetry::MachinesReport> {
        let command = MachinesCommand {
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "machines", &command, COMMAND_WAIT).await
    }

    /// Asks the running profile what its running and resumable work uses, which housekeeping
    /// keeps (`proofkin worktrees --clean`; see [`Agent::housekeeping_in_use`]).
    pub async fn request_running_in_use(profile: &Profile) -> Result<crate::housekeeping::InUse> {
        let command = InUseCommand {
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "in-use", &command, COMMAND_WAIT).await
    }

    /// Asks the running profile to check `peer`'s GitHub account now (see
    /// [`Agent::verify_peer_account`]): what came of it, in words.
    pub async fn request_running_account_check(profile: &Profile, peer: &str) -> Result<String> {
        let command = VerifyCommand {
            peer: peer.into(),
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "verify", &command, VERIFY_WAIT).await
    }

    /// Asks the running profile to drop the peer `id` at once and tell it (`proofkin peers
    /// revoke`; see [`Agent::revoke_peer`]); gives what the peer answered.
    pub async fn request_running_revoke(profile: &Profile, id: iroh::EndpointId) -> Result<String> {
        let command = RevokeCommand {
            peer: id,
            expires: crate::runs::unix_now() + REVOKE_WAIT.as_secs(),
        };
        ask_running_for(profile, "revoke", &command, REVOKE_WAIT).await
    }

    /// Asks the running profile to take peer `id`'s allowlist entry as it is saved now
    /// (`proofkin peers allow`, `peers own` and the other commands that change one; see
    /// [`Agent::take_saved_peer`]): whether it is one of the owner's own peers applies at once,
    /// and its grants and hourly quota apply from its next task. A peer that is ignored or gone
    /// there is disconnected at once. Gives its name. An agent from before #2205 doesn't answer,
    /// and one from before #4420 refuses a peer that is gone.
    pub async fn request_running_allowlist(
        profile: &Profile,
        id: iroh::EndpointId,
    ) -> Result<String> {
        let command = AllowlistCommand {
            peer: id,
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "allowlist", &command, COMMAND_WAIT).await
    }

    /// Asks the running profile to use its squads as they are saved now (`proofkin squad create`
    /// and `squad remove`, #4420). `gone`: the worker `proofkin worker remove` deleted, which also
    /// leaves the squads the agent uses while there is no squads file. An agent from before #4420
    /// doesn't answer.
    pub async fn request_running_squads(profile: &Profile, gone: Option<&str>) -> Result<()> {
        let command = SquadsCommand {
            gone: gone.map(str::to_owned),
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "squads", &command, COMMAND_WAIT).await
    }

    /// Asks the running profile to take its shares as they are saved now and tell its connected
    /// peers (`proofkin share reviews`; see [`Agent::publish_shares`]): gives what each of
    /// `peers`, by name, says of the reviews of `repo` it is offered. An agent from before
    /// #4770 doesn't answer, and takes them when it next looks ([`Agent::watch_shares`]).
    pub async fn request_running_shares(
        profile: &Profile,
        repo: &str,
        peers: &[String],
    ) -> Result<Vec<(String, OfferReply)>> {
        let command = SharesCommand {
            repo: repo.into(),
            peers: peers.to_vec(),
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        ask_running(profile, "shares", &command, COMMAND_WAIT).await
    }

    pub fn watch_peer_control_commands(&self, profile: Profile, workers: Option<Arc<Supervisor>>) {
        let agent = self.clone();
        tokio::spawn(async move {
            let mut shutdown = agent.inner.shutdown.subscribe();
            let mut poll = tokio::time::interval(Duration::from_millis(200));
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                    _ = poll.tick() => {}
                }
                let Ok(entries) = fs::read_dir(inbox(&profile)) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let file = entry.path();
                    let kind = file.extension().and_then(|ext| ext.to_str());
                    if !matches!(
                        kind,
                        Some(
                            "request"
                                | "limits"
                                | "machines"
                                | "in-use"
                                | "verify"
                                | "revoke"
                                | "allowlist"
                                | "squads"
                                | "shares"
                        )
                    ) {
                        continue;
                    }
                    let limits = kind == Some("limits");
                    let bytes = fs::read(&file).ok();
                    if fs::remove_file(&file).is_err() {
                        continue;
                    }
                    let Some(bytes) = bytes else { continue };
                    if kind == Some("allowlist") {
                        let Some(command) = serde_json::from_slice::<AllowlistCommand>(&bytes)
                            .ok()
                            .filter(|c| crate::runs::unix_now() <= c.expires)
                        else {
                            continue;
                        };
                        let (agent, profile) = (agent.clone(), profile.clone());
                        // It may wait for a change that is being saved.
                        tokio::task::spawn_blocking(move || {
                            let result = agent
                                .take_peer_from(&profile, command.peer)
                                .map_err(|error| format!("{error:#}"));
                            answer(&file, &result);
                        });
                        continue;
                    }
                    if kind == Some("squads") {
                        let command = serde_json::from_slice::<SquadsCommand>(&bytes)
                            .ok()
                            .filter(|c| crate::runs::unix_now() <= c.expires);
                        if let Some(command) = command {
                            let (agent, profile) = (agent.clone(), profile.clone());
                            tokio::task::spawn_blocking(move || {
                                let result = agent
                                    .take_saved_squads(&profile, command.gone.as_deref())
                                    .map_err(|error| format!("{error:#}"));
                                answer(&file, &result);
                            });
                        }
                        continue;
                    }
                    if kind == Some("shares") {
                        let Some(command) = serde_json::from_slice::<SharesCommand>(&bytes)
                            .ok()
                            .filter(|c| crate::runs::unix_now() <= c.expires)
                        else {
                            continue;
                        };
                        agent.forget_standings(&command.peers);
                        if let Err(error) = agent.publish(|| profile.shares(), true) {
                            answer(&file, &Err::<(), _>(format!("{error:#}")));
                            continue;
                        }
                        // The next command doesn't wait for these peers.
                        let agent = agent.clone();
                        tokio::spawn(async move {
                            let replies = agent
                                .offer_replies(&command.repo, &command.peers, REVIEW_REPLY_WAIT)
                                .await;
                            answer(&file, &Ok(replies));
                        });
                        continue;
                    }
                    if kind == Some("revoke") {
                        let Some(command) = serde_json::from_slice::<RevokeCommand>(&bytes)
                            .ok()
                            .filter(|c| crate::runs::unix_now() <= c.expires)
                        else {
                            continue;
                        };
                        let agent = agent.clone();
                        tokio::spawn(async move {
                            let result = agent
                                .revoke_peer(command.peer)
                                .await
                                .map_err(|error| format!("{error:#}"));
                            answer(&file, &result);
                        });
                        continue;
                    }
                    if kind == Some("machines") {
                        let fresh = serde_json::from_slice::<MachinesCommand>(&bytes)
                            .is_ok_and(|c| crate::runs::unix_now() <= c.expires);
                        if fresh {
                            answer(&file, &Ok::<_, String>(agent.machines_report()));
                        }
                        continue;
                    }
                    if kind == Some("in-use") {
                        let fresh = serde_json::from_slice::<InUseCommand>(&bytes)
                            .is_ok_and(|c| crate::runs::unix_now() <= c.expires);
                        if fresh {
                            answer(&file, &Ok::<_, String>(agent.housekeeping_in_use()));
                        }
                        continue;
                    }
                    if kind == Some("verify") {
                        let Some(command) = serde_json::from_slice::<VerifyCommand>(&bytes)
                            .ok()
                            .filter(|c| crate::runs::unix_now() <= c.expires)
                        else {
                            continue;
                        };
                        let agent = agent.clone();
                        tokio::spawn(async move {
                            let result = agent
                                .verify_peer_account(&command.peer)
                                .await
                                .map_err(|error| format!("{error:#}"));
                            answer(&file, &result);
                        });
                        continue;
                    }
                    if limits {
                        let Some(command) = serde_json::from_slice::<LimitsCommand>(&bytes)
                            .ok()
                            .filter(|c| crate::runs::unix_now() <= c.expires)
                        else {
                            continue;
                        };
                        let agent = agent.clone();
                        tokio::spawn(async move {
                            let result = agent
                                .request_peer_limits(&command.peer, command.limits, command.reset)
                                .await
                                .map_err(|error| format!("{error:#}"));
                            answer(&file, &result);
                        });
                        continue;
                    }
                    let Some(command) = serde_json::from_slice::<Command>(&bytes)
                        .ok()
                        .filter(|c| crate::runs::unix_now() <= c.expires)
                    else {
                        continue;
                    };
                    let (agent, profile, workers) =
                        (agent.clone(), profile.clone(), workers.clone());
                    tokio::spawn(async move {
                        let result = apply(&agent, &profile, workers.as_ref(), command)
                            .await
                            .map_err(|error| format!("{error:#}"));
                        answer(&file, &result);
                    });
                }
            }
        });
    }
}

async fn apply(
    agent: &Agent,
    profile: &Profile,
    workers: Option<&Arc<Supervisor>>,
    command: Command,
) -> Result<ControlStatus> {
    let Command {
        peer,
        state,
        now,
        expires: _,
    } = command;
    let trusted = agent.trusted();
    let name = trusted
        .get_by_name(&peer)
        .or_else(|| trusted.get(&peer.parse().ok()?))
        .map_or(peer.as_str(), |p| &p.name);
    if let Some(workers) = workers
        && worker_of(profile, name).is_ok()
    {
        return workers.set_availability(name, state, now).await;
    }
    if state == ControlState::Paused
        && !agent
            .peers()
            .iter()
            .any(|p| p.name == name && p.can_control)
    {
        agent.set_peer_paused_from(
            profile,
            &peer,
            true,
            &crate::settings_history::Origin::cli(),
        )?;
        return Ok(ControlStatus::Applied);
    }
    agent.request_peer_control(&peer, state, now).await
}
