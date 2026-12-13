//! A new repository on any worker (#1688), for New from an idea and Connect a repository
//! (#1396) alike: made with the owner's GitHub account and linked as a folder, taking pull
//! request steps, on the worker the owner picks, or on each member of a squad that can have
//! it, so the squad's steps run where it is.
//!
//! A digital worker of the owner's links it in its own profile, as [`super::create_for_worker`]
//! does. A connected peer's own agent links it when the owner's agent asks it, as
//! [`super::create_on_peer`] does, and only as the peer's owner allows: the peer must let the
//! owner control it, and its agent checks its own allowlist ([`super::check_link`]). A work
//! repository goes only to a worker whose machine is company-managed (#2311, see
//! [`crate::work_guard`]): a member of a squad that isn't is left out, saying why.
//!
//! [`can_link`] says at once, asking nothing, why a worker can't have one; [`check`] and
//! [`plan`] also check the repository's name, asking each peer whether it could link it;
//! only [`make`] makes it.

use anyhow::{Result, anyhow, bail};

use super::{LinkAsk, LinkOnPeer, Linked, Made, NewRepo, Planned};
use crate::plan::SquadStore;
use crate::{EndpointId, Profile};

/// A connected peer, as the owner's agent sees it.
#[derive(Debug, Clone)]
pub struct Peer {
    pub id: EndpointId,
    /// Its name on the owner's allowlist.
    pub name: String,
    /// Its agent links a new repository the owner's agent made, when asked (older releases
    /// don't).
    pub links_repos: bool,
    /// It lets the owner's agent control it.
    pub can_control: bool,
    /// The folders it shares with the owner.
    pub folders: Vec<String>,
}

/// The owner's agent, as a new repository on a peer needs it: the peers connected now, and
/// asking one to link a repository.
#[async_trait::async_trait]
pub trait Peers: Send + Sync {
    fn connected(&self) -> Vec<Peer>;

    /// Asks `peer` to link `ask`, or with `ask.check` whether it could: what it linked (none
    /// for a check), or why it didn't.
    async fn link(&self, peer: EndpointId, ask: LinkAsk) -> Result<Option<Linked>>;
}

#[async_trait::async_trait]
impl Peers for crate::Agent {
    fn connected(&self) -> Vec<Peer> {
        let links = self.repo_link_peers();
        self.peers()
            .into_iter()
            .map(|p| Peer {
                id: p.id,
                links_repos: links.contains(&p.id),
                can_control: p.can_control,
                folders: p.shares.into_iter().map(|s| s.name).collect(),
                name: p.name,
            })
            .collect()
    }

    async fn link(&self, peer: EndpointId, ask: LinkAsk) -> Result<Option<Linked>> {
        self.request_repo_link(peer, ask).await
    }
}

/// The owner a new repository is made for.
pub struct Owner<'a> {
    /// Their profile, whose GitHub account makes it.
    pub profile: &'a Profile,
    /// Their agent's endpoint id, which gets the folder on their digital workers.
    pub id: EndpointId,
    pub squads: &'a SquadStore,
    pub peers: &'a dyn Peers,
}

/// A worker a new repository can be linked on.
#[derive(Debug, Clone)]
pub enum Worker {
    /// A digital worker of the owner's: its profile.
    Digital(Box<Profile>),
    /// A connected peer that links it for the owner.
    Peer(Peer),
}

impl Worker {
    pub fn name(&self) -> &str {
        match self {
            Self::Digital(worker) => &worker.name,
            Self::Peer(peer) => &peer.name,
        }
    }
}

/// The worker named `name`, if the owner can have a new repository made and linked on it:
/// a digital worker of theirs, or a connected peer whose agent links one for them and lets
/// them control it. Else why not, in words. Asks nothing and makes nothing: [`check`] also
/// asks the peer, which may not be signed in to GitHub, and checks the name.
pub fn can_link(owner: &Owner<'_>, name: &str) -> Result<Worker> {
    if owner.profile.config.github.is_none() {
        bail!(
            "you aren't signed in to GitHub, so no repository can be made for you: run \
             proofkin github login --gh-user <login> --profile {}",
            owner.profile.name
        );
    }
    if let Ok(worker) = crate::workers::worker_of(owner.profile, name) {
        return Ok(Worker::Digital(Box::new(worker)));
    }
    let Some(peer) = owner.peers.connected().into_iter().find(|p| p.name == name) else {
        bail!(
            "'{name}' isn't a digital worker of yours, and isn't connected: connect it, or link \
             the repository on its agent"
        );
    };
    if !peer.links_repos {
        bail!(
            "{name} runs a Proofkin release that doesn't link a new repository for you: \
             upgrade it, or link the repository on its agent"
        );
    }
    if !peer.can_control {
        bail!(
            "{name} doesn't let you control it, so it doesn't link a new repository for you: \
             let {} control it on its agent (proofkin peers control), or link the repository \
             there",
            owner.profile.name
        );
    }
    Ok(Worker::Peer(peer))
}

