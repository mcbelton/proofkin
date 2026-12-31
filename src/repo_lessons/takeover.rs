//! The boss takes over a compaction that its own peer opened (#4732). Nothing on GitHub says
//! which agent opened a pull request: anyone can write its title, body, branch name and
//! comments, and several agents may share one account. So the boss counts only the word of a
//! connected peer of its owner's own ([`Opened`], from
//! [`LessonsCompactions`](crate::protocol::Message::LessonsCompactions)), and still runs the
//! checks of Follow it on the head ([`compaction::follow_at`]), then and whenever the head
//! changes. A compaction that fails any of this stays foreign.
//!
//! Two agents never act on it at once:
//!
//! 1. the boss records the takeover with a new number ([`OpenedBy::taken`]), tells the peer, and
//!    only waits;
//! 2. the peer, once no repair round of its own runs, records that it leaves the pull request to
//!    its boss ([`LeftTo`]), only waits from then on, and says the number back;
//! 3. the boss, once it hears its number, repairs the pull request, asks for its approval and
//!    merges it as one of its own.
//!
//! The boss gives it back when the peer, connected, no longer says that it opened it or is no
//! longer its owner's own, or when the peer disconnects before it left it. The peer takes it up
//! again once its connected boss no longer says that it follows it. A peer whose boss is away
//! goes on waiting: the boss may still act on GitHub, also once it is no longer marked as its
//! owner's own there. Its owner may then have the peer go on ([`LeftTo::disowned`]). A boss whose
//! lessons are turned off, or whose repository is unlinked, starts nothing more on it
//! ([`withdrawn`]) and says that it follows it until its look and its repair round ended, also a
//! round of a repair it stopped ([`Repair::unfinished`]). So does one that no longer marks the
//! peer as its owner's own. With lessons on or the repository linked again, it acts on it only
//! once the peer left it again.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::compaction::{self, At, REVIEW, Whose};
use super::merge::{RECHECK, short};
use super::proposals::{By, audit, try_tending};
use super::repair::{self, Workers};
use super::{DIR, Following, Github, LessonsPull, Repair, Store, development_skill, line};
use crate::Profile;
use crate::github::{Repo, RepoStore};
use crate::protocol::LessonsCompaction;

/// The peer that opened a compaction the boss took over, on that peer's word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedBy {
    pub name: String,
    /// Its endpoint id.
    pub id: String,
    /// This takeover's number: the peer says it back once it leaves the pull request.
    pub(super) taken: u64,
    /// The peer left it to the boss, which acts on it only since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) left: bool,
}

impl OpenedBy {
    /// Has the peer leave the pull request once more before the boss acts on it: what it said
    /// so far counts no more.
    pub(super) fn again(&mut self) {
        self.taken = self.taken.wrapping_add(1).max(1);
        self.left = false;
    }
}

/// The boss that this agent leaves a compaction it opened to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftTo {
    pub name: String,
    /// Its endpoint id.
    pub id: String,
    /// The number of the boss's takeover.
    pub(super) taken: u64,
    /// It is no longer marked as its owner's own here, but didn't say that it gave it back: only
    /// the owner can tell that it no longer acts on it, and have this agent follow it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) disowned: bool,
}

impl LeftTo {
    /// Why this agent only waits.
    pub(super) fn words(&self) -> String {
        let name = &self.name;
        if self.disowned {
            format!(
                "left to {name}, which you no longer mark as your own and which may still follow \
                 it: choose Follow it to have this agent go on with it, or wait until {name} \
                 connects and gives it back"
            )
        } else {
            format!("left to {name}, this agent's boss, which follows it")
        }
    }
}

/// The compactions a connected peer says it opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub name: String,
    /// Its endpoint id.
    pub id: String,
    /// It is its owner's own: only then does its word count.
    pub own: bool,
    pub compactions: Vec<LessonsCompaction>,
}

/// The compactions a connected peer of its owner's own, or one that this agent left one to, says
/// it took over from this agent.
#[derive(Debug, Clone)]
pub(crate) struct Followed {
    pub(crate) name: String,
    pub(crate) id: String,
    /// It is this agent's boss.
    pub(crate) boss: bool,
    pub(crate) compactions: Vec<LessonsCompaction>,
}

