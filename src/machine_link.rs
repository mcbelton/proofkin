//! An agent in WSL and the Windows that hosts it (issue #2268). WSL's Linux runs on the same
//! machine as Windows, but an agent there keeps a Proofkin home of its own, so it reported a
//! machine of its own: a boss counted its tasks apart from the Windows agents', each against a
//! task budget, and the two each took the whole machine.
//!
//! - As it starts, an agent in WSL reads its host's identity ([`host_of`]): it asks Windows,
//!   through WSL's interop, where Windows' Proofkin home is (`cmd.exe /d /c set`, then
//!   `wslpath -u`), reads the machine ID there, and registers its own endpoint ID in that
//!   home's [`GUESTS`] folder. It reports that machine ID as its host's
//!   ([`MachineInfo::host`]). When it can't, it reports its own machine, as before, and says
//!   why.
//! - The agents on Windows report the endpoint IDs registered in their home as their
//!   machine's guests ([`guests`]).
//! - A boss counts a guest with its host's agents only when both agree ([`merge`]): the guest
//!   names the host, and the host's report names the guest's endpoint ID, which only something
//!   that writes the host's Proofkin home put there. The guest then reports the host's machine
//!   (its ID, task budget and resources) with the tasks and checks of every home on it added
//!   up: one machine, one task budget and one capacity check ([`join_history`]). A link the
//!   host doesn't confirm, one to a machine the boss doesn't see, or to one that is itself a
//!   guest, changes nothing; nor does a guest's own task budget: what an agent reports can't
//!   join it to another machine, nor take from that machine's budget.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use iroh::EndpointId;

use crate::agent::PeerInfo;
use crate::protocol::{MachineInfo, MachineSample};
use crate::setup::ToolError;
use crate::work_folders::{Os, OsFacts};

/// The folder of a Proofkin home where the agents in WSL on its machine register: a file named
/// by each one's endpoint ID.
pub const GUESTS: &str = "machine-guests";
/// The most guests a machine reports: those registered last.
const MOST_GUESTS: usize = 16;
/// How far apart a guest's sample and its host's may be taken to be one moment, in
/// milliseconds: each agent samples its machine every 15 seconds.
const SAME_MOMENT_MS: u64 = 15_000;

/// The machine ID of the Windows that hosts this agent, `endpoint`, when it runs in WSL: read
/// through WSL's interop from Windows' Proofkin home, where it registers `endpoint` as that
/// machine's guest. None outside WSL; why not, when it can't (see the module's doc).
pub fn host_of(facts: &dyn OsFacts, endpoint: &EndpointId) -> Result<Option<String>, String> {
    if facts.os() != Os::Wsl {
        return Ok(None);
    }
    let home = windows_home(facts)?;
    let path = home.join("machine-id");
    let id = match fs::read_to_string(&path) {
        Ok(text) => crate::check_slots::machine_id(text.trim())
            .ok_or_else(|| format!("{} doesn't hold a machine ID", path.display()))?,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(format!(
                "no agent has run on its Windows yet: {} isn't there",
                path.display()
            ));
        }
        Err(error) => return Err(format!("couldn't read {}: {error}", path.display())),
    };
    let guests = home.join(GUESTS);
    fs::create_dir_all(&guests)
        .and_then(|()| fs::write(guests.join(endpoint.to_string()), b""))
        .map_err(|error| format!("couldn't register it in {}: {error}", guests.display()))?;
    Ok(Some(id))
}

