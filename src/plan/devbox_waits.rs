//! Plan work that waits for a member wakes its Microsoft Dev Box (#886, see
//! [`crate::agent::DevboxWake`]): a step pinned to a member that isn't connected, while it waits
//! for it (see [`pinned_wait`]), and squad work queued while every member that could take it is
//! full, which wakes the Dev Box of a member of the squad that isn't connected and could take it
//! (see [`squad_wake`]): work queued on a member, or waiting here for one, not a step that fails
//! now (see [`with_squad_wake`]). Only members whose waking the owner turned on, and that told a
//! Dev Box.

use std::collections::{HashMap, HashSet};

use anyhow::Result;

use super::checking::unable;
use super::managed::{Carries, KeptOff, offline_refusal};
use super::placement::{
    Choice, FolderUse, FolderWait, IndependentWait, ModelWait, NoFreeSlot, PausedSquad, no_shell,
    pause_wait, waits_for_member,
};
use super::{Recipients, SquadStore, Step, Target};
use crate::agent::{Agent, DevboxWake, PeerInfo};

/// Why a step pinned to `peer` waits for it (`error`: it isn't connected), with how the wake of
/// `peer`'s Dev Box goes when `agent` wakes it: "belton-devbox is not connected; waking
/// belton-devbox's Dev Box `beltoalb` (starting…)".
pub(super) fn pinned_wait(agent: &Agent, peer: &str, error: anyhow::Error) -> anyhow::Error {
    match agent.wake_devbox(peer) {
        Some(wake) => anyhow::anyhow!("{error:#}; {}", wake.card()),
        None => error,
    }
}

/// Whether `peer` can't start a step now: its slots, its machine's task budget, its queue or its
/// hourly limit for this agent are full, or its folder for the step (`folders`) is.
fn full(peer: &PeerInfo, folders: Option<&HashMap<String, FolderUse>>) -> bool {
    NoFreeSlot::of(peer).is_some()
        || peer
            .load
            .is_some_and(|load| load.queue_full() || load.quota_hold().is_some())
        || folders
            .and_then(|folders| folders.get(&peer.name))
            .is_some_and(FolderUse::full)
}

/// Wakes the Dev Box of a member of squad step `step`'s squad (#886) when every member placement
/// would put it on is full, or has no PowerShell 7 for its model's shell (#4895): the connected
/// ones among `peers` it may go to, but those `kept_off`
/// for its work (#2311), that can run it, as `refusal` lets them. The member woken isn't
/// connected, isn't one the step tried (`tried`), isn't gone on purpose, and could take the step:
/// its machine is company-managed when the step's work stays on managed machines, as
/// `recipients` and `carries` tell. One being woken already counts: no other is. The wake, if
/// one goes on.
#[allow(clippy::too_many_arguments)]
pub(super) fn squad_wake(
    agent: &Agent,
    step: &Step,
    squads: &SquadStore,
    peers: &[PeerInfo],
    kept_off: &[KeptOff],
    folders: Option<&HashMap<String, FolderUse>>,
    tried: Option<&HashSet<String>>,
    recipients: &Recipients,
    carries: &Carries,
    refusal: &dyn Fn(&PeerInfo) -> Option<String>,
) -> Option<DevboxWake> {
    let Target::Squad(squad) = &step.target else {
        return None;
    };
    let online = squads.online(squad, peers)?;
    let free = online.iter().any(|peer| {
        !kept_off.iter().any(|off| off.name == peer.name)
            && peer.pause().is_none()
            && unable(step, peer).is_none()
            && refusal(peer).is_none()
            && no_shell(step, peer).is_none()
            && !full(peer, folders)
    });
    if free {
        return None;
    }
    let trust = &recipients.trust;
    let members: Vec<String> = if squads.is_any(squad) {
        trust.peers.iter().map(|peer| peer.name.clone()).collect()
    } else {
        squads.get(squad)?.members.clone()
    };
    let connected: HashSet<String> = agent.peers().into_iter().map(|peer| peer.name).collect();
    let away: Vec<&String> = members
        .iter()
        .filter(|name| !connected.contains(*name))
        .filter(|name| !tried.is_some_and(|tried| tried.contains(*name)))
        .filter(|name| agent.departure(name).is_none())
        .filter(|name| {
            trust.get_by_name(name).is_some_and(|entry| {
                offline_refusal(step, &entry.id, peers, recipients, carries).is_none()
            })
        })
        .collect();
    if let Some(wake) = away
        .iter()
        .find_map(|name| agent.devbox_wake(name).filter(DevboxWake::waking))
    {
        return Some(wake);
    }
    away.iter()
        .filter_map(|name| agent.wake_devbox(name))
        .find(|wake| !wake.failed())
}

