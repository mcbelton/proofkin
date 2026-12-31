//! An agent in WSL and the Windows that hosts it (issue #2268). WSL's Linux runs on the same
//! machine as Windows, but an agent there keeps a Proofkin home of its own, so it reported a
//! machine of its own: a boss counted its tasks apart from the Windows agents', each against a
//! task budget, and the two each took the whole machine.
//!
//! - As it starts, an agent in WSL reads its host's identity ([`host_of`]): it asks Windows,
//!   through WSL's interop, where Windows' Proofkin home is (`cmd.exe /d /c set`, then
//!   `wslpath -u`), reads the machine ID there, and registers its own endpoint ID in that
//!   home's [`GUESTS`] folder, again every hour while it runs ([`HostLink::renew`]). It reports
//!   that machine ID as its host's ([`MachineInfo::host`]). When it can't, it reports its own
//!   machine, as before, and says why; an agent whose `PROOFKIN_HOME` names a home other than
//!   the account's own, as a test's does, doesn't register.
//! - The agents on Windows report the endpoint IDs registered in their home as their
//!   machine's guests ([`guests`]), and forget a registration not renewed for a day.
//! - A boss counts a guest with its host's agents only when both agree ([`merge`]): the guest
//!   names the host, and the host's report names the guest's endpoint ID, which only something
//!   that writes the host's Proofkin home put there. The guest then reports the host's machine
//!   (its ID, its task budget, the least the host's agents enforce (#2408), and its resources)
//!   with the tasks and checks of every home on it added up: one machine, one task budget and
//!   one capacity check ([`join_history`]). Tasks count by home, so every other agent of that
//!   guest's home gets the same machine, though the host doesn't name it (an owner's digital
//!   worker whose start couldn't read the host, say): its report adds nothing to the count. A
//!   link the host doesn't confirm, one to a machine the boss doesn't see, or to one that is
//!   itself a guest, changes nothing; nor does a guest's own task budget: what an agent
//!   reports can't join its home to another machine, nor take from that machine's budget.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use iroh::EndpointId;

use crate::agent::PeerInfo;
use crate::protocol::{MachineBudgets, MachineInfo, MachineSample};
use crate::setup::ToolError;
use crate::work_folders::{Os, OsFacts};

/// The folder of a Proofkin home where the agents in WSL on its machine register: a file named
/// by each one's endpoint ID.
pub const GUESTS: &str = "machine-guests";
/// The most guests a machine reports: those registered last.
const MOST_GUESTS: usize = 16;
/// How often an agent in WSL registers again as its host's guest while it runs (see
/// [`HostLink::renew`]).
pub(crate) const RENEW_EVERY: Duration = Duration::from_secs(60 * 60);
/// How long a host's agents keep a registration its agent didn't renew: a day, long after its
/// agent stopped, or a test's did.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);
/// How far apart a guest's sample and its host's may be taken to be one moment, in
/// milliseconds: each agent samples its machine every 15 seconds.
const SAME_MOMENT_MS: u64 = 15_000;

/// An agent in WSL's link to the Windows that hosts it (see [`host_of`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostLink {
    /// The host's machine ID, which the agent reports as its host's.
    pub id: String,
    /// Its registration in the host's Proofkin home, a file named by its endpoint ID.
    pub registration: PathBuf,
}

impl HostLink {
    /// Registers the agent again, as it does every [`RENEW_EVERY`] while it runs: its host's
    /// agents forget a registration that wasn't for a day (see [`guests`]). Writing the time
    /// in it lets the host's file system date it, on Windows' clock.
    pub(crate) fn renew(&self) -> std::io::Result<()> {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        fs::write(&self.registration, now.as_millis().to_string())
    }
}