/// Windows' Proofkin home, as this Linux reaches it: Windows' `PROOFKIN_HOME`, else `.proofkin`
/// in its account's folder (or `.p2pagents`, from before the rename, while that's all there
/// is), as [`crate::profile::data_root`] finds it on Windows.
fn windows_home(facts: &dyn OsFacts) -> Result<PathBuf, String> {
    let set = facts
        .run("cmd.exe", &["/d", "/c", "set"])
        .map_err(|error| match error {
            ToolError::Missing => "WSL's interop didn't start cmd.exe: interop, or Windows' PATH \
                                   in WSL, is off in /etc/wsl.conf"
                .to_owned(),
            ToolError::Failed(said) => format!("cmd.exe /d /c set failed: {}", said.trim()),
        })?;
    let var = |name: &str| {
        set.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            (key.trim().eq_ignore_ascii_case(name) && !value.is_empty()).then(|| value.to_owned())
        })
    };
    let (windows, named) = match var("PROOFKIN_HOME") {
        Some(home) => (home, false),
        None => match var("USERPROFILE") {
            Some(folder) => (folder, true),
            None => return Err("Windows didn't say its account's folder (USERPROFILE)".to_owned()),
        },
    };
    let said = facts
        .run("wslpath", &["-u", &windows])
        .map_err(|error| match error {
            ToolError::Missing => "this WSL has no wslpath".to_owned(),
            ToolError::Failed(said) => format!("wslpath couldn't reach {windows}: {}", said.trim()),
        })?;
    let folder = PathBuf::from(said.trim());
    if !named {
        return Ok(folder);
    }
    let (current, legacy) = (folder.join(".proofkin"), folder.join(".p2pagents"));
    Ok(match !current.exists() && legacy.exists() {
        true => legacy,
        false => current,
    })
}

/// The endpoint IDs of the agents in WSL registered in the Proofkin home `home` as running on
/// its machine (see [`host_of`]): at most [`MOST_GUESTS`], those registered last, in order.
pub(crate) fn guests(home: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(home.join(GUESTS)) else {
        return Vec::new();
    };
    let mut found: Vec<(SystemTime, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().to_str()?.parse::<EndpointId>().ok()?;
            let at = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((at, id.to_string()))
        })
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found.truncate(MOST_GUESTS);
    let mut guests: Vec<String> = found.into_iter().map(|(_, id)| id).collect();
    guests.sort_unstable();
    guests
}

/// The machine of each of `peers` as a boss counts it, with its own machine's report `own`:
///
/// - Reports from one Proofkin home can arrive at different times: its peers get the busier
///   one until they agree, never their sum, so they get the same machine load.
/// - A guest in WSL that its host confirms (#2268, see the module's doc) gets its host's
///   machine, with the tasks and checks of the host's home and of its guests' homes added up,
///   and keeps its own limits; the host's agents get the same machine.
pub(crate) fn merge(peers: &mut [PeerInfo], own: Option<&MachineInfo>) {
    // The guests each machine confirms: those any of its reports names. A guest's report
    // confirms none.
    let mut confirmed: HashMap<&str, HashSet<&str>> = HashMap::new();
    for report in peers
        .iter()
        .filter_map(|peer| peer.machine.as_ref())
        .chain(own)
    {
        if report.host.is_none() {
            confirmed
                .entry(report.id.as_str())
                .or_default()
                .extend(report.guests.iter().map(String::as_str));
        }
    }
    // The host each peer joins, if it is a guest its host confirms.
    let joins: Vec<Option<String>> = peers
        .iter()
        .map(|peer| {
            let report = peer.machine.as_ref()?;
            let host = report.host.as_ref().filter(|host| **host != report.id)?;
            let id = peer.id.to_string();
            confirmed
                .get(host.as_str())?
                .contains(id.as_str())
                .then(|| host.clone())
        })
        .collect();
    // Each home's busier report; a guest's home's by its guests' own reports alone.
    let mut homes: HashMap<String, MachineInfo> = HashMap::new();
    let mut guest_homes: HashMap<String, HashMap<String, MachineInfo>> = HashMap::new();
    for (peer, host) in peers.iter().zip(&joins) {
        let Some(report) = &peer.machine else {
            continue;
        };
        keep_busier(homes.entry(report.id.clone()), report);
        if let Some(host) = host {
            let home = guest_homes.entry(host.clone()).or_default();
            keep_busier(home.entry(report.id.clone()), report);
        }
    }
    // Each host's machine, with its guests' homes counted.
    let mut joined: HashMap<String, MachineInfo> = HashMap::new();
    for (host, guests) in &guest_homes {
        let base = homes
            .get(host)
            .filter(|report| report.host.is_none())
            .or_else(|| own.filter(|own| own.id == *host && own.host.is_none()));
        let Some(mut machine) = base.cloned() else {
            continue;
        };
        for guest in guests.values() {
            machine.tasks_running = machine.tasks_running.saturating_add(guest.tasks_running);
            machine.checks_running = machine.checks_running.saturating_add(guest.checks_running);
            machine.checks_waiting = machine.checks_waiting.saturating_add(guest.checks_waiting);
            machine.check_slots = match (machine.check_slots, guest.check_slots) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                (a, b) => a.or(b),
            };
        }
        joined.insert(host.clone(), machine);
    }
    for (peer, host) in peers.iter_mut().zip(joins) {
        let Some(report) = peer.machine.as_mut() else {
            continue;
        };
        if let Some(machine) = host.and_then(|host| joined.get(&host)) {
            // A guest: its host's machine, with its own limits.
            let (limits, owner) = (report.limits, report.owner.take());
            let home = std::mem::take(&mut report.id);
            *report = MachineInfo {
                limits,
                owner,
                joined_from: Some(home),
                ..machine.clone()
            };
        } else if let Some(machine) = joined.get(&report.id) {
            *report = machine.clone();
        } else if let Some(machine) = homes.get(&report.id) {
            *report = machine.clone();
        }
    }
}