fn is_about(said: &LessonsCompaction, repo: &Repo) -> bool {
    format!("{}/{}", said.host, said.repository).eq_ignore_ascii_case(&Store::of(repo))
}

/// What `said` says of pull request `number` of `repo`.
fn named<'a>(
    said: &'a [LessonsCompaction],
    repo: &Repo,
    number: u64,
) -> Option<&'a LessonsCompaction> {
    said.iter()
        .find(|said| said.number == number && is_about(said, repo))
}

/// The owner's own peer that says it opened pull request `number` of `repo`, and its word.
fn opener<'a>(
    words: &'a [Opened],
    repo: &Repo,
    number: u64,
) -> Option<(&'a Opened, &'a LessonsCompaction)> {
    words
        .iter()
        .filter(|peer| peer.own)
        .find_map(|peer| Some((peer, named(&peer.compactions, repo, number)?)))
}

/// What the connected peers' words change of a repository's lessons.
#[derive(Debug, PartialEq, Eq)]
enum Due {
    Nothing,
    /// One names a compaction, and the boss has no lessons pull request: it looks for it.
    Find,
    /// One names the compaction the boss only watches.
    Take,
    /// None names it any more.
    Forget,
    /// The peer that opened the one the boss took over left it to the boss, or takes it back
    /// up while a repair round of the boss still runs.
    Left(bool),
    /// The boss no longer follows it.
    GiveBack,
}

impl LessonsPull {
    pub(super) fn repair_runs(&self) -> bool {
        self.repair.as_ref().is_some_and(Repair::runs)
    }

    /// Whether another of its owner's agents may act on it, so that this one only waits: the
    /// boss it is left to, or the peer that opened it and hasn't left it to this boss.
    pub(super) fn is_anothers(&self) -> bool {
        self.left_to.is_some() || self.opened_by.as_ref().is_some_and(|peer| !peer.left)
    }

    /// Whether it is left to a boss that its owner no longer marks as their own: they decide
    /// whether this agent follows it again.
    pub(super) fn left_to_disowned(&self) -> bool {
        self.left_to.as_ref().is_some_and(|boss| boss.disowned)
    }
}

impl Store {
    /// The repair round that still runs on a compaction the boss took over, though lessons are
    /// off now or its repository isn't `linked` any more: the peer that opened it goes on with it
    /// only once that round ended.
    fn ending_round(&self, linked: bool) -> Option<&Repair> {
        let pull = self.pull.as_ref().filter(|_| self.off || !linked)?;
        let runs = pull.opened_by.is_some() && pull.repair_runs();
        pull.repair.as_ref().filter(|_| runs)
    }
}

/// With lessons off, or `repo` not `linked` any more, goes on at `now` with the repair round that
/// the boss sent before it restarted on the compaction it took over, only to learn when that
/// round ends.
pub(super) fn end_round(
    profile: &Profile,
    repo: &Repo,
    linked: bool,
    store: &Store,
    workers: Option<&dyn Workers>,
    now: u64,
) -> Result<()> {
    match &store.pull {
        Some(pull) if store.ending_round(linked).is_some() => {
            repair::recover(profile, repo, pull, workers, now)
        }
        _ => Ok(()),
    }
}

/// What the saved lessons say of repositories that aren't linked any more.
#[derive(Default)]
pub(super) struct Unlinked {
    /// Those with a compaction the boss took over, as far as their file names them: without
    /// their clone.
    pub(super) repos: Vec<Repo>,
    /// The folder names of the files that can't be parsed: what they say isn't known.
    pub(super) unreadable: Vec<String>,
}

