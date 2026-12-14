//! The boss wakes a member's Microsoft Dev Box when work waits for it (#886), with its Dev Box
//! waker ([`crate::devbox_wake::Waker`]): when a plan step the member was running waits for it in
//! its reconnect grace (see [`Inner::wake_for_steps`]), when a step pinned to it waits for it, or
//! when squad work it could take is queued while every other member that could take it is full
//! (see [`Agent::wake_devbox`]). Only for a member whose waking the owner turned on (`proofkin
//! peers devbox-wake NAME on`, read from the saved allowlist, so a change counts at once) and
//! whose hello told it which Dev Box it is, and only while it isn't connected.
//!
//! A step's card follows the wake: "waking belton-devbox's Dev Box `beltoalb` (starting…)", then
//! that it runs, or why its start failed. A step's reconnect grace starts once its member's Dev
//! Box runs, not when the member dropped: the time the waker works on it doesn't count toward
//! the grace. If the start fails, that time counts after all: the grace runs as it would have
//! without the wake, from the drop.
//!
//! Members can share a Dev Box, as agents of one machine do: a member whose Dev Box another
//! member's wake is waking, or woke, shares that wake, so the Dev Box is read and started once,
//! and the steps of each member follow it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use iroh::EndpointId;
use tokio::time::Instant;

use super::{Agent, Inner, PendingTask};
use crate::devbox_wake::{START_EVERY, WakeState, Waker, same_devbox};
use crate::device::DevBox;
use crate::protocol::{Phase, Progress};

/// A wake of a member's Dev Box, as the boss follows it (#886).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevboxWake {
    /// The member, as the allowlist names it.
    pub peer: String,
    /// Its Dev Box.
    pub devbox: DevBox,
    /// How the wake stands: none while the waker reads the Dev Box, before it asks it to start.
    pub state: Option<WakeState>,
}

impl DevboxWake {
    /// Whether the waker still works on it: it reads the Dev Box, or follows its start.
    pub fn waking(&self) -> bool {
        matches!(self.state, None | Some(WakeState::Starting))
    }

    /// Whether its start failed.
    pub fn failed(&self) -> bool {
        matches!(self.state, Some(WakeState::Failed(_)))
    }

    /// What a step's card says of it: "waking belton-devbox's Dev Box `beltoalb` (starting…)",
    /// "belton-devbox's Dev Box `beltoalb` is running", or "couldn't wake belton-devbox's Dev Box
    /// `beltoalb`: " and why.
    pub fn card(&self) -> String {
        let (peer, name) = (&self.peer, &self.devbox.name);
        match &self.state {
            None => format!("waking {peer}'s Dev Box `{name}` (checking it…)"),
            Some(WakeState::Starting) => format!("waking {peer}'s Dev Box `{name}` (starting…)"),
            Some(WakeState::Running) => format!("{peer}'s Dev Box `{name}` is running"),
            Some(WakeState::Failed(why)) => {
                format!("couldn't wake {peer}'s Dev Box `{name}`: {why}")
            }
        }
    }
}

/// What a member's wake does to the reconnect grace of the plan steps that wait for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hold {
    /// Nothing: no wake, or its Dev Box runs. Its grace counts.
    None,
    /// Its Dev Box is being woken: its grace waits for it to run.
    Waking,
    /// Its start failed: the time it waited counts toward its grace after all.
    Failed,
}

/// The boss's wakes of its members' Dev Boxes, by member.
pub(super) struct Wakes {
    /// None: this agent wakes no Dev Box (see [`super::AgentConfig::devbox_waker`]).
    waker: Option<Arc<Waker>>,
    by_peer: Mutex<HashMap<EndpointId, Entry>>,
    next: AtomicU64,
}

/// A member's last wake.
struct Entry {
    wake: DevboxWake,
    /// Which wake it is, so a report of an earlier one changes nothing. Members that share a
    /// Dev Box share its wake, and its number.
    number: u64,
    /// When it ended: its Dev Box runs, or its start failed.
    ended: Option<Instant>,
}

