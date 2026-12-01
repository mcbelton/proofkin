use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Agent, ControlState, ControlStatus, Profile};
use crate::workers::{Supervisor, worker_of};

const COMMAND_WAIT: Duration = Duration::from_secs(8);

#[derive(Deserialize, Serialize)]
struct Command {
    peer: String,
    state: ControlState,
    now: bool,
    expires: u64,
}

fn inbox(profile: &Profile) -> PathBuf {
    profile.dir.join("peer-control-requests")
}

impl Agent {
    /// Ask through the running profile's connections, including without a web UI.
    pub async fn request_running_peer_control(
        profile: &Profile,
        peer: &str,
        state: ControlState,
        now: bool,
    ) -> Result<ControlStatus> {
        ensure!(
            profile.is_running(),
            "profile '{}' is not running",
            profile.name
        );
        let file = inbox(profile).join(uuid::Uuid::new_v4().to_string());
        let request = file.with_extension("request");
        let reply = file.with_extension("reply");
        let command = Command {
            peer: peer.into(),
            state,
            now,
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        crate::store::write_atomic_private(&request, &serde_json::to_vec(&command)?)?;
        let result = tokio::time::timeout(COMMAND_WAIT, async {
            loop {
                match fs::read(&reply) {
                    Ok(bytes) => {
                        break serde_json::from_slice::<Result<ControlStatus, String>>(&bytes)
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
                    if file.extension().is_none_or(|ext| ext != "request") {
                        continue;
                    }
                    let command = fs::read(&file)
                        .ok()
                        .and_then(|bytes| serde_json::from_slice::<Command>(&bytes).ok());
                    if fs::remove_file(&file).is_err() {
                        continue;
                    }
                    let Some(command) = command.filter(|c| crate::runs::unix_now() <= c.expires)
                    else {
                        continue;
                    };
                    let (agent, profile, workers) =
                        (agent.clone(), profile.clone(), workers.clone());
                    tokio::spawn(async move {
                        let result = apply(&agent, &profile, workers.as_ref(), command)
                            .await
                            .map_err(|error| format!("{error:#}"));
                        let saved = serde_json::to_vec(&result)
                            .map_err(anyhow::Error::from)
                            .and_then(|bytes| {
                                crate::store::write_atomic_private(
                                    &file.with_extension("reply"),
                                    &bytes,
                                )
                            });
                        if let Err(error) = saved {
                            eprintln!("could not answer the peer control command: {error:#}");
                        }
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
        agent.set_peer_paused(profile, &peer, true)?;
        return Ok(ControlStatus::Applied);
    }
    agent.request_peer_control(&peer, state, now).await
}