/// The workers of `on`, a worker's name or `#squad`, that a new repository can be linked on
/// (see [`can_link`]): the worker, or each member of the squad that can have it (each
/// connected peer for the built-in `#any`), with why each other member can't. An error when
/// none can.
pub fn workers(owner: &Owner<'_>, on: &str) -> Result<(Vec<Worker>, Vec<String>)> {
    let on = on.trim();
    let Some(squad) = on.strip_prefix('#') else {
        return Ok((vec![can_link(owner, on)?], Vec::new()));
    };
    let members: Vec<String> = if owner.squads.is_any(squad) {
        owner
            .peers
            .connected()
            .into_iter()
            .map(|p| p.name)
            .collect()
    } else {
        owner
            .squads
            .get(squad)
            .ok_or_else(|| anyhow!("there is no squad #{squad} (see proofkin squad list)"))?
            .members
            .clone()
    };
    let (mut workers, mut skipped) = (Vec::new(), Vec::new());
    for member in members {
        match can_link(owner, &member) {
            Ok(worker) => workers.push(worker),
            Err(why) => skipped.push(format!("{why:#}")),
        }
    }
    if workers.is_empty() {
        bail!(
            "no member of #{squad} can have a new repository: {}",
            reasons(&skipped)
        );
    }
    Ok((workers, skipped))
}

fn reasons(skipped: &[String]) -> String {
    if skipped.is_empty() {
        "it has no members".to_owned()
    } else {
        skipped.join("; ")
    }
}

/// What [`make`] would make, checked.
#[derive(Debug, Clone)]
pub struct Plan {
    /// As the first worker would link it, summed up for all of them.
    pub planned: Planned,
    /// The workers it would be linked on; the first one makes it.
    pub workers: Vec<Worker>,
    /// Why each other member of a squad wouldn't get it.
    pub skipped: Vec<String>,
}

/// Checks `new` for the workers of `on` (see [`workers`]) and says what [`make`] would make:
/// the name is free on GitHub and as a folder of each worker, and each peer says it could
/// link it (it is signed in to GitHub, its allowlist lets the owner delegate to it, it has no
/// such folder). A member of a squad that fails is left out, saying why. Makes nothing.
pub async fn plan(owner: &Owner<'_>, on: &str, new: &NewRepo) -> Result<Plan> {
    let on = on.trim();
    let squad = on.starts_with('#');
    let (candidates, mut skipped) = workers(owner, on)?;
    let mut new = new.clone();
    let (mut first, mut workers) = (None, Vec::new());
    for worker in candidates {
        match plan_on(owner, &worker, &new).await {
            Ok(planned) => {
                // Every worker links it as the same folder, which the squad's steps name.
                new.folder = Some(planned.folder.clone());
                first.get_or_insert(planned);
                workers.push(worker);
            }
            Err(e) if squad => skipped.push(format!("{}: {e:#}", worker.name())),
            Err(e) => return Err(e),
        }
    }
    let Some(mut planned) = first else {
        bail!("no member of {on} can have it: {}", reasons(&skipped));
    };
    if squad {
        let names: Vec<&str> = workers.iter().map(Worker::name).collect();
        planned.summary = planned.summary_on(&format!("{} ({on})", names.join(", ")));
        if !skipped.is_empty() {
            planned
                .summary
                .push_str(&format!(" Not on: {}.", skipped.join("; ")));
        }
    }
    Ok(Plan {
        planned,
        workers,
        skipped,
    })
}

async fn plan_on(owner: &Owner<'_>, worker: &Worker, new: &NewRepo) -> Result<Planned> {
    match worker {
        Worker::Digital(worker) => super::plan(worker, new).await,
        Worker::Peer(peer) => {
            let planned =
                super::plan_on_peer(owner.profile, &peer.name, &peer.folders, new).await?;
            // A work repository goes only to a peer whose hello says it is company-managed
            // (#2311): its own agent refuses one too, but an older one doesn't.
            let repo = crate::repo_account::RepoRef {
                host: planned.host.clone(),
                slug: planned.slug.clone(),
            };
            if let Some(reason) =
                crate::work_guard::WorkAccounts::of(owner.profile)?.reason_of(&repo)
                && let Some(machine) =
                    crate::work_guard::not_managed(owner.profile.trust()?.management_of(&peer.name))
            {
                bail!(
                    "{} is {machine}, and {repo} would be a work repository ({reason}): {}",
                    peer.name,
                    crate::work_guard::WORK_REPOS_STAY
                );
            }
            let ask = LinkAsk {
                host: planned.host.clone(),
                slug: planned.slug.clone(),
                folder: planned.folder.clone(),
                starter: planned.starter,
                check: true,
            };
            owner.peers.link(peer.id, ask).await?;
            Ok(planned)
        }
    }
}