impl Entry {
    /// Whether it still counts: the waker works on it, or it ended less than [`START_EVERY`]
    /// ago. A member is woken again only after that.
    fn current(&self) -> bool {
        self.ended.is_none_or(|ended| ended.elapsed() < START_EVERY)
    }
}

impl Wakes {
    pub(super) fn new(waker: Option<Arc<Waker>>) -> Self {
        Self {
            waker,
            by_peer: Mutex::default(),
            next: AtomicU64::new(1),
        }
    }

    /// Member `peer`'s wake, while it counts.
    pub(super) fn current(&self, peer: &EndpointId) -> Option<DevboxWake> {
        let by_peer = self.by_peer.lock().unwrap();
        let entry = by_peer.get(peer).filter(|entry| entry.current())?;
        Some(entry.wake.clone())
    }

    /// What member `peer`'s wake does to the reconnect grace of its plan steps.
    pub(super) fn hold(&self, peer: &EndpointId) -> Hold {
        match self.current(peer) {
            Some(wake) if wake.waking() => Hold::Waking,
            Some(wake) if wake.failed() => Hold::Failed,
            _ => Hold::None,
        }
    }

    /// Member `peer` connected: its Dev Box runs, so the next time it is away it is read again,
    /// also when it came back before its wake ended, whatever the waker still reports of that
    /// wake. A failed start is kept, so it isn't tried again before [`START_EVERY`].
    pub(super) fn connected(&self, peer: &EndpointId) {
        let mut by_peer = self.by_peer.lock().unwrap();
        if by_peer.get(peer).is_some_and(|entry| !entry.wake.failed()) {
            by_peer.remove(peer);
        }
    }

    /// Member `peer`'s wake of `devbox`: the one that counts, or a new one, with its number for
    /// the waker to start. The wake that counts of another member that is the same Dev Box is
    /// this member's too: it isn't started again.
    fn begin(&self, peer: EndpointId, name: String, devbox: DevBox) -> (DevboxWake, Option<u64>) {
        let mut by_peer = self.by_peer.lock().unwrap();
        if let Some(entry) = by_peer.get_mut(&peer)
            && entry.current()
            && same_devbox(&entry.wake.devbox, &devbox)
        {
            entry.wake.peer = name;
            return (entry.wake.clone(), None);
        }
        let shared = by_peer
            .values()
            .find(|entry| entry.current() && same_devbox(&entry.wake.devbox, &devbox))
            .map(|entry| (entry.wake.state.clone(), entry.number, entry.ended));
        let (state, number, ended, new) = match shared {
            Some((state, number, ended)) => (state, number, ended, false),
            None => (None, self.next.fetch_add(1, Ordering::Relaxed), None, true),
        };
        let wake = DevboxWake {
            peer: name,
            devbox,
            state,
        };
        let entry = Entry {
            wake: wake.clone(),
            number,
            ended,
        };
        by_peer.insert(peer, entry);
        (wake, new.then_some(number))
    }

    /// The waker reported `state` of wake `number`: the wake of each member it is, as it stands
    /// now, but for members where another took its place.
    fn reported(&self, number: u64, state: &WakeState) -> Vec<(EndpointId, DevboxWake)> {
        let now = Instant::now();
        let mut by_peer = self.by_peer.lock().unwrap();
        by_peer
            .iter_mut()
            .filter(|(_, entry)| entry.number == number)
            .map(|(peer, entry)| {
                entry.wake.state = Some(state.clone());
                if !entry.wake.waking() {
                    entry.ended = Some(now);
                }
                (*peer, entry.wake.clone())
            })
            .collect()
    }
}