/// The repositories not among the `linked` ones of `profile` any more whose saved lessons have a
/// compaction the boss took over.
pub(super) fn unlinked(profile: &Profile, linked: &[Repo]) -> Result<Unlinked> {
    let mut unlinked = Unlinked::default();
    let entries = match std::fs::read_dir(profile.dir.join(DIR)) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(unlinked),
        entries => entries?,
    };
    for entry in entries {
        let path = entry?.path();
        let name = path.file_stem().and_then(|name| name.to_str());
        let Some(name) = name.filter(|_| path.extension().is_some_and(|ext| ext == "json")) else {
            continue;
        };
        let saved = match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            saved => saved?,
        };
        // One that can't be parsed stays so: it must not hold back what peers are told of others.
        let Ok(store) = serde_json::from_slice::<Store>(&saved) else {
            unlinked.unreadable.push(name.to_owned());
            continue;
        };
        let taken = (store.pull.as_ref()).is_some_and(|pull| pull.opened_by.is_some());
        let is_linked = |repo: &Repo| repo.name == name && Store::of(repo) == store.repository;
        if let Some((host, slug)) = store.repository.split_once('/')
            && taken
            && !linked.iter().any(is_linked)
        {
            unlinked.repos.push(Repo {
                name: name.to_owned(),
                slug: slug.to_owned(),
                host: host.to_owned(),
                path: PathBuf::new(),
                branch: String::new(),
            });
        }
    }
    Ok(unlinked)
}

/// Has the peer that opened the compaction the boss took over in `repo`, which isn't linked any
/// more, leave it once more before the boss acts on it again, should `repo` be linked again: its
/// peers are told next that the boss no longer follows it. Only if the peer may have left it: it
/// did, or was told that the boss followed it, as `told` says. The caller has `repo`'s tending
/// turn, so no look acts on it.
pub(super) fn release(profile: &Profile, repo: &Repo, store: &Store, told: &[Known]) -> Result<()> {
    let Some(peer) = store.pull.as_ref().and_then(|pull| pull.opened_by.as_ref()) else {
        return Ok(());
    };
    if !peer.left
        && !told
            .iter()
            .any(|known| known.opened_by.as_ref() == Some(peer))
    {
        return Ok(());
    }
    Store::update(&profile.dir, repo, |store| {
        if let Some(peer) = (store.pull.as_mut()).and_then(|pull| pull.opened_by.as_mut()) {
            peer.again();
        }
    })
}

/// Goes on with the repair rounds that the boss sent before it restarted on compactions it took
/// over in repositories unlinked since, only to learn when they end: no look tends those.
pub(crate) fn end_unlinked(profile: &Profile, workers: &dyn Workers, now: u64) -> Result<()> {
    let linked = RepoStore::load(&profile.repos_path())?.repos;
    for repo in unlinked(profile, &linked)?.repos {
        if let Some(_one) = try_tending(profile, &repo) {
            let store = Store::read(&profile.dir, &repo)?;
            end_round(profile, &repo, false, &store, Some(workers), now)?;
        }
    }
    Ok(())
}

/// Whether this agent may start nothing more on `repo`'s open pull request `number`, however its
/// look at it began (#4732): another agent may act on it by now, or the boss took it over and
/// gives it back, as its files and the connected peers of `workers` say now.
pub(super) fn withdrawn(
    profile: &Profile,
    repo: &Repo,
    number: u64,
    workers: Option<&dyn Workers>,
) -> Result<bool> {
    let store = Store::read(&profile.dir, repo)?;
    let Some(pull) = store.pull.as_ref().filter(|pull| pull.number == number) else {
        return Ok(false);
    };
    if pull.is_anothers() || pull.opened_by.is_none() {
        return Ok(pull.is_anothers());
    }
    let linked = RepoStore::load(&profile.repos_path())?.repos;
    let is_repo = |one: &Repo| one.name == repo.name && Store::of(one) == Store::of(repo);
    Ok(!linked.iter().any(is_repo)
        || workers.is_some_and(|workers| {
            let due = due(&store, repo, &workers.opened());
            matches!(due, Due::GiveBack | Due::Left(false))
        }))
}