/// The machine ID of the Windows that hosts this agent, `endpoint`, when it runs in WSL: read
/// through WSL's interop from Windows' Proofkin home, where it registers `endpoint` as that
/// machine's guest. None outside WSL; why not, when it can't (see the module's doc). Only an
/// agent of the account's own Proofkin home (`own_home`, see
/// [`crate::profile::home_is_the_accounts`]) registers: a test's agents, each with a
/// `PROOFKIN_HOME` of its own, never take a real one's place among the host's guests.
pub fn host_of(
    facts: &dyn OsFacts,
    endpoint: &EndpointId,
    own_home: bool,
) -> Result<Option<HostLink>, String> {
    if facts.os() != Os::Wsl {
        return Ok(None);
    }
    if !own_home {
        return Err(
            "PROOFKIN_HOME names a Proofkin home other than the account's own, as a test's \
             does, and only the agents of the account's own home register with its Windows host"
                .to_owned(),
        );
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
    let link = HostLink {
        id,
        registration: guests.join(endpoint.to_string()),
    };
    fs::create_dir_all(&guests)
        .and_then(|()| link.renew())
        .map_err(|error| format!("couldn't register it in {}: {error}", guests.display()))?;
    Ok(Some(link))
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
/// its machine (see [`host_of`]): at most [`MOST_GUESTS`], those registered last, in order. A
/// registration not renewed for [`STALE`] goes: its agent stopped long ago, or was a test's.
pub(crate) fn guests(home: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(home.join(GUESTS)) else {
        return Vec::new();
    };
    let now = SystemTime::now();
    let mut found: Vec<(SystemTime, String)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.parse::<EndpointId>().ok())
        else {
            continue;
        };
        let at = entry.metadata().and_then(|meta| meta.modified()).ok();
        if at.is_some_and(|at| now.duration_since(at).is_ok_and(|age| age > STALE)) {
            let _ = fs::remove_file(entry.path());
            continue;
        }
        found.push((at.unwrap_or(SystemTime::UNIX_EPOCH), id.to_string()));
    }
    found.sort_by(|a, b| b.cmp(a));
    found.truncate(MOST_GUESTS);
    let mut guests: Vec<String> = found.into_iter().map(|(_, id)| id).collect();
    guests.sort_unstable();
    guests
}