impl Inner {
    /// Member `id`'s name and the Dev Box its hello told, when this agent may wake it now: it
    /// has a waker, `id` is allowlisted and not connected, and its owner turned waking on for
    /// it, as the saved allowlist says when this agent has a profile.
    fn devbox_to_wake(&self, id: &EndpointId) -> Option<(String, DevBox)> {
        self.wakes.waker.as_ref()?;
        if self.peers.lock().unwrap().contains_key(id) {
            return None;
        }
        let (name, devbox, on) = {
            let trust = self.trust.lock().unwrap();
            let entry = trust.get(id)?;
            let devbox = trust.devbox_of(&entry.name)?.clone();
            (entry.name.clone(), devbox, trust.wakes_devbox(id))
        };
        let on = match &self.key_profile {
            Some(profile) => match profile.trust() {
                Ok(saved) => saved.wakes_devbox(id),
                Err(error) => {
                    eprintln!("could not read whether to wake {name}'s Dev Box: {error:#}");
                    false
                }
            },
            None => on,
        };
        on.then_some((name, devbox))
    }

    /// Wakes member `id`'s Dev Box, when this agent may (see [`Self::devbox_to_wake`]): how the
    /// wake stands. One that counts goes on (see [`Entry::current`]), also another member's of
    /// the same Dev Box; else the waker starts a new one, its reports going to the cards of the
    /// plan steps that wait for each member it is the wake of.
    pub(super) fn wake_devbox(self: &Arc<Self>, id: EndpointId) -> Option<DevboxWake> {
        let (name, devbox) = self.devbox_to_wake(&id)?;
        let waker = self.wakes.waker.clone()?;
        let (wake, number) = self.wakes.begin(id, name, devbox);
        if let Some(number) = number {
            let inner = Arc::downgrade(self);
            let devbox = wake.devbox.clone();
            tokio::spawn(async move {
                waker
                    .wake(&devbox, |state| {
                        let Some(inner) = inner.upgrade() else {
                            return;
                        };
                        for (peer, wake) in inner.wakes.reported(number, state) {
                            inner.report_waking(&peer, &wake);
                        }
                    })
                    .await;
            });
        }
        Some(wake)
    }

    /// Wakes member `peer`'s Dev Box when a plan step this agent gave it waits for it in its
    /// reconnect grace, its connection lost.
    pub(super) fn wake_for_steps(self: &Arc<Self>, peer: EndpointId) {
        let waits = self
            .pending
            .lock()
            .unwrap()
            .values()
            .any(|task| task.peer == peer && task.is_plan_step());
        if waits {
            self.wake_devbox(peer);
        }
    }

    /// Tells the cards of the plan steps that wait for member `peer`, away, how its wake stands.
    fn report_waking(&self, peer: &EndpointId, wake: &DevboxWake) {
        if self.peers.lock().unwrap().contains_key(peer) {
            return;
        }
        for task in self.pending.lock().unwrap().values() {
            if &task.peer == peer
                && task.is_plan_step()
                && task.outages.lost
                && let Some(progress) = &task.progress
            {
                let text = self.waking_text(&wake.peer, task, wake);
                let _ = progress.send(Progress::new(Phase::Reconnecting, text));
            }
        }
    }

    /// What the card of plan step `task`, whose member `name` is away, says while `wake` wakes
    /// its Dev Box: the wake, and how its reconnect grace stands.
    pub(super) fn waking_text(&self, name: &str, task: &PendingTask, wake: &DevboxWake) -> String {
        let grace = self.step_task_grace;
        let then = match &wake.state {
            None | Some(WakeState::Starting) => {
                format!(
                    "its {} s wait for it to come back starts once it runs",
                    grace.as_secs()
                )
            }
            Some(WakeState::Running) => {
                let left = grace.saturating_sub(task.outages.away);
                format!("waiting up to {} s for {name} to come back", left.as_secs())
            }
            Some(WakeState::Failed(_)) => {
                let left = grace.saturating_sub(task.outages.away + task.outages.held);
                format!(
                    "waiting up to {} s more for {name} to come back",
                    left.as_secs()
                )
            }
        };
        format!("lost the connection to {name}; {}; {then}", wake.card())
    }
}