fn due(store: &Store, repo: &Repo, words: &[Opened]) -> Due {
    if store.off {
        return Due::Nothing;
    }
    let Some(pull) = &store.pull else {
        let mut said = words.iter().filter(|peer| peer.own);
        let names = said.any(|peer| peer.compactions.iter().any(|said| is_about(said, repo)));
        return if names && !store.compaction.is_opening() {
            Due::Find
        } else {
            Due::Nothing
        };
    };
    if let Some(peer) = &pull.opened_by {
        let left = match words.iter().find(|word| word.id == peer.id) {
            Some(word) if word.own => {
                named(&word.compactions, repo, pull.number).map(|said| said.taken == peer.taken)
            }
            Some(_) => None,
            None => peer.left.then_some(true),
        };
        return match left {
            // Its round goes on to its end first: the peer still leaves it alone meanwhile.
            None if !pull.repair_runs() => Due::GiveBack,
            left if left.unwrap_or(false) != peer.left => Due::Left(!peer.left),
            _ => Due::Nothing,
        };
    }
    if !pull.foreign_compaction() || pull.following.merged {
        Due::Nothing
    } else if opener(words, repo, pull.number).is_some() {
        Due::Take
    } else if pull.following.not_taken.is_some() {
        Due::Forget
    } else {
        Due::Nothing
    }
}

/// Whether what the connected peers of `workers` say changes what the boss does with `repo`'s
/// lessons: a text that is the same while nothing changed, so that one that can't be taken over
/// isn't tried again at once. It holds only the words that count, so that no other person's peer
/// can have the boss look at GitHub again.
pub(crate) fn takeover_due(
    profile: &Profile,
    repo: &Repo,
    workers: &dyn Workers,
) -> Result<Option<String>> {
    let words = workers.opened();
    let store = Store::read(&profile.dir, repo)?;
    if let Some(round) = store.ending_round(true) {
        // One sent before this process restarted: its peer waits until its end is known.
        let lost = !workers.live(round.task);
        return Ok(lost.then(|| format!("Ending round {} {}", round.round, round.task)));
    }
    let due = due(&store, repo, &words);
    if due == Due::Nothing {
        return Ok(None);
    }
    let pull = (store.pull.as_ref()).map(|pull| (pull.number, &pull.commit, &pull.opened_by));
    let counted: BTreeMap<&str, Vec<&LessonsCompaction>> = words
        .iter()
        .filter(|peer| peer.own)
        .map(|peer| {
            let about = (peer.compactions.iter()).filter(|said| is_about(said, repo));
            (peer.id.as_str(), about.collect::<Vec<_>>())
        })
        .filter(|(_, about)| !about.is_empty())
        .collect();
    Ok(Some(format!("{due:?} {pull:?} {counted:?}")))
}

/// Drops the foreign compaction that an earlier release recorded in `repo`, whose lessons this
/// agent doesn't tend, once no connected own peer names it: nothing else here would follow it to
/// its end, and its record would hide the next one that an own peer opens. Without asking GitHub;
/// whether it did.
pub(crate) fn drop_untended(profile: &Profile, repo: &Repo, workers: &dyn Workers) -> Result<bool> {
    let untended = |store: &Store| {
        !store.off
            && !store.tends()
            && (store.pull.as_ref()).is_some_and(|pull| {
                pull.foreign_compaction() && opener(&workers.opened(), repo, pull.number).is_none()
            })
    };
    if !untended(&Store::read(&profile.dir, repo)?) {
        return Ok(false);
    }
    // Never while a look may be taking it over.
    let Some(_one) = try_tending(profile, repo) else {
        return Ok(false);
    };
    Store::update(&profile.dir, repo, |store| {
        let drops = untended(store);
        if drops {
            store.pull = None;
        }
        drops
    })
}

/// Records the open compaction that an own peer of `workers` says it opened in `repo`, which has
/// no lessons pull request: as foreign, until [`heed`] checks it.
pub(super) async fn find(
    github: &dyn Github,
    workers: &dyn Workers,
    profile: &Profile,
    repo: &Repo,
) -> Result<()> {
    let words = workers.opened();
    if due(&Store::read(&profile.dir, repo)?, repo, &words) != Due::Find {
        return Ok(());
    }
    // What GitHub has open there now, not only what the peer says.
    let open = compaction::open_compactions(github.api(), repo).await?;
    let Some(open) = open
        .into_iter()
        .find(|open| opener(&words, repo, open.number).is_some())
    else {
        return Ok(());
    };
    let base = github.fetch(repo).await?;
    let Some(skill) = development_skill(&repo.path, &base).await? else {
        return Ok(());
    };
    Store::update(&profile.dir, repo, |store| {
        if due(store, repo, &words) == Due::Find {
            store.pull = Some(LessonsPull {
                number: open.number,
                url: format!("https://{}/{}/pull/{}", repo.host, repo.slug, open.number),
                branch: open.branch,
                file: skill.file,
                base,
                labels: Vec::new(),
                at_unix: open.at_unix,
                lessons: Vec::new(),
                compaction: true,
                size_warning: String::new(),
                commit: String::new(),
                following: Following::default(),
                repair: None,
                rewritten: Vec::new(),
                on_ask: false,
                opened_by: None,
                left_to: None,
            });
        }
    })
}