/// The machine of each of `peers` as a boss counts it, with its own machine's report `own`:
///
/// - Reports from one Proofkin home can arrive at different times: its peers get the busier
///   one's work until they agree, never their sum, so they get the same machine load.
/// - Each agent of a home enforces its own task budget against all the home's tasks, and an
///   agent without one starts tasks whatever the others' (#2408): its peers get the least
///   budget any of its agents reports, which one without a budget doesn't erase, and say which
///   agents enforce one and which run without one ([`MachineInfo::budgets`]).
/// - Each peer keeps its own limits and its owner's limits and bounds, never those of the
///   report that was busier.
/// - A guest in WSL that its host confirms (#2268, see the module's doc) gets its host's
///   machine, with the tasks and checks of the host's home and of its guests' homes added up;
///   the host's agents get the same machine, and so does every other agent of a confirmed
///   guest's home, whose report adds nothing to the count.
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
    // Each home's busier report, and the task budget each of its agents enforces; a guest's
    // home's by its guests' own reports alone.
    let mut homes: HashMap<String, MachineInfo> = HashMap::new();
    let mut budgets: HashMap<String, MachineBudgets> = HashMap::new();
    let mut guest_homes: HashMap<String, HashMap<String, MachineInfo>> = HashMap::new();
    for (peer, host) in peers.iter().zip(&joins) {
        let Some(report) = &peer.machine else {
            continue;
        };
        keep_busier(homes.entry(report.id.clone()), report);
        let agents = budgets.entry(report.id.clone()).or_default();
        match report.task_budget {
            Some(budget) => {
                agents.enforced.insert(peer.name.clone(), budget);
            }
            None => agents.without.push(peer.name.clone()),
        }
        if let Some(host) = host {
            let home = guest_homes.entry(host.clone()).or_default();
            keep_busier(home.entry(report.id.clone()), report);
        }
    }
    // Each home's task budget: the least its agents enforce, whichever report was busier.
    for (id, machine) in &mut homes {
        let mut agents = budgets.remove(id).unwrap_or_default();
        agents.without.sort_unstable();
        machine.task_budget = agents.enforced.values().min().copied();
        machine.budgets = agents;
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
        for (home, guest) in guests {
            if let Some(MachineInfo { budgets: own, .. }) = homes.get(home) {
                let enforced = own
                    .enforced
                    .iter()
                    .map(|(name, n)| (name.clone(), Some(*n)));
                let without = own.without.iter().map(|name| (name.clone(), None));
                machine.budgets.guests.extend(enforced.chain(without));
            }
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
    // The host each joined guest's home is on, the first by ID should two confirm it: every
    // agent of that home counts with it, as tasks count by home, though the host names only one
    // (an owner's digital worker whose start couldn't read the host shares the owner's home).
    let mut home_hosts: BTreeMap<&str, &str> = BTreeMap::new();
    for (host, guests) in guest_homes
        .iter()
        .filter(|(host, _)| joined.contains_key(*host))
    {
        for home in guests.keys() {
            let known = home_hosts.entry(home.as_str()).or_insert(host.as_str());
            *known = (*known).min(host.as_str());
        }
    }
    for (peer, host) in peers.iter_mut().zip(joins) {
        let Some(report) = peer.machine.as_mut() else {
            continue;
        };
        let host = host.or_else(|| {
            home_hosts
                .get(report.id.as_str())
                .map(|host| (*host).to_owned())
        });
        let (machine, joined_from) = match host.and_then(|host| joined.get(&host)) {
            // A guest: its host's machine.
            Some(machine) => (machine, Some(report.id.clone())),
            None => match joined.get(&report.id).or_else(|| homes.get(&report.id)) {
                Some(machine) => (machine, None),
                None => continue,
            },
        };
        let (limits, owner) = (report.limits, report.owner.take());
        *report = MachineInfo {
            limits,
            owner,
            joined_from,
            ..machine.clone()
        };
    }
}

/// The machine ID of the Windows that hosts this agent, `endpoint`, whose own report is `own`:
/// only while a report of that machine among `peers`, each as its agent sent it, names this
/// agent as a guest, as [`merge`] asks of every guest.
pub(crate) fn confirmed_host(
    peers: &[PeerInfo],
    own: &MachineInfo,
    endpoint: &EndpointId,
) -> Option<String> {
    let host = own.host.as_ref().filter(|host| **host != own.id)?;
    let endpoint = endpoint.to_string();
    peers
        .iter()
        .filter_map(|peer| peer.machine.as_ref())
        .any(|report| {
            report.id == *host && report.host.is_none() && report.guests.contains(&endpoint)
        })
        .then(|| host.clone())
}

/// What a report says of which machine its agent is on: its home's, its host's and the guests
/// it confirms.
pub(crate) fn link(report: &MachineInfo) -> (&str, Option<&str>, &[String]) {
    (&report.id, report.host.as_deref(), &report.guests)
}

/// The machine each of `peers` that reports one is on, for a boss to keep for when the peer is
/// offline (#4448): the ID [`merge`] gives it, with the boss's own report `own`. A guest in WSL
/// that joined its host's machine, as `kept` says by endpoint ID, stays there while no agent on
/// that host reports, as none can confirm it then, and an agent of its home still names it.
pub(crate) fn machines_to_keep(
    mut peers: Vec<PeerInfo>,
    own: Option<&MachineInfo>,
    kept: &BTreeMap<String, String>,
) -> Vec<(EndpointId, String)> {
    let homes: Vec<Option<String>> = peers
        .iter()
        .map(|peer| Some(peer.machine.as_ref()?.id.clone()))
        .collect();
    let named: HashSet<(String, String)> = peers
        .iter()
        .filter_map(|peer| {
            let report = peer.machine.as_ref()?;
            Some((report.id.clone(), report.host.clone()?))
        })
        .collect();
    merge(&mut peers, own);
    let reports = |host: &String| {
        own.is_some_and(|own| own.id == *host) || homes.iter().flatten().any(|home| home == host)
    };
    peers
        .iter()
        .zip(&homes)
        .filter_map(|(peer, home)| {
            let (now, home) = (&peer.machine.as_ref()?.id, home.as_ref()?);
            let host = kept.get(&peer.id.to_string()).filter(|host| {
                now == home && !reports(host) && named.contains(&(home.clone(), (*host).clone()))
            });
            Some((peer.id, host.unwrap_or(now).clone()))
        })
        .collect()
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
        assert_eq!(
            host_of(&facts, &me, true),
            Ok(Some(HostLink {
                id: HOST.to_owned(),
                registration: home.join(GUESTS).join(me.to_string()),
            }))
        );
        assert_eq!(
            facts.ran(),
            ["cmd.exe /d /c set", r"wslpath -u C:\Users\me"]
        );
        assert_eq!(guests(&home), [me.to_string()]);
        assert_eq!(
            host_of(&Fake::new(Os::Windows), &me, true),
            Ok(None),
            "a Windows agent is its own host"
        );
        assert_eq!(host_of(&Fake::new(Os::Linux), &me, true), Ok(None));

        // Windows' PROOFKIN_HOME names its home itself.
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(elsewhere.path().join("machine-id"), GUEST).unwrap();
        let set = "PROOFKIN_HOME=D:\\proofkin\r\nUSERPROFILE=C:\\Users\\me\r\n";
        let named = wsl(set, elsewhere.path());
        let link = host_of(&named, &me, true).unwrap().unwrap();
        assert_eq!(link.id, GUEST);
        assert_eq!(named.ran()[1], r"wslpath -u D:\proofkin");

        let empty = tempfile::tempdir().unwrap();
        let why = host_of(&wsl(vars, empty.path()), &me, true).unwrap_err();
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
            host_of(&no_interop, &me, true),
            Err(
                "WSL's interop didn't start cmd.exe: interop, or Windows' PATH in WSL, is off in \
                 /etc/wsl.conf"
                    .to_owned()
            )
        );
        fs::write(home.join("machine-id"), "example-host.local").unwrap();
        let why = host_of(&wsl(vars, folder.path()), &me, true).unwrap_err();
        assert!(why.ends_with("doesn't hold a machine ID"), "{why}");
    }

    /// #2268: an agent whose PROOFKIN_HOME names a home other than the account's own, as each
    /// test's does, never registers with the Windows host, so tests can't push the account's
    /// real WSL agents out of the guests its host reports. The host's agents forget a
    /// registration that wasn't renewed for a day, and a running agent renews its own.
    #[test]
    fn a_tests_agent_never_registers_and_a_registration_not_renewed_goes() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join(".proofkin");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("machine-id"), HOST).unwrap();
        let vars = "USERPROFILE=C:\\Users\\me\r\n";
        let test = wsl(vars, folder.path());
        let why = host_of(&test, &endpoint(), false).unwrap_err();
        assert!(
            why.starts_with("PROOFKIN_HOME names a Proofkin home other"),
            "{why}"
        );
        assert!(test.ran().is_empty(), "{:?}", test.ran());
        assert!(guests(&home).is_empty() && !home.join(GUESTS).exists());

        let (stopped, running) = (endpoint(), endpoint());
        let link = |me: &EndpointId| host_of(&wsl(vars, folder.path()), me, true).unwrap();
        let old = link(&stopped).unwrap();
        let day_and_more = SystemTime::now() - STALE - Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&old.registration)
            .unwrap()
            .set_modified(day_and_more)
            .unwrap();
        let mine = link(&running).unwrap();
        assert_eq!(guests(&home), [running.to_string()]);
        assert!(!old.registration.exists(), "a stale registration goes");

        // A running agent renews its registration, though its host's agents removed it.
        fs::remove_file(&mine.registration).unwrap();
        mine.renew().unwrap();
        assert_eq!(guests(&home), [running.to_string()]);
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
            budgets: Default::default(),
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
    /// checks of both homes, and its own limits. Tasks count by home, so every other agent of
    /// the guest's home counts with it too, with its own limits, though the host doesn't name
    /// it: one whose start couldn't read its host, or whose report is busier; its report adds
    /// nothing to the count. A report naming a host that doesn't confirm any agent of its home,
    /// and a link to a machine that is itself a guest, join nothing and take nothing from the
    /// host's budget; an agent on another machine stays as it was. The boss's own machine can
    /// be the host; one it doesn't see can't.
    #[test]
    fn a_wsl_agent_counts_with_its_windows_host_only_when_the_host_confirms_it() {
        let [win, wsl, stray, copy, worker, nested, other] = std::array::from_fn(|_| endpoint());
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
        // An owner's digital worker in the guest's home, whose start couldn't read the host.
        let mut unlinked = MachineInfo {
            host: None,
            guests: Vec::new(),
            ..guest.clone()
        };
        unlinked.limits.disk_floor = Some(2 << 30);
        let mut nested_report = report(NESTED, 2, None);
        nested_report.host = Some(GUEST.to_owned());
        let mut peers = vec![
            peer("win", win, host.clone()),
            peer("wsl", wsl, guest.clone()),
            peer("stray", stray, stray_report.clone()),
            peer("copy", copy, copied.clone()),
            peer("worker", worker, unlinked.clone()),
            peer("nested", nested, nested_report.clone()),
            peer("other", other, report(OTHER, 1, Some(2))),
        ];
        merge(&mut peers, None);

        // The host's own agent enforces its budget; the guest's home's agents are apart, each
        // with its own, as it caps only their own home's tasks.
        let guests = ["copy", "worker", "wsl"].map(|name| (name.to_owned(), Some(1)));
        let joined = MachineInfo {
            tasks_running: 3,
            checks_running: 2,
            check_slots: Some(4),
            budgets: MachineBudgets {
                guests: guests.into(),
                ..agents(&[("win", 4)], &[])
            },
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
        assert_eq!(machine(&peers, "wsl").budget_of("wsl"), Some(1), "its own");
        let page = serde_json::to_value(machine(&peers, "wsl")).unwrap();
        assert_eq!(page["joined_from"], GUEST, "the page tells its home apart");
        assert_eq!(page["budgets"]["guests"]["wsl"], 1);
        assert_eq!(
            *machine(&peers, "stray"),
            MachineInfo {
                budgets: agents(&[], &["stray"]),
                ..stray_report
            }
        );
        for (name, limits) in [("copy", copied.limits), ("worker", unlinked.limits)] {
            assert_eq!(
                *machine(&peers, name),
                MachineInfo {
                    limits,
                    joined_from: Some(GUEST.to_owned()),
                    ..joined.clone()
                },
                "{name}: another agent of the guest's home, adding nothing to the count"
            );
        }
        assert_eq!(
            *machine(&peers, "nested"),
            MachineInfo {
                budgets: agents(&[], &["nested"]),
                ..nested_report
            }
        );
        assert_eq!(
            *machine(&peers, "other"),
            MachineInfo {
                budgets: agents(&[("other", 2)], &[]),
                ..report(OTHER, 1, Some(2))
            }
        );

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
        assert_eq!(
            *machine(&unseen, "wsl"),
            MachineInfo {
                budgets: agents(&[("wsl", 1)], &[]),
                ..guest
            }
        );
    }

    /// #4742: a boss in WSL is on its Windows host's machine only while an agent of that machine
    /// names it as a guest, also with no other agent of its own home connected.
    #[test]
    fn a_boss_in_wsl_is_on_its_hosts_machine_only_while_the_host_names_it() {
        let [boss, win, other] = std::array::from_fn(|_| endpoint());
        let mut own = report(GUEST, 0, None);
        own.host = Some(HOST.to_owned());
        let mut host = report(HOST, 0, None);
        host.guests = vec![boss.to_string()];
        let found = |own: &MachineInfo, report: &MachineInfo| {
            confirmed_host(&[peer("win", win, report.clone())], own, &boss)
        };
        assert_eq!(found(&own, &host).as_deref(), Some(HOST));
        assert_eq!(
            found(&report(GUEST, 0, None), &host),
            None,
            "it has no host"
        );
        let elsewhere = MachineInfo {
            id: OTHER.to_owned(),
            ..host.clone()
        };
        assert_eq!(found(&own, &elsewhere), None, "another machine names it");
        host.guests = vec![other.to_string()];
        assert_eq!(found(&own, &host), None, "its host doesn't name it");
    }

    /// #4448: a boss keeps a WSL agent on its Windows host's machine, also while the host's
    /// agents are offline and can't confirm it, until the host reports without naming it. One
    /// that moves to another machine is there at once.
    #[test]
    fn a_wsl_agent_is_kept_on_its_hosts_machine_while_the_host_is_offline() {
        let [win, wsl] = std::array::from_fn(|_| endpoint());
        let mut host = report(HOST, 0, None);
        host.guests = vec![wsl.to_string()];
        let mut guest = report(GUEST, 0, None);
        guest.host = Some(HOST.to_owned());
        let on_host = BTreeMap::from([(wsl.to_string(), HOST.to_owned())]);
        let unknown = BTreeMap::new();
        let alone = |report: &MachineInfo| vec![peer("wsl", wsl, report.clone())];
        let both = |host: &MachineInfo| {
            vec![
                peer("win", win, host.clone()),
                peer("wsl", wsl, guest.clone()),
            ]
        };
        let is = |id: EndpointId, machine: &str| (id, machine.to_owned());

        assert_eq!(
            machines_to_keep(both(&host), None, &unknown),
            [is(win, HOST), is(wsl, HOST)]
        );
        assert_eq!(
            machines_to_keep(alone(&guest), None, &on_host),
            [is(wsl, HOST)]
        );
        assert_eq!(
            machines_to_keep(alone(&guest), None, &unknown),
            [is(wsl, GUEST)],
            "no host confirmed it yet"
        );
        host.guests.clear();
        assert_eq!(
            machines_to_keep(both(&host), None, &on_host),
            [is(win, HOST), is(wsl, GUEST)]
        );
        assert_eq!(
            machines_to_keep(alone(&report(OTHER, 0, None)), None, &on_host),
            [is(wsl, OTHER)]
        );
    }

    /// The agents of a machine that enforce a task budget, `enforced`, and those `without`
    /// one, as [`MachineInfo::budgets`] names them.
    fn agents(enforced: &[(&str, u32)], without: &[&str]) -> MachineBudgets {
        MachineBudgets {
            enforced: enforced
                .iter()
                .map(|&(name, budget)| (name.to_owned(), budget))
                .collect(),
            without: without.iter().map(|&name| name.to_owned()).collect(),
            guests: BTreeMap::new(),
        }
    }

    /// #2408: on a machine whose agents office and office2 enforce a task budget of 1 and
    /// reader runs without one, each one's report the busiest in turn, every peer's merged
    /// machine keeps the budget of 1, which reader's report doesn't erase, and the busiest
    /// report's work. Each keeps its own limits and its owner's limits and bounds, never the
    /// busiest report's, and the machine says which agents enforce a budget and which don't.
    #[test]
    fn a_machines_task_budget_and_each_agents_own_limits_survive_the_merge() {
        use crate::protocol::{Bounds, LimitRanges, OwnerLimits, ResourceLimits};
        let agents_of = [("office", Some(1)), ("office2", Some(1)), ("reader", None)];
        for (busiest, _) in agents_of {
            let mut peers: Vec<PeerInfo> = agents_of
                .iter()
                .zip(1u32..)
                .map(|(&(name, budget), n)| {
                    let mut report = report(HOST, if name == busiest { 3 } else { 1 }, budget);
                    report.limits.cpu_ceiling = Some(80 + n);
                    let owners = ResourceLimits {
                        tasks: Some(n),
                        ..ResourceLimits::default()
                    };
                    let ranges = LimitRanges {
                        tasks_max: Some(n + 2),
                        ..LimitRanges::default()
                    };
                    report.owner = Some(OwnerLimits {
                        limits: owners,
                        bounds: Bounds::new(&owners, &ranges, None, budget),
                        set_by: (n == 2).then(|| "boss".to_owned()),
                    });
                    peer(name, endpoint(), report)
                })
                .collect();
            let own: Vec<_> = peers
                .iter()
                .map(|peer| {
                    let report = peer.machine.as_ref().unwrap();
                    (report.limits, report.owner.clone())
                })
                .collect();
            merge(&mut peers, None);

            for (peer, (limits, owner)) in peers.iter().zip(own) {
                let merged = peer.machine.as_ref().unwrap();
                let name = &peer.name;
                assert_eq!(
                    (merged.task_budget, merged.tasks_running),
                    (Some(1), 3),
                    "{name}, with {busiest}'s report the busiest"
                );
                assert_eq!(
                    (merged.limits, &merged.owner),
                    (limits, &owner),
                    "{name} keeps its own, with {busiest}'s report the busiest"
                );
                assert_eq!(
                    merged.budgets,
                    agents(&[("office", 1), ("office2", 1)], &["reader"])
                );
                assert_eq!(merged.budget_of("reader"), None);
                assert_eq!(merged.budget_of("office2"), Some(1));
            }
        }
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