/// Placement's answer `chosen` for a squad step, with the wake of a member's Dev Box that
/// `wake` makes (see [`squad_wake`]) while the step's work waits for a member: queued on one,
/// its choice then saying how the wake goes, or waiting here for one (see [`pause_wait`] and
/// [`waits_for_member`]), its wait then saying so too, so its card follows the wake. A step that
/// fails now wakes none.
pub(super) fn with_squad_wake(
    chosen: Result<Choice>,
    wake: impl FnOnce() -> Option<DevboxWake>,
) -> Result<Choice> {
    match chosen {
        Ok(mut choice) => {
            if let Some(wake) = wake() {
                choice.why = Some(match choice.why.take() {
                    Some(why) => format!("{why}; {}", wake.card()),
                    None => format!("on {}: {}", choice.peer.name, wake.card()),
                });
            }
            Ok(choice)
        }
        Err(error) if pause_wait(&error).is_some() || waits_for_member(&error) => match wake() {
            Some(wake) => Err(waiting_with(error, &wake.card())),
            None => Err(error),
        },
        Err(error) => Err(error),
    }
}

/// `error`, a step's wait here for a member, saying `card` too, how a Dev Box's wake goes: of the
/// same kind, so the step waits as it did.
fn waiting_with(error: anyhow::Error, card: &str) -> anyhow::Error {
    let error = match error.downcast::<PausedSquad>() {
        Ok(PausedSquad(why)) => return PausedSquad(format!("{why}; {card}")).into(),
        Err(error) => error,
    };
    let error = match error.downcast::<FolderWait>() {
        Ok(FolderWait(why)) => return FolderWait(format!("{why}; {card}")).into(),
        Err(error) => error,
    };
    let error = match error.downcast::<IndependentWait>() {
        Ok(IndependentWait(why)) => return IndependentWait(format!("{why}; {card}")).into(),
        Err(error) => error,
    };
    match error.downcast::<ModelWait>() {
        Ok(ModelWait { text, why }) => ModelWait {
            text: format!("{text}; {card}"),
            why,
        }
        .into(),
        Err(error) => error,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use iroh::{EndpointId, SecretKey};

    use crate::agent::devbox_testing::{FakeDevboxes, dev_box, member};
    use crate::agent::{Agent, AgentConfig, Network, PeerLoad};
    use crate::device::Management;
    use crate::llm::{Access, LlmTask, Provider};
    use crate::plan::{Plan, RunContext, SquadStore, StepState, run_plan_with};
    use crate::shares::ShareInfo;

    /// A boss that wakes Dev Boxes with `fake`'s waker, with members `members` (name, machine,
    /// Dev Box, waking on) allowlisted, and their ids.
    async fn boss(
        fake: &FakeDevboxes,
        members: &[(&str, Management, Option<&str>, bool)],
    ) -> (Agent, Vec<EndpointId>) {
        let mut config = AgentConfig::new("boss", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.devbox_waker = Some(fake.waker());
        let ids = members
            .iter()
            .map(|(name, management, devbox, wake)| {
                member(&mut config.trust, name, *management, *devbox, *wake)
            })
            .collect();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        (boss, ids)
    }

    /// Runs `plan` on `boss` until `done` says so of the cards its steps showed (each step's,
    /// in order, by step), then stops it: those cards.
    async fn cards_until(
        boss: &Agent,
        squads: &SquadStore,
        plan: &Plan,
        done: impl Fn(&BTreeMap<String, Vec<String>>) -> bool,
    ) -> BTreeMap<String, Vec<String>> {
        let cards: Arc<Mutex<BTreeMap<String, Vec<String>>>> = Arc::default();
        let kept = cards.clone();
        let ctx = RunContext::default();
        let run = run_plan_with(boss, squads, plan, &ctx, move |id, state| {
            let (StepState::WaitingForPeer { progress }
            | StepState::Running {
                progress: Some(progress),
                ..
            }) = state
            else {
                return;
            };
            let mut cards = kept.lock().unwrap();
            let shown = cards.entry(id.to_owned()).or_default();
            if shown.last() != Some(&progress.text) {
                shown.push(progress.text.clone());
            }
        });
        let watch = async {
            while !done(&cards.lock().unwrap()) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let ended = tokio::time::timeout(Duration::from_secs(120), async {
            tokio::select! {
                states = run => Some(states),
                () = watch => None,
            }
        })
        .await;
        let cards = cards.lock().unwrap().clone();
        match ended {
            Ok(None) => cards,
            Ok(Some(states)) => panic!("the run ended: {states:?}; {cards:#?}"),
            Err(_) => panic!("timed out: {cards:#?}"),
        }
    }

    /// Whether `step`'s last card ends with `end`.
    fn last_ends(cards: &BTreeMap<String, Vec<String>>, step: &str, end: &str) -> bool {
        cards
            .get(step)
            .and_then(|shown| shown.last())
            .is_some_and(|card| card.contains(end))
    }

    /// Issue #886: a step pinned to a member that isn't connected waits for it, and the boss
    /// wakes the member's Dev Box meanwhile: it starts it, and follows it until it runs. Two
    /// steps waiting for the same member start it once.
    #[tokio::test]
    async fn devbox_woken_when_step_waits_for_away_member() {
        let fake = FakeDevboxes::new(vec![dev_box("beltoalb", 2, None)]);
        let member = ("belton-devbox", Management::Managed, Some("beltoalb"), true);
        let (boss, _) = boss(&fake, &[member]).await;
        let plan =
            Plan::parse("build @belton-devbox do it\ndocs @belton-devbox write docs").unwrap();
        let running = "Dev Box `beltoalb` is running";
        let cards = cards_until(&boss, &SquadStore::default(), &plan, |cards| {
            last_ends(cards, "build", running) && last_ends(cards, "docs", running)
        })
        .await;
        assert_eq!(fake.starts_of("beltoalb"), 1, "{cards:#?}");
        assert_eq!(fake.power("beltoalb"), "Running");
        let wake = boss.devbox_wake("belton-devbox").unwrap();
        assert_eq!(wake.card(), "belton-devbox's Dev Box `beltoalb` is running");
    }

    /// Issue #886: squad work waits, queued on w1, the only member that could take it, and w1 is
    /// full: the boss wakes the Dev Box of another member of the squad. Only the members the
    /// work would go on count: w2 has a free slot, but on a personal machine, which the work of
    /// a work repository's folder skips (#2311); and alice-box, away on a personal machine too,
    /// isn't woken for it. While w1 has a free slot, nothing is woken.
    #[tokio::test]
    async fn devbox_woken_when_squad_work_queued_and_others_full() {
        let fake = FakeDevboxes::new(vec![
            dev_box("alicebox", 2, None),
            dev_box("beltoalb", 2, None),
        ]);
        let mut squads = SquadStore::default();
        let names = ["alice-box", "belton-devbox", "w1", "w2"];
        squads
            .set("devs", names.map(String::from).to_vec())
            .unwrap();
        let plan = Plan::parse("build #devs:app do it").unwrap();
        let app = ShareInfo {
            name: "app".into(),
            access: Access::WorkspaceWrite,
            repo: Some("contoso.ghe.com/acme/app".into()),
            ..Default::default()
        };
        let load = |running| PeerLoad {
            running,
            slots: 1,
            ..PeerLoad::default()
        };
        let place = |w1_running: u32| {
            let fake = &fake;
            let (squads, plan, app) = (&squads, &plan, &app);
            async move {
                let (boss, ids) = boss(
                    fake,
                    &[
                        ("alice-box", Management::Personal, Some("alicebox"), true),
                        ("belton-devbox", Management::Managed, Some("beltoalb"), true),
                        ("w1", Management::Managed, None, false),
                        ("w2", Management::Personal, None, false),
                    ],
                )
                .await;
                let _w1 = boss.stand_in("w1", ids[2], vec![app.clone()], Some(load(w1_running)));
                let _w2 = boss.stand_in("w2", ids[3], vec![app.clone()], Some(load(0)));
                let cards = cards_until(&boss, squads, plan, |cards| {
                    cards.get("build").is_some_and(|shown| !shown.is_empty())
                })
                .await;
                (boss, cards)
            }
        };

        let (boss, cards) = place(0).await;
        assert!(
            cards["build"][0].contains("w2 skipped: a personal machine"),
            "{cards:#?}"
        );
        assert!(!cards["build"][0].contains("Dev Box"), "{cards:#?}");
        assert_eq!(boss.devbox_wake("belton-devbox"), None);
        assert_eq!(fake.server_starts(), 0);

        let (boss, cards) = place(1).await;
        let card = &cards["build"][0];
        assert!(card.starts_with("on w1: "), "{card}");
        assert!(
            card.ends_with("; waking belton-devbox's Dev Box `beltoalb` (checking it…)"),
            "{card}"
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
        assert_eq!(fake.power("beltoalb"), "Running");
        assert_eq!(boss.devbox_wake("alice-box"), None);
        assert_eq!(fake.starts_of("alicebox"), 0);
    }

    /// Issue #886: squad work that waits here for a member, as every member that could take it
    /// is full (here w1's queue is full; also at its hourly limit, its folder busy, or on a
    /// personal machine for a work repository's work), wakes the Dev Box of another member of the
    /// squad, and the step's card says so and follows the wake, as a pinned step's does. A squad
    /// step that fails now, as no member of its squad is connected, wakes no Dev Box.
    #[tokio::test]
    async fn devbox_woken_while_squad_work_waits_and_its_card_says_so() {
        let fake = FakeDevboxes::new(vec![dev_box("beltoalb", 20, None)]);
        let mut squads = SquadStore::default();
        let devs = ["belton-devbox", "w1"].map(String::from).to_vec();
        squads.set("devs", devs).unwrap();
        squads.set("boxes", vec!["belton-devbox".into()]).unwrap();
        let (boss, ids) = boss(
            &fake,
            &[
                ("belton-devbox", Management::Managed, Some("beltoalb"), true),
                ("w1", Management::Managed, None, false),
            ],
        )
        .await;

        // No member of #boxes is connected: the step fails, and nothing is woken.
        let plan = Plan::parse("lone #boxes do it").unwrap();
        let ctx = RunContext::default();
        let run = run_plan_with(&boss, &squads, &plan, &ctx, |_, _| {});
        let states = tokio::time::timeout(Duration::from_secs(60), run)
            .await
            .unwrap();
        assert!(
            matches!(states["lone"], StepState::Failed { .. }),
            "{states:?}"
        );
        assert_eq!(boss.devbox_wake("belton-devbox"), None);
        assert_eq!(fake.server_starts(), 0);

        // w1's queue is full, so the step waits here: its card follows belton-devbox's wake.
        let app = ShareInfo {
            name: "app".into(),
            access: Access::WorkspaceWrite,
            ..Default::default()
        };
        let full = PeerLoad {
            running: 1,
            slots: 1,
            queued: 2,
            queue_limit: Some(2),
            ..PeerLoad::default()
        };
        let _w1 = boss.stand_in("w1", ids[1], vec![app], Some(full));
        let plan = Plan::parse("build #devs:app do it").unwrap();
        let cards = cards_until(&boss, &squads, &plan, |cards| {
            last_ends(cards, "build", "is running")
        })
        .await;
        let shown = &cards["build"];
        let checking = "waking belton-devbox's Dev Box `beltoalb` (checking it…)";
        let waits = shown[0]
            .strip_suffix(checking)
            .unwrap_or_else(|| panic!("{shown:#?}"));
        assert!(waits.starts_with("waiting: "), "{shown:#?}");
        assert!(waits.contains("w1's queue is full, 2 of 2"), "{shown:#?}");
        assert_eq!(
            shown[..],
            [
                format!("{waits}{checking}"),
                format!("{waits}waking belton-devbox's Dev Box `beltoalb` (starting…)"),
                format!("{waits}belton-devbox's Dev Box `beltoalb` is running"),
            ]
        );
        assert_eq!(fake.starts_of("beltoalb"), 1);
        assert_eq!(fake.power("beltoalb"), "Running");
    }

    /// Issue #886: checking where squad work could go, as the Run task draft's image check
    /// (`/api/images/takes`), the image check of plans and ideas, and a refused send's retry
    /// without images do (`squad_choice_with`), wakes no Dev Box, though every member that could
    /// take it is full; sending it (`squad_choice`) does.
    #[tokio::test]
    async fn checking_where_squad_work_could_go_wakes_no_devbox() {
        let fake = FakeDevboxes::new(vec![dev_box("beltoalb", 2, None)]);
        let mut squads = SquadStore::default();
        let devs = ["belton-devbox", "w1"].map(String::from).to_vec();
        squads.set("devs", devs).unwrap();
        let (boss, ids) = boss(
            &fake,
            &[
                ("belton-devbox", Management::Managed, Some("beltoalb"), true),
                ("w1", Management::Managed, None, false),
            ],
        )
        .await;
        let app = ShareInfo {
            name: "app".into(),
            access: Access::WorkspaceWrite,
            ..Default::default()
        };
        let busy = PeerLoad {
            running: 1,
            slots: 1,
            ..PeerLoad::default()
        };
        let _w1 = boss.stand_in("w1", ids[1], vec![app], Some(busy));
        let mut task = LlmTask::new(Provider::Copilot, "do it");
        task.share = Some("app".into());
        let none = HashSet::new();

        for images in [false, true] {
            let _ = crate::plan::squad_choice_with(&boss, &squads, "devs", &task, &none, images);
        }
        assert_eq!(boss.devbox_wake("belton-devbox"), None);
        assert_eq!(fake.server_starts(), 0);

        let sent = crate::plan::squad_choice(&boss, &squads, "devs", &task, &none).unwrap();
        assert_eq!(sent.peer.name, "w1");
        let why = sent.why.unwrap_or_default();
        assert!(
            why.contains("waking belton-devbox's Dev Box `beltoalb`"),
            "{why}"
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

    /// Issue #886: the card of a step that waits for its member while the boss wakes the
    /// member's Dev Box follows the wake: it checks the Dev Box, starts it, and it runs; or its
    /// start fails, and the card says why. Each card says where the step goes if its member
    /// stays away.
    #[tokio::test]
    async fn step_card_says_waking_devbox() {
        let fake = FakeDevboxes::new(vec![
            dev_box("beltoalb", 20, None),
            dev_box(
                "failing-box",
                20,
                Some("There isn't enough capacity in the pool"),
            ),
        ]);
        let (boss, _) = boss(
            &fake,
            &[
                ("belton-devbox", Management::Managed, Some("beltoalb"), true),
                (
                    "belton-devbox2",
                    Management::Managed,
                    Some("failing-box"),
                    true,
                ),
            ],
        )
        .await;
        let plan =
            Plan::parse("build @belton-devbox do it\ndocs @belton-devbox2 write docs").unwrap();
        let cards = cards_until(&boss, &SquadStore::default(), &plan, |cards| {
            last_ends(cards, "build", "is running") && last_ends(cards, "docs", "couldn't wake")
        })
        .await;
        let moves = |peer: &str| format!("; it moves to #any if {peer} stays away for 10 minutes");
        let gone = "belton-devbox is not connected; ";
        let then = moves("belton-devbox");
        assert_eq!(
            cards["build"],
            [
                format!("{gone}waking belton-devbox's Dev Box `beltoalb` (checking it…){then}"),
                format!("{gone}waking belton-devbox's Dev Box `beltoalb` (starting…){then}"),
                format!("{gone}belton-devbox's Dev Box `beltoalb` is running{then}"),
            ]
        );
        let gone = "belton-devbox2 is not connected; ";
        let then = moves("belton-devbox2");
        assert_eq!(
            cards["docs"],
            [
                format!("{gone}waking belton-devbox2's Dev Box `failing-box` (checking it…){then}"),
                format!("{gone}waking belton-devbox2's Dev Box `failing-box` (starting…){then}"),
                format!(
                    "{gone}couldn't wake belton-devbox2's Dev Box `failing-box`: its start \
                     failed: There isn't enough capacity in the pool{then}"
                ),
            ]
        );
    }
}