/// Follows what the own peers of `workers` say of `repo`'s open lessons pull request `pull`:
/// takes it over, notes that its peer left it to the boss, or gives it back. What it said, and
/// whether an own peer says that it opened it.
pub(super) async fn heed(
    github: &dyn Github,
    workers: &dyn Workers,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    pull: &LessonsPull,
) -> Result<(Vec<String>, bool)> {
    let words = workers.opened();
    let store = Store::read(&profile.dir, repo)?;
    let opener = opener(&words, repo, pull.number);
    let said = match due(&store, repo, &words) {
        Due::Nothing | Due::Find => None,
        Due::Forget => {
            not_taken(profile, repo, pull, None)?;
            None
        }
        Due::Left(left) => {
            edit(profile, repo, pull.number, |open| {
                if let Some(peer) = &mut open.opened_by {
                    peer.left = left;
                }
            })?;
            None
        }
        Due::GiveBack => {
            let peer = pull.opened_by.as_ref().map(|peer| peer.name.as_str());
            let why = format!(
                "{}, which opened it, no longer says so to this boss",
                peer.unwrap_or("its peer")
            );
            Some(give_back(profile, repo, by, pull, None, &why)?)
        }
        Due::Take => match opener {
            Some((peer, word)) => take(github, profile, repo, by, pull, peer, word).await?,
            None => None,
        },
    };
    Ok((said.into_iter().collect(), opener.is_some()))
}

/// Takes over foreign compaction `pull`, which own peer `peer` says it opened, as `word` says,
/// if its head passes the checks.
async fn take(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    pull: &LessonsPull,
    peer: &Opened,
    word: &LessonsCompaction,
) -> Result<Option<String>> {
    let name = line(&peer.name);
    // GitHub's head, which the checks read: not the one the peer says, which someone may have
    // pushed after.
    let head = github.fetch_branch(repo, &pull.branch).await?;
    let at = short(&head);
    let state = Store::read(&profile.dir, repo)?.compaction;
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let opened_by = OpenedBy {
        name: name.clone(),
        id: peer.id.clone(),
        taken: now.map_or(1, |now| now.as_nanos() as u64),
        left: false,
    };
    let whose = Whose::Peer(opened_by);
    let why = match compaction::follow_at(github, profile, repo, pull, &state, &head, whose).await?
    {
        At::Followed => {
            let since = if word.head == head {
                String::new()
            } else {
                format!(", which last had it at {}", short(&word.head))
            };
            let origin = format!(
                "Lessons compaction {} of {} taken over at {at} on the word of own peer {name} \
                 ({}){since}",
                pull.url, repo.slug, peer.id
            );
            audit(profile, repo, by, "", origin);
            return Ok(Some(format!(
                "Lessons compaction {} of {}: {name}, your own peer, says that it opened it. Its \
                 commit {at} passes the checks: the boss follows it from now on, for you to \
                 approve",
                pull.url, repo.slug
            )));
        }
        At::Unrelated => UNRELATED.into(),
        At::Refused(why) => why,
    };
    let why = format!("{name} says that it opened it, but the boss can't take it over: {why}");
    let said = format!("Lessons compaction {} of {}: {why}", pull.url, repo.slug);
    let kept = format!("{why}: {REVIEW}");
    let new = pull.following.not_taken.as_ref() != Some(&kept);
    not_taken(profile, repo, pull, Some(kept))?;
    Ok(new.then_some(said))
}