/// Keeps `report` in `slot` unless the report there is at least as busy.
fn keep_busier(slot: Entry<'_, String, MachineInfo>, report: &MachineInfo) {
    match slot {
        Entry::Vacant(slot) => {
            slot.insert(report.clone());
        }
        Entry::Occupied(mut slot) => {
            let kept = slot.get();
            if (report.load(), report.checks_running) > (kept.load(), kept.checks_running) {
                slot.insert(report.clone());
            }
        }
    }
}

/// Each machine's last `history` as a boss counts it (#2268), with `peers` as [`merge`] left
/// them: a host's samples, or else its first guest's home's, with the tasks and checks its
/// other homes ran at the same moment added.
pub(crate) fn join_history(history: &mut BTreeMap<String, Vec<MachineSample>>, peers: &[PeerInfo]) {
    let mut hosts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for machine in peers.iter().filter_map(|peer| peer.machine.as_ref()) {
        if let Some(home) = &machine.joined_from {
            hosts
                .entry(machine.id.clone())
                .or_default()
                .insert(home.clone());
        }
    }
    for (host, guests) in hosts {
        let mut homes: Vec<Vec<MachineSample>> = std::iter::once(&host)
            .chain(&guests)
            .map(|home| history.get(home).cloned().unwrap_or_default())
            .collect();
        let Some(first) = homes.iter().position(|samples| !samples.is_empty()) else {
            continue;
        };
        let mut samples = homes.remove(first);
        for sample in &mut samples {
            for other in &homes {
                if let Some(near) = nearest(other, sample.at_ms) {
                    sample.tasks = sample.tasks.saturating_add(near.tasks);
                    sample.checks = sample.checks.saturating_add(near.checks);
                }
            }
        }
        history.insert(host, samples);
    }
}