impl Agent {
    /// Wakes the Dev Box of allowlisted member `name` (#886), for work that waits for it: a step
    /// pinned to it, or squad work it could take while every other member that could is full.
    /// How the wake stands, or none when this agent doesn't wake it: `name` is connected, told no
    /// Dev Box, or its owner didn't turn waking on for it.
    pub fn wake_devbox(&self, name: &str) -> Option<DevboxWake> {
        let id = self.inner.trust.lock().unwrap().get_by_name(name)?.id;
        self.inner.wake_devbox(id)
    }

    /// How the wake of allowlisted member `name`'s Dev Box stands, while it counts, without
    /// starting one.
    pub fn devbox_wake(&self, name: &str) -> Option<DevboxWake> {
        let id = self.inner.trust.lock().unwrap().get_by_name(name)?.id;
        self.inner.wakes.current(&id)
    }
}

/// Helpers the tests of the boss's Dev Box wakes share: the fake Dev Box server, and members of
/// the boss.
#[cfg(test)]
pub(crate) mod testing {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use iroh::{EndpointId, SecretKey};
    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use crate::agent::{Agent, PeerLoad};
    use crate::devbox_wake::Waker;
    use crate::device::{DevBox, DevBoxFact, DeviceFact, Facts, Management, Source};
    use crate::mcp_preset::devbox::Npm;
    use crate::protocol::Message;
    use crate::shares::ShareInfo;
    use crate::trust::TrustStore;

    /// A fake npm (tests/fixtures/fake_npm.cjs) in a folder of its own, with the fake Dev Box
    /// server it installs and the dev boxes that server has, and a Proofkin home to wake them
    /// from.
    pub(crate) struct FakeDevboxes(tempfile::TempDir);

    impl FakeDevboxes {
        /// The fake server, with dev boxes `boxes` (see [`dev_box`]).
        pub(crate) fn new(boxes: Vec<Value>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures");
            let npm = dir.path().join("npm");
            std::fs::create_dir(&npm).unwrap();
            for file in ["fake_npm.cjs", "devbox_mcp.mjs", "fake_mcp.mjs"] {
                std::fs::copy(fixtures.join(file), npm.join(file)).unwrap();
            }
            let state = json!({ "devBoxes": boxes });
            std::fs::write(npm.join("devboxes.json"), state.to_string()).unwrap();
            Self(dir)
        }

        fn npm_file(&self, name: &str) -> PathBuf {
            self.0.path().join("npm").join(name)
        }

        /// The waker, which installs the server with the fake npm and asks how a start goes
        /// every 100 ms.
        pub(crate) fn waker(&self) -> std::sync::Arc<Waker> {
            let script = self.npm_file("fake_npm.cjs");
            let npm = Npm::with_program("node", vec![script.into()]);
            let home = self.0.path().join("home");
            let waker = Waker::in_home(&home, npm).unwrap();
            std::sync::Arc::new(waker.with_poll(Duration::from_millis(100)))
        }

        /// How many times the fake server was asked to start its dev box `name`.
        pub(crate) fn starts_of(&self, name: &str) -> usize {
            let scope = format!("/projects/proofkin/users/me/devboxes/{name}");
            self.logged()
                .iter()
                .filter_map(|entry| entry.get("call"))
                .filter(|call| {
                    call["name"] == "devbox_action" && call["arguments"]["scope"] == scope
                })
                .count()
        }

        /// How many times the fake server started.
        pub(crate) fn server_starts(&self) -> usize {
            let logged = self.logged();
            logged.iter().filter(|e| e.get("start").is_some()).count()
        }

        /// The power state of the fake server's dev box `name`.
        pub(crate) fn power(&self, name: &str) -> String {
            let text = std::fs::read_to_string(self.npm_file("devboxes.json")).unwrap();
            let state: Value = serde_json::from_str(&text).unwrap();
            let boxes = state["devBoxes"].as_array().unwrap();
            let found = boxes.iter().find(|b| b["name"] == name).unwrap();
            found["powerState"].as_str().unwrap().to_owned()
        }