const UNRELATED: &str = "it shares no history with the linked branch";

/// The head of `pull`, which the boss took over, moved to `head`, not by a repair round of the
/// boss: it goes on there only if that passes the same checks again. What it said.
pub(super) async fn check_again(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    pull: &LessonsPull,
    opened_by: &OpenedBy,
    head: &str,
) -> Result<String> {
    let state = Store::read(&profile.dir, repo)?.compaction;
    let whose = Whose::Peer(opened_by.clone());
    let why = match compaction::follow_at(github, profile, repo, pull, &state, head, whose).await? {
        At::Followed => {
            let at = short(head);
            let origin = format!(
                "Lessons compaction {} of {} changed: its commit {at} passes the checks",
                pull.url, repo.slug
            );
            audit(profile, repo, by, "", origin.clone());
            return Ok(format!("{origin}, and the boss follows it from there"));
        }
        At::Unrelated => UNRELATED.into(),
        At::Refused(why) => why,
    };
    let why = format!("it changed to {}: {why}", short(head));
    let kept = format!(
        "{} opened it, but the boss can't take it over: {why}",
        opened_by.name
    );
    give_back(profile, repo, by, pull, Some(kept), &why)
}

/// Has the boss only watch `pull`, which it took over, from now on, because of `why`; its row
/// says `kept`, if anything. What to tell its owner.
fn give_back(
    profile: &Profile,
    repo: &Repo,
    by: &By,
    pull: &LessonsPull,
    kept: Option<String>,
    why: &str,
) -> Result<String> {
    edit(profile, repo, pull.number, |open| {
        if open.opened_by.take().is_some() {
            open.commit.clear();
            open.size_warning.clear();
            open.repair = None;
            open.rewritten.clear();
            open.following = Following {
                held: open.following.held.take(),
                not_taken: kept,
                ..Following::default()
            };
        }
    })?;
    let said = format!(
        "The boss no longer follows lessons compaction {} of {}: {why}",
        pull.url, repo.slug
    );
    audit(profile, repo, by, "", said.clone());
    Ok(said)
}

/// Keeps why the boss can't take over foreign compaction `pull`, for its row.
fn not_taken(
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
    why: Option<String>,
) -> Result<()> {
    edit(profile, repo, pull.number, |open| {
        if open.foreign_compaction() {
            open.following.not_taken = why;
        }
    })
}

fn edit(
    profile: &Profile,
    repo: &Repo,
    number: u64,
    change: impl FnOnce(&mut LessonsPull),
) -> Result<()> {
    Store::update(&profile.dir, repo, |store| {
        if let Some(open) = store.pull.as_mut().filter(|open| open.number == number) {
            change(open);
        }
    })
}

/// A compaction this agent follows, as it tells its peers of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Known {
    /// The folder name its repository's saved lessons are kept under.
    folder: String,
    said: LessonsCompaction,
    opened_by: Option<OpenedBy>,
    left_to: Option<LeftTo>,
}

impl Known {
    /// The compaction `store` has open in `repo`. While lessons are off, or once `repo` isn't
    /// `linked` any more, only one the boss took over and still acts on: in a look that runs
    /// (`looking`), or a repair round.
    pub(super) fn of(repo: &Repo, linked: bool, store: &Store, looking: bool) -> Option<Self> {
        let acts = |pull: &LessonsPull| {
            pull.opened_by.is_some() && (looking || store.ending_round(linked).is_some())
        };
        let tends = linked && !store.off;
        let pull = (store.pull.as_ref()).filter(|pull| tends || acts(pull))?;
        // One its owner asked this agent to follow isn't one it can say it opened.
        (pull.compaction && !pull.foreign_compaction() && !pull.on_ask).then(|| Self {
            folder: repo.name.clone(),
            said: LessonsCompaction {
                host: repo.host.clone(),
                repository: repo.slug.clone(),
                number: pull.number,
                head: pull.commit.clone(),
                taken: 0,
            },
            opened_by: pull.opened_by.clone(),
            left_to: pull.left_to.clone(),
        })
    }