/// The one of `samples` (oldest first) taken nearest `at_ms`, within [`SAME_MOMENT_MS`].
fn nearest(samples: &[MachineSample], at_ms: u64) -> Option<&MachineSample> {
    let after = samples.partition_point(|sample| sample.at_ms < at_ms);
    [after.checked_sub(1), Some(after)]
        .into_iter()
        .flatten()
        .filter_map(|at| samples.get(at))
        .min_by_key(|sample| sample.at_ms.abs_diff(at_ms))
        .filter(|sample| sample.at_ms.abs_diff(at_ms) <= SAME_MOMENT_MS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_folders::fake::Fake;

    const HOST: &str = "6c1d2f3a-0000-4000-8000-0000000000a1";
    const GUEST: &str = "6c1d2f3a-0000-4000-8000-0000000000b2";

    fn endpoint() -> EndpointId {
        iroh::SecretKey::generate().public()
    }

    /// WSL whose Windows answers `set` with `vars` and puts its account's folder, and any
    /// `PROOFKIN_HOME`, at `folder`.
    fn wsl(vars: &str, folder: &Path) -> Fake {
        let folder = format!("{}\n", folder.to_string_lossy());
        Fake::new(Os::Wsl)
            .answer("cmd.exe /d /c set", Ok(vars))
            .answer_prefix("wslpath -u ", Ok(folder.as_str()))
    }

    /// #2268: in WSL, an agent reads its Windows host's machine ID through WSL's interop, from
    /// Windows' Proofkin home (its own folder, or `PROOFKIN_HOME`), and registers its endpoint
    /// ID there, which the host's agents then report as their machine's guest. Outside WSL it
    /// has no host; when it can't read the host's ID it keeps its own, and says why.
    #[test]
    fn a_wsl_agent_reads_its_windows_hosts_machine_id_or_says_why_it_keeps_its_own() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join(".proofkin");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("machine-id"), format!("{HOST}\n")).unwrap();
        let vars = "ComSpec=C:\\Windows\\system32\\cmd.exe\r\nUSERPROFILE=C:\\Users\\me\r\n";
        let facts = wsl(vars, folder.path());
        let me = endpoint();
        assert_eq!(host_of(&facts, &me), Ok(Some(HOST.to_owned())));
        assert_eq!(
            facts.ran(),
            ["cmd.exe /d /c set", r"wslpath -u C:\Users\me"]
        );
        assert_eq!(guests(&home), [me.to_string()]);
        assert_eq!(
            host_of(&Fake::new(Os::Windows), &me),
            Ok(None),
            "a Windows agent is its own host"
        );
        assert_eq!(host_of(&Fake::new(Os::Linux), &me), Ok(None));

        // Windows' PROOFKIN_HOME names its home itself.
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(elsewhere.path().join("machine-id"), GUEST).unwrap();
        let set = "PROOFKIN_HOME=D:\\proofkin\r\nUSERPROFILE=C:\\Users\\me\r\n";
        let named = wsl(set, elsewhere.path());
        assert_eq!(host_of(&named, &me), Ok(Some(GUEST.to_owned())));
        assert_eq!(named.ran()[1], r"wslpath -u D:\proofkin");

        let empty = tempfile::tempdir().unwrap();
        let why = host_of(&wsl(vars, empty.path()), &me).unwrap_err();
        let missing = empty.path().join(".proofkin").join("machine-id");
        assert_eq!(
            why,
            format!(
                "no agent has run on its Windows yet: {} isn't there",
                missing.display()
            )
        );
        let no_interop = Fake::new(Os::Wsl).answer("cmd.exe /d /c set", Err(ToolError::Missing));
        assert_eq!(
            host_of(&no_interop, &me),
            Err(
                "WSL's interop didn't start cmd.exe: interop, or Windows' PATH in WSL, is off in \
                 /etc/wsl.conf"
                    .to_owned()
            )
        );
        fs::write(home.join("machine-id"), "example-host.local").unwrap();
        let why = host_of(&wsl(vars, folder.path()), &me).unwrap_err();
        assert!(why.ends_with("doesn't hold a machine ID"), "{why}");
    }

    const STRAY: &str = "6c1d2f3a-0000-4000-8000-0000000000c3";
    const NESTED: &str = "6c1d2f3a-0000-4000-8000-0000000000d4";
    const OTHER: &str = "6c1d2f3a-0000-4000-8000-0000000000e5";

    /// A report of machine `id` running `tasks` tasks and a check, under `budget`.
    fn report(id: &str, tasks: u32, budget: Option<u32>) -> MachineInfo {
        MachineInfo {
            id: id.to_owned(),
            tasks_running: tasks,
            checks_running: 1,
            checks_waiting: 0,
            resources: None,
            task_budget: budget,
            check_slots: Some(2),
            limits: Default::default(),
            owner: None,
            host: None,
            guests: Vec::new(),
            moved: None,
            joined_from: None,
        }
    }

    fn peer(name: &str, id: EndpointId, machine: MachineInfo) -> PeerInfo {
        PeerInfo {
            name: name.into(),
            version: None,
            id,
            capabilities: Vec::new(),
            shares: Vec::new(),
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: Some(machine),
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    fn machine<'a>(peers: &'a [PeerInfo], name: &str) -> &'a MachineInfo {
        peers
            .iter()
            .find(|peer| peer.name == name)
            .and_then(|peer| peer.machine.as_ref())
            .unwrap()
    }

    /// #2268: a WSL agent whose Windows host confirms it counts with the host's agents as one
    /// machine: the host's ID, resources and task budget (not the guest's own), the tasks and
    /// checks of both homes, and its own limits. A report naming a host that doesn't confirm
    /// its agent, another agent's copy of the guest's report, and a link to a machine that is
    /// itself a guest join nothing and take nothing from the host's budget; an agent on another
    /// machine stays as it was. The boss's own machine can be the host; one it doesn't see
    /// can't.
    #[test]
    fn a_wsl_agent_counts_with_its_windows_host_only_when_the_host_confirms_it() {
        let [win, wsl, stray, copy, nested, other] = std::array::from_fn(|_| endpoint());
        let mut host = report(HOST, 2, Some(4));
        host.guests = vec![wsl.to_string()];
        host.resources = Some(crate::protocol::MachineResources {
            processors: Some(16),
            ..Default::default()
        });
        let mut guest = report(GUEST, 1, Some(1));
        guest.host = Some(HOST.to_owned());
        guest.guests = vec![nested.to_string()];
        guest.limits.disk_floor = Some(1 << 30);
        guest.resources = Some(crate::protocol::MachineResources {
            processors: Some(8),
            ..Default::default()
        });
        let mut stray_report = report(STRAY, 3, None);
        stray_report.host = Some(HOST.to_owned());
        let copied = MachineInfo {
            tasks_running: 5,
            ..guest.clone()
        };
        let mut nested_report = report(NESTED, 2, None);
        nested_report.host = Some(GUEST.to_owned());
        let mut peers = vec![
            peer("win", win, host.clone()),
            peer("wsl", wsl, guest.clone()),
            peer("stray", stray, stray_report.clone()),
            peer("copy", copy, copied.clone()),
            peer("nested", nested, nested_report.clone()),
            peer("other", other, report(OTHER, 1, Some(2))),
        ];
        merge(&mut peers, None);

        let joined = MachineInfo {
            tasks_running: 3,
            checks_running: 2,
            check_slots: Some(4),
            ..host.clone()
        };
        assert_eq!(*machine(&peers, "win"), joined);
        assert_eq!(
            *machine(&peers, "wsl"),
            MachineInfo {
                limits: guest.limits,
                joined_from: Some(GUEST.to_owned()),
                ..joined.clone()
            }
        );
        assert_eq!(*machine(&peers, "stray"), stray_report);
        assert_eq!(
            *machine(&peers, "copy"),
            copied,
            "the busier of its home's reports"
        );
        assert_eq!(*machine(&peers, "nested"), nested_report);
        assert_eq!(*machine(&peers, "other"), report(OTHER, 1, Some(2)));

        let mut alone = vec![peer("wsl", wsl, guest.clone())];
        merge(&mut alone, Some(&host));
        assert_eq!(
            (
                machine(&alone, "wsl").id.as_str(),
                machine(&alone, "wsl").tasks_running
            ),
            (HOST, 3),
            "the boss's own machine hosts it"
        );
        let mut unseen = vec![peer("wsl", wsl, guest.clone())];
        merge(&mut unseen, None);
        assert_eq!(*machine(&unseen, "wsl"), guest);
    }

    /// #2268: a joined machine's last hour counts the tasks and checks its guest ran at the
    /// same moment as its host's samples; without samples of the host's (the boss's own
    /// machine sends it none), the guest's samples are the machine's.
    #[test]
    fn a_joined_machines_last_hour_counts_its_guests_tasks() {
        let wsl = endpoint();
        let mut host = report(HOST, 1, Some(4));
        host.guests = vec![wsl.to_string()];
        let mut guest = report(GUEST, 1, None);
        guest.host = Some(HOST.to_owned());
        let mut peers = vec![
            peer("win", endpoint(), host.clone()),
            peer("wsl", wsl, guest.clone()),
        ];
        merge(&mut peers, None);
        let at = |at_ms: u64, tasks: u32| MachineSample {
            at_ms,
            tasks,
            checks: tasks,
            ..MachineSample::default()
        };
        let mut history = BTreeMap::from([
            (HOST.to_owned(), vec![at(100_000, 2), at(160_000, 1)]),
            (GUEST.to_owned(), vec![at(105_000, 2), at(200_000, 3)]),
        ]);
        join_history(&mut history, &peers);
        let counted: Vec<(u32, u32)> = history[HOST].iter().map(|s| (s.tasks, s.checks)).collect();
        // The guest's sample 5 s from the host's first counts; none is that near its second.
        assert_eq!(counted, [(4, 4), (1, 1)]);

        let mut alone = vec![peer("wsl", wsl, guest)];
        merge(&mut alone, Some(&host));
        let mut only = BTreeMap::from([(GUEST.to_owned(), vec![at(105_000, 2)])]);
        join_history(&mut only, &alone);
        assert_eq!(only[HOST], [at(105_000, 2)]);
    }
}