        fn logged(&self) -> Vec<Value> {
            std::fs::read_to_string(self.npm_file("starts.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    /// A dev box of the fake server: `name` in project proofkin of dev center contoso-dc,
    /// deallocated, whose start takes `polls` asks of how it goes, and fails with `fails`.
    pub(crate) fn dev_box(name: &str, polls: u32, fails: Option<&str>) -> Value {
        let mut found = json!({
            "devCenterName": "contoso-dc",
            "locationInUri": "westus3",
            "projectName": "proofkin",
            "name": name,
            "powerState": "Deallocated",
            "startPolls": polls,
        });
        if let Some(fails) = fails {
            found["failStart"] = fails.into();
        }
        found
    }

    /// Allowlists `name` in `trust`, as a member whose hello told it is on a `management`
    /// machine and is the Dev Box `devbox` (in project proofkin of dev center contoso-dc), with
    /// waking its Dev Box on or off (`wake`): its id.
    pub(crate) fn member(
        trust: &mut TrustStore,
        name: &str,
        management: Management,
        devbox: Option<&str>,
        wake: bool,
    ) -> EndpointId {
        let id = SecretKey::generate().public();
        let entry = json!({ "name": name, "id": id });
        trust.allow(serde_json::from_value(entry).unwrap());
        let facts = Facts {
            device: Some(DeviceFact {
                management,
                source: Source::Found,
            }),
            devbox: devbox.map(|devbox| DevBoxFact {
                devbox: DevBox::new("contoso-dc", "proofkin", devbox).unwrap(),
                source: Source::Set,
            }),
        };
        trust.remember_device(&id, facts);
        trust.set_devbox_wake(id, wake);
        id
    }

    impl Agent {
        /// Connects a stand-in for allowlisted member `id` named `name`, which serves Copilot
        /// tasks in `shares` and says it is as busy as `load`: what this agent sends it.
        pub(crate) fn stand_in(
            &self,
            name: &str,
            id: EndpointId,
            shares: Vec<ShareInfo>,
            load: Option<PeerLoad>,
        ) -> mpsc::UnboundedReceiver<Message> {
            let sent = crate::agent::connections::tests::connected_peer(self, id, 1);
            let mut peers = self.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&id).unwrap();
            handle.name = name.into();
            handle.shares = shares;
            handle.load = load;
            sent
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use iroh::{EndpointId, SecretKey};

    use super::Wakes;
    use super::testing::{FakeDevboxes, dev_box, member};
    use crate::agent::tests::local_peer;
    use crate::agent::{Agent, Delegation};
    use crate::devbox_wake::WakeState;
    use crate::device::{DevBox, Management};
    use crate::llm::{LlmTask, Provider};
    use crate::protocol::{Origin, Phase, Progress};

    /// A boss whose plan steps wait `grace` for a member that dropped, which wakes Dev Boxes
    /// with `fake`'s waker, with members `members` (name, Dev Box, waking on) allowlisted.
    async fn boss(
        fake: &FakeDevboxes,
        grace: Duration,
        members: &[(&str, Option<&str>, bool)],
    ) -> (Agent, Vec<EndpointId>) {
        let mut config = local_peer("boss");
        config.step_task_grace = grace;
        config.devbox_waker = Some(fake.waker());
        let ids = members
            .iter()
            .map(|(name, devbox, wake)| {
                member(&mut config.trust, name, Management::Managed, *devbox, *wake)
            })
            .collect();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        (boss, ids)
    }

    /// A step of plan run r1 that member `id` (`name`) runs, then loses its connection: its
    /// delegation, and when it dropped.
    fn dropped_step(
        boss: &Agent,
        name: &str,
        id: EndpointId,
    ) -> (Delegation, tokio::time::Instant) {
        let _sent = boss.stand_in(name, id, Vec::new(), None);
        let origin = Origin {
            run: Some("r1".into()),
            step: Some("work".into()),
            ..Origin::default()
        };
        let task = LlmTask::new(Provider::Copilot, "work");
        let step = boss.send_task(id, task, Some(origin)).unwrap();
        let dropped = tokio::time::Instant::now();
        let reconnected = boss.inner.unregister(id, 1).unwrap();
        tokio::spawn(
            boss.inner
                .clone()
                .watch_disconnect(id, 1, name.into(), reconnected),
        );
        (step, dropped)
    }

    /// Waits for `step` to fail, keeping its cards and when each came: the error, when it came,
    /// and the cards.
    async fn failure(
        step: &mut Delegation,
    ) -> (
        String,
        tokio::time::Instant,
        Vec<(tokio::time::Instant, Progress)>,
    ) {
        let mut cards = Vec::new();
        let error = loop {
            tokio::select! {
                Some(card) = step.progress.recv() => {
                    cards.push((tokio::time::Instant::now(), card));
                }
                reply = &mut step.reply => break reply.unwrap().unwrap_err(),
            }
        };
        while let Ok(card) = step.progress.try_recv() {
            cards.push((tokio::time::Instant::now(), card));
        }
        (error, tokio::time::Instant::now(), cards)
    }

    fn texts(cards: &[(tokio::time::Instant, Progress)]) -> Vec<&str> {
        cards.iter().map(|(_, card)| card.text.as_str()).collect()
    }

    /// When the first card that says `text` came.
    fn when(
        cards: &[(tokio::time::Instant, Progress)],
        text: &str,
    ) -> Option<tokio::time::Instant> {
        cards
            .iter()
            .find(|(_, c)| c.text == text)
            .map(|(at, _)| *at)
    }

    /// Issue #886: a plan step whose member dropped waits for it in its reconnect grace, and the
    /// boss wakes the member's Dev Box meanwhile. The grace starts once the Dev Box runs, not when
    /// the member dropped: the step fails a whole grace after its Dev Box runs, though its start
    /// took longer than that grace's rest would have. Its card says so at each turn. When the
    /// start fails, the grace runs as it does without a wake, from the drop: the step fails as
    /// soon as the grace from the drop is over, not a grace after the failure.
    #[tokio::test]
    async fn reconnect_grace_starts_when_devbox_running() {
        let grace = Duration::from_secs(4);
        let fake = FakeDevboxes::new(vec![
            dev_box("beltoalb", 25, None),
            dev_box(
                "failing-box",
                25,
                Some("There isn't enough capacity in the pool"),
            ),
        ]);
        let (boss, ids) = boss(
            &fake,
            grace,
            &[
                ("belton-devbox", Some("beltoalb"), true),
                ("belton-devbox2", Some("failing-box"), true),
            ],
        )
        .await;

        let (mut step, dropped) = dropped_step(&boss, "belton-devbox", ids[0]);
        let (error, failed, cards) = failure(&mut step).await;
        assert_eq!(error, "peer disconnected before returning a result");
        let starting = "lost the connection to belton-devbox; waking belton-devbox's Dev Box \
                        `beltoalb` (starting…); its 4 s wait for it to come back starts once it \
                        runs";
        let running = "lost the connection to belton-devbox; belton-devbox's Dev Box `beltoalb` \
                       is running; waiting up to 4 s for belton-devbox to come back";
        let shown = texts(&cards);
        assert!(shown.contains(&starting), "{shown:#?}");
        let ran = when(&cards, running).unwrap_or_else(|| panic!("{shown:#?}"));
        assert_eq!(cards.last().unwrap().1.phase, Phase::Reconnecting);
        assert_eq!(fake.starts_of("beltoalb"), 1);
        assert_eq!(fake.power("beltoalb"), "Running");
        // Its start took more than a second (25 asks, 100 ms apart): the grace counted none of it.
        assert!(
            ran - dropped >= Duration::from_millis(2500),
            "{:?}",
            ran - dropped
        );
        // Counted a second at a time, from once it runs.
        assert!(
            failed - ran >= grace - Duration::from_secs(1),
            "{:?}",
            failed - ran
        );

        let (mut step, dropped) = dropped_step(&boss, "belton-devbox2", ids[1]);
        let (error, failed, cards) = failure(&mut step).await;
        assert_eq!(error, "peer disconnected before returning a result");
        let gave_up = "lost the connection to belton-devbox2; couldn't wake belton-devbox2's Dev \
                       Box `failing-box`: its start failed: There isn't enough capacity in the \
                       pool; waiting up to ";
        let shown = texts(&cards);
        let failed_card = cards
            .iter()
            .find(|(_, card)| card.text.starts_with(gave_up))
            .unwrap_or_else(|| panic!("{shown:#?}"));
        assert_eq!(fake.starts_of("failing-box"), 1);
        assert!(failed_card.0 - dropped >= Duration::from_millis(2500));
        // The grace from the drop, as without a wake (at once if that is over by the failure),
        // not another grace after the failure.
        assert!(failed >= failed_card.0);
        let due = (dropped + grace).max(failed_card.0);
        assert!(
            failed < due + Duration::from_millis(1500),
            "{:?} after it was due",
            failed - due
        );
    }

    /// The step of a member that dropped, whose Dev Box `boss` doesn't wake, fails once its grace
    /// from the drop is over, its card saying only that it waits for it; nothing installs or
    /// starts the Dev Box server, and asked to wake it for a step, `boss` doesn't.
    async fn not_woken(boss: &Agent, name: &str, id: EndpointId, grace: Duration) {
        let (mut step, dropped) = dropped_step(boss, name, id);
        let (error, failed, cards) = failure(&mut step).await;
        assert_eq!(error, "peer disconnected before returning a result");
        let waits = format!(
            "lost the connection to {name}; waiting up to {} s for it to come back",
            grace.as_secs()
        );
        assert_eq!(texts(&cards), [waits.as_str()]);
        assert!(failed - dropped < grace + Duration::from_millis(1500));
        assert_eq!(boss.wake_devbox(name), None);
        assert_eq!(boss.devbox_wake(name), None);
    }

    /// Issue #886: the boss doesn't wake the Dev Box of a member whose waking its owner didn't
    /// turn on, though its hello told which Dev Box it is: neither for a step in its reconnect
    /// grace nor for one that waits for it. Turned on, it does.
    #[tokio::test]
    async fn devbox_not_woken_when_wake_off() {
        let grace = Duration::from_secs(4);
        let fake = FakeDevboxes::new(vec![dev_box("beltoalb", 1, None)]);
        let (boss, ids) = boss(&fake, grace, &[("belton-devbox", Some("beltoalb"), false)]).await;
        not_woken(&boss, "belton-devbox", ids[0], grace).await;
        assert_eq!(fake.server_starts(), 0);

        boss.inner
            .trust
            .lock()
            .unwrap()
            .set_devbox_wake(ids[0], true);
        let wake = boss.wake_devbox("belton-devbox").unwrap();
        assert_eq!(
            wake.card(),
            "waking belton-devbox's Dev Box `beltoalb` (checking it…)"
        );
        tokio::time::timeout(Duration::from_secs(60), async {
            while boss
                .devbox_wake("belton-devbox")
                .is_some_and(|w| w.waking())
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(fake.starts_of("beltoalb"), 1);
    }

    /// Issue #886: the boss never wakes a member that told no Dev Box, though its owner turned
    /// waking on for it: its steps wait for it as they did.
    #[tokio::test]
    async fn member_without_devbox_never_woken() {
        let grace = Duration::from_secs(4);
        let fake = FakeDevboxes::new(vec![dev_box("beltoalb", 1, None)]);
        let (boss, ids) = boss(&fake, grace, &[("laptop", None, true)]).await;
        not_woken(&boss, "laptop", ids[0], grace).await;
        assert_eq!(fake.server_starts(), 0);
        assert_eq!(fake.starts_of("beltoalb"), 0);
    }

    /// Issue #886: members that are the same Dev Box, as agents of one machine are, drop together
    /// when it stops, each with a plan step in its reconnect grace. The boss wakes the Dev Box
    /// once, whatever case each member names it in, and the steps of both follow that wake: each
    /// card says it starts, then runs, never that it couldn't be woken as it was started a moment
    /// ago, and the grace of each starts once it runs.
    #[tokio::test]
    async fn devbox_shared_by_members_woken_once_for_both() {
        let grace = Duration::from_secs(4);
        let fake = FakeDevboxes::new(vec![dev_box("beltoalb", 25, None)]);
        let (boss, ids) = boss(
            &fake,
            grace,
            &[
                ("belton-devbox", Some("beltoalb"), true),
                ("belton-devbox2", Some("BELTOALB"), true),
            ],
        )
        .await;
        let (mut first, first_dropped) = dropped_step(&boss, "belton-devbox", ids[0]);
        let (mut second, second_dropped) = dropped_step(&boss, "belton-devbox2", ids[1]);
        let (first_ended, second_ended) = tokio::join!(failure(&mut first), failure(&mut second));
        assert_eq!(fake.starts_of("beltoalb"), 1);
        assert_eq!(fake.power("beltoalb"), "Running");
        for (name, devbox, dropped, (error, failed, cards)) in [
            ("belton-devbox", "beltoalb", first_dropped, first_ended),
            ("belton-devbox2", "BELTOALB", second_dropped, second_ended),
        ] {
            assert_eq!(error, "peer disconnected before returning a result");
            let shown = texts(&cards);
            let starting = format!(
                "lost the connection to {name}; waking {name}'s Dev Box `{devbox}` (starting…); \
                 its 4 s wait for it to come back starts once it runs"
            );
            let running = format!(
                "lost the connection to {name}; {name}'s Dev Box `{devbox}` is running; waiting \
                 up to 4 s for {name} to come back"
            );
            assert!(shown.contains(&starting.as_str()), "{shown:#?}");
            assert!(
                !shown.iter().any(|card| card.contains("couldn't wake")),
                "{shown:#?}"
            );
            let ran = when(&cards, &running).unwrap_or_else(|| panic!("{shown:#?}"));
            assert!(
                ran - dropped >= Duration::from_millis(2500),
                "{name}: {:?}",
                ran - dropped
            );
            assert!(
                failed - ran >= grace - Duration::from_secs(1),
                "{name}: {:?}",
                failed - ran
            );
        }
    }

    /// Issue #886: a member that comes back while the boss still wakes its Dev Box, as after a
    /// short drop, has its Dev Box read again the next time it is away: what the waker reports of
    /// the earlier wake, that it runs, doesn't keep the boss from waking it then, for 15 minutes.
    /// A failed start is kept when its member comes back, so it isn't tried again before then.
    #[test]
    fn devbox_woken_again_after_its_member_came_back() {
        let wakes = Wakes::new(None);
        let id = SecretKey::generate().public();
        let devbox = DevBox::new("contoso-dc", "proofkin", "beltoalb").unwrap();
        let begin = || wakes.begin(id, "belton-devbox".into(), devbox.clone());
        let first = begin().1.expect("a new wake");
        // Back before the waker read its Dev Box, which then reports it runs.
        wakes.connected(&id);
        assert!(wakes.reported(first, &WakeState::Running).is_empty());
        assert_eq!(wakes.current(&id), None);
        // Away again: a new wake reads its Dev Box again.
        let (wake, again) = begin();
        let again = again.expect("woken again");
        assert_ne!(again, first);
        assert_eq!(wake.state, None);
        // A failed start is kept when it comes back.
        let failed = WakeState::Failed("its start failed: no capacity".into());
        assert_eq!(wakes.reported(again, &failed).len(), 1);
        wakes.connected(&id);
        let (wake, none) = begin();
        assert_eq!((wake.state, none), (Some(failed), None));
    }
}