    /// Whether the boss took it over, in the repository of one of `folders`.
    pub(super) fn taken_over_in(&self, folders: &[String]) -> bool {
        self.opened_by.is_some() && folders.contains(&self.folder)
    }

    /// Whether this agent opened it, rather than took it over.
    pub(crate) fn opened_here(&self) -> bool {
        self.opened_by.is_none()
    }

    /// Whether this agent left it to peer `id`.
    pub(crate) fn is_left_to(&self, id: &str) -> bool {
        self.left_to.as_ref().is_some_and(|boss| boss.id == id)
    }

    /// What boss `id` is told of it, as one this agent opened: nothing once another boss has it.
    pub(crate) fn opened_for(&self, id: &str) -> Option<LessonsCompaction> {
        let taken = match &self.left_to {
            Some(boss) if boss.id != id => return None,
            left => left.as_ref().map_or(0, |boss| boss.taken),
        };
        self.opened_here().then(|| self.said(taken))
    }

    /// What peer `id` is told of it, as one the boss took over from it.
    pub(crate) fn followed_from(&self, id: &str) -> Option<LessonsCompaction> {
        let peer = self.opened_by.as_ref().filter(|peer| peer.id == id)?;
        Some(self.said(peer.taken))
    }

    fn said(&self, taken: u64) -> LessonsCompaction {
        LessonsCompaction {
            taken,
            ..self.said.clone()
        }
    }
}

/// Leaves each compaction `profile`'s agent opened to the boss that took it over, as `heard`
/// says, and takes it up again once that boss, connected, no longer follows it. When `owns` says
/// that it isn't its owner's own any more, the owner may decide sooner. Whether anything changed.
/// One this agent is busy with, or whose repair round it still runs, waits for the next look.
pub(crate) fn stand_back(
    profile: &Profile,
    heard: &[Followed],
    owns: &dyn Fn(&str) -> bool,
) -> bool {
    let mut changed = false;
    for repo in RepoStore::load(&profile.repos_path())
        .unwrap_or_default()
        .repos
    {
        match stand_back_in(profile, &repo, heard, owns) {
            Ok(did) => changed |= did,
            Err(error) => eprintln!(
                "{}: couldn't leave its lessons compaction to the boss: {error:#}",
                repo.slug
            ),
        }
    }
    changed
}

fn stand_back_in(
    profile: &Profile,
    repo: &Repo,
    heard: &[Followed],
    owns: &dyn Fn(&str) -> bool,
) -> Result<bool> {
    let wanted = |pull: &LessonsPull| {
        let followed_by = |boss: &Followed| {
            let said = named(&boss.compactions, repo, pull.number)?;
            Some(LeftTo {
                name: line(&boss.name),
                id: boss.id.clone(),
                taken: said.taken,
                disowned: !owns(&boss.id),
            })
        };
        match &pull.left_to {
            Some(boss) => match heard.iter().find(|peer| peer.id == boss.id) {
                Some(said) => followed_by(said),
                None => Some(LeftTo {
                    disowned: !owns(&boss.id),
                    ..boss.clone()
                }),
            },
            None if pull.repair_runs() => None,
            None => heard.iter().filter(|peer| peer.boss).find_map(followed_by),
        }
    };
    let opened_here = |store: &Store| {
        let pull = store.pull.as_ref()?;
        (pull.compaction && !pull.foreign_compaction() && pull.opened_by.is_none())
            .then(|| (pull.left_to != wanted(pull)).then(|| wanted(pull)))
            .flatten()
    };
    if opened_here(&Store::read(&profile.dir, repo)?).is_none() {
        return Ok(false);
    }
    // Never while a look of this agent may be merging it or sending a repair round.
    let Some(_one) = try_tending(profile, repo) else {
        return Ok(false);
    };
    Store::update(&profile.dir, repo, |store| {
        let Some(left_to) = opened_here(store) else {
            return false;
        };
        if let Some(open) = &mut store.pull {
            let following = &mut open.following;
            following.ready = None;
            following.asking = None;
            following.approved = None;
            following.waiting = Some(
                left_to
                    .as_ref()
                    .map_or_else(|| RECHECK.into(), LeftTo::words),
            );
            open.left_to = left_to;
        }
        true
    })
}