/// Why the owner can't have a new repository made and linked on `on` (a worker or
/// `#squad`), in words; none when they can. Without `new`, only what [`can_link`] knows at
/// once; with it, everything [`plan`] checks. Makes nothing.
pub async fn check(owner: &Owner<'_>, on: &str, new: Option<&NewRepo>) -> Option<String> {
    let checked = match new {
        Some(new) => plan(owner, on, new).await.map(drop),
        None => workers(owner, on).map(drop),
    };
    checked.err().map(|why| format!("{why:#}"))
}

/// A worker [`make`] linked the new repository on.
#[derive(Debug, Clone)]
pub struct LinkedOn {
    pub name: String,
    /// A digital worker's profile: it lets the owner use the folder once it (re)starts. A
    /// peer shares it at once.
    pub worker: Option<Profile>,
}

/// What [`make`] made, and where it linked it.
#[derive(Debug, Clone)]
pub struct MadeOn {
    pub made: Made,
    pub linked: Vec<LinkedOn>,
    /// Why each other member of a squad doesn't have it.
    pub skipped: Vec<String>,
}

impl MadeOn {
    /// The workers it is linked on, by name.
    pub fn names(&self) -> String {
        let names: Vec<&str> = self.linked.iter().map(|l| l.name.as_str()).collect();
        names.join(", ")
    }
}

/// Makes `new` with the owner's GitHub account, once [`plan`] passes, and links it on the
/// workers of `on`: the first one makes it as [`super::create_for_worker`] or
/// [`super::create_on_peer`] does, and each other one links what it made. A later worker
/// that fails to link it is left out, saying why: the repository is made and linked by then.
pub async fn make(owner: &Owner<'_>, on: &str, new: &NewRepo) -> Result<MadeOn> {
    let Plan {
        planned,
        workers,
        mut skipped,
    } = plan(owner, on, new).await?;
    let new = NewRepo {
        folder: Some(planned.folder.clone()),
        ..new.clone()
    };
    let mut workers = workers.into_iter();
    let first = workers
        .next()
        .ok_or_else(|| anyhow!("no worker can have it"))?;
    let (made, worker) = match &first {
        Worker::Digital(worker) => {
            let (worker, made) =
                super::create_for_worker(owner.profile, owner.id, &worker.name, &new).await?;
            (made, Some(worker))
        }
        Worker::Peer(peer) => {
            let link = AskPeer {
                peers: owner.peers,
                id: peer.id,
            };
            let made = super::create_on_peer(owner.profile, &peer.name, &peer.folders, &new, &link)
                .await?;
            (made, None)
        }
    };
    let mut linked = vec![LinkedOn {
        name: first.name().to_owned(),
        worker,
    }];
    for worker in workers {
        let name = worker.name().to_owned();
        match link_made(owner, &worker, &planned.host, &made).await {
            Ok(()) => linked.push(LinkedOn {
                name,
                worker: match worker {
                    Worker::Digital(worker) => Some(*worker),
                    Worker::Peer(_) => None,
                },
            }),
            Err(e) => skipped.push(format!("{name}: {e:#}")),
        }
    }
    Ok(MadeOn {
        made,
        linked,
        skipped,
    })
}

/// Links `made`, on GitHub at `host`, on `worker` too.
async fn link_made(owner: &Owner<'_>, worker: &Worker, host: &str, made: &Made) -> Result<()> {
    match worker {
        Worker::Digital(worker) => super::link_for_worker(worker, owner.id, host, made).await,
        Worker::Peer(peer) => {
            let ask = LinkAsk {
                host: host.to_owned(),
                slug: made.slug.clone(),
                folder: made.folder.clone(),
                starter: made.starter,
                check: false,
            };
            match owner.peers.link(peer.id, ask).await? {
                Some(_) => Ok(()),
                None => bail!("{} said it linked nothing", peer.name),
            }
        }
    }
}

/// Asks peer `id` through the owner's agent.
struct AskPeer<'a> {
    peers: &'a dyn Peers,
    id: EndpointId,
}

#[async_trait::async_trait]
impl LinkOnPeer for AskPeer<'_> {
    async fn link(&self, ask: LinkAsk) -> Result<Option<Linked>> {
        self.peers.link(self.id, ask).await
    }
}
