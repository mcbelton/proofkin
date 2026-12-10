//! The check of New from an idea's choices (#1688): why the peer or squad, the folder or the
//! new repository, the reviewers and the checks picked for a flow can't work. The dialog
//! asks it as soon as a choice is made (`POST /api/ideas/check`) and says each reason next
//! to its field; Start (`POST /api/ideas`) runs the same check first, so it never fails for
//! a reason the dialog could have shown.

use anyhow::Result;
use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, internal};
use crate::agent::PeerInfo;
use crate::llm::Access;
use crate::plan::SquadStore;
use crate::repo_new::{NewRepo, Starter};

/// Where the owner wants a flow's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place<'a> {
    /// A folder the peer shares (empty: none picked yet).
    Folder(&'a str),
    /// A new repository from this starter.
    New(Starter),
}

/// What the owner picked in New from an idea.
#[derive(Debug, Clone, Copy)]
pub(super) struct Choice<'a> {
    /// A peer's name, or `#squad`.
    pub(super) peer: &'a str,
    pub(super) place: Place<'a>,
    pub(super) reviewers: Option<&'a str>,
    /// The folder's checks the implementation runs.
    pub(super) test: &'a str,
    pub(super) lint: &'a str,
}

/// The owner's peers and squads, as the check sees them.
pub(super) struct Owner<'a> {
    /// The peers connected now.
    pub(super) peers: &'a [PeerInfo],
    pub(super) squads: &'a SquadStore,
    /// Whether a peer that isn't connected still takes a flow's steps, which then wait for
    /// it: one the owner paused, or a digital worker of theirs, started when a step needs it.
    pub(super) waits_for: &'a dyn Fn(&str) -> bool,
}

/// Why each choice can't work, by the dialog's field: none when it can.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Problems {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) peer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) folder: Option<String>,
    /// Why the new repository can't be made and linked there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reviewers: Option<String>,
    /// The implementation's checks the place doesn't offer. They don't stop Start: they can
    /// be added there before the implementation stage runs them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) checks: Option<String>,
}

impl Problems {
    /// The first problem that stops the flow from starting, if any.
    pub(super) fn blocking(&self) -> Option<&str> {
        [&self.peer, &self.folder, &self.repo, &self.reviewers]
            .into_iter()
            .find_map(Option::as_deref)
    }
}

/// Why `choice` can't work for `owner`. `repo` is why the new repository can't be had on
/// the peer or squad (see [`crate::repo_new::anywhere::check`]); it is said only when the
/// peer or squad itself can do the work.
pub(super) fn check(owner: &Owner<'_>, choice: &Choice<'_>, repo: Option<String>) -> Problems {
    let mut out = Problems::default();
    let peer = choice.peer.trim();
    if !peer.is_empty() {
        match peer.strip_prefix('#') {
            Some(squad) => check_squad(owner, squad, choice, &mut out),
            None => check_peer(owner, peer, choice, &mut out),
        }
        if out.peer.is_none() && matches!(choice.place, Place::New(_)) {
            out.repo = repo;
        }
    }
    out.reviewers = super::ideas::reviewers_squad(owner.squads, choice.reviewers).err();
    out
}

fn check_peer(owner: &Owner<'_>, name: &str, choice: &Choice<'_>, out: &mut Problems) {
    let Some(peer) = owner.peers.iter().find(|p| p.name == name) else {
        // A new repository's own check says whether the worker can have it.
        if matches!(choice.place, Place::Folder(_)) && !(owner.waits_for)(name) {
            out.peer = Some(format!(
                "{name} isn't connected: connect it, or pick a peer or squad that is"
            ));
        }
        return;
    };
    if peer.capabilities.is_empty() {
        out.peer = Some(format!(
            "{name} runs no coding tasks: pick a peer that runs Copilot, Claude or Codex, or a \
             squad with one"
        ));
        return;
    }
    match choice.place {
        Place::Folder("") => {}
        Place::Folder(folder) => match folder_refusal(peer, folder) {
            Some(why) => out.folder = Some(why),
            None => out.checks = missing_checks(&[peer], folder, choice),
        },
        Place::New(starter) => out.checks = starter_checks(starter, choice),
    }
}

fn check_squad(owner: &Owner<'_>, squad: &str, choice: &Choice<'_>, out: &mut Problems) {
    let Some(online) = owner.squads.online(squad, owner.peers) else {
        out.peer = super::ideas::no_squad(owner.squads, squad, "the work");
        return;
    };
    let folder = match choice.place {
        Place::New(starter) => {
            // Its members that can have it get it, connected or not.
            out.checks = starter_checks(starter, choice);
            return;
        }
        Place::Folder(folder) => folder,
    };
    let coders: Vec<&PeerInfo> = online
        .into_iter()
        .filter(|p| !p.capabilities.is_empty())
        .collect();
    if coders.is_empty() {
        out.peer = Some(if owner.squads.is_any(squad) {
            "none of your peers that runs coding tasks is connected: connect one, or pick \
             another peer or squad"
                .to_owned()
        } else {
            format!(
                "no member of #{squad} that runs coding tasks is connected: connect one, or \
                 pick another peer or squad"
            )
        });
        return;
    }
    if folder.is_empty() {
        return;
    }
    let (mut workers, mut refused) = (Vec::new(), Vec::new());
    for peer in coders {
        match folder_refusal(peer, folder) {
            None => workers.push(peer),
            Some(why) => refused.push(why),
        }
    }
    if workers.is_empty() {
        out.folder = Some(format!(
            "no connected member of #{squad} can work in folder '{folder}': {}",
            refused.join("; ")
        ));
    } else {
        out.checks = missing_checks(&workers, folder, choice);
    }
}

/// Why `peer`'s folder `folder` can't hold a flow's work: it isn't shared with the owner,
/// or they may only read it, while the flow's stages write their work there.
fn folder_refusal(peer: &PeerInfo, folder: &str) -> Option<String> {
    let Some(share) = peer.shares.iter().find(|s| s.name == folder) else {
        let shared: Vec<&str> = peer
            .shares
            .iter()
            .filter(|s| s.name != crate::shares::DATA_SHARE)
            .map(|s| s.name.as_str())
            .collect();
        return Some(format!(
            "{} shares no folder '{folder}' with you (it shares: {})",
            peer.name,
            if shared.is_empty() {
                "none besides its data folder".to_owned()
            } else {
                shared.join(", ")
            }
        ));
    };
    (share.access < Access::WorkspaceWrite).then(|| {
        format!(
            "you may only read folder '{folder}' on {}: the flow's stages write their work \
             there, so pick a folder you may edit",
            peer.name
        )
    })
}

/// The implementation's checks, by name: its test and lint checks, but the built-in ones.
fn wanted_checks<'a>(choice: &Choice<'a>) -> Vec<&'a str> {
    let mut wanted: Vec<&str> = [choice.test.trim(), choice.lint.trim()]
        .into_iter()
        .filter(|c| !c.is_empty() && !crate::spec::is_built_in(c))
        .collect();
    wanted.dedup();
    wanted
}

/// What keeps the implementation from running its checks in folder `folder` of every one of
/// `workers` (any one of them may do it): the folder lacks one, or the owner lacks the full
/// access the folder's own checks need.
fn missing_checks(workers: &[&PeerInfo], folder: &str, choice: &Choice<'_>) -> Option<String> {
    let wanted = wanted_checks(choice);
    if wanted.is_empty() {
        return None;
    }
    let mut said = Vec::new();
    for peer in workers {
        let share = peer.shares.iter().find(|s| s.name == folder)?;
        let missing: Vec<&str> = wanted
            .iter()
            .filter(|c| !share.checks.iter().any(|has| has == *c))
            .copied()
            .collect();
        if !missing.is_empty() {
            let has = if share.checks.is_empty() {
                "none".to_owned()
            } else {
                share.checks.join(", ")
            };
            said.push(format!(
                "folder '{folder}' on {} has no check {} (it has: {has}); its owner adds one \
                 with share add --check NAME=COMMAND",
                peer.name,
                missing.join(" or ")
            ));
        } else if share.access < Access::Full {
            said.push(format!(
                "its checks need full access in folder '{folder}' on {}; you have {}",
                peer.name, share.access
            ));
        } else {
            return None;
        }
    }
    Some(format!(
        "The implementation runs the checks {}: {}. Fix it before then, or name checks the \
         folder has.",
        wanted.join(" and "),
        said.join("; ")
    ))
}

/// The implementation's checks a new repository from `starter` won't have.
fn starter_checks(starter: Starter, choice: &Choice<'_>) -> Option<String> {
    let has = starter.checks();
    let missing: Vec<&str> = wanted_checks(choice)
        .into_iter()
        .filter(|c| !has.contains_key(*c))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let (checks, them) = if missing.len() == 1 {
        ("check", "it")
    } else {
        ("checks", "them")
    };
    Some(format!(
        "The implementation runs the {checks} {}, which the {} starter doesn't have: add \
         {them} to the new repository before then, or pick a starter that has {them}.",
        missing.join(" and "),
        starter.label()
    ))
}

/// Why `choice` can't work for the owner of `s`, as [`check`] says it. With `new`, a new
/// repository's name is checked too, asking each peer whether it could link it (see
/// [`crate::repo_new::anywhere::check`]).
pub(super) async fn problems(
    s: &Shared,
    choice: &Choice<'_>,
    new: Option<&NewRepo>,
) -> Result<Problems> {
    let me = s.info.profile.reload()?;
    let repo = match choice.place {
        Place::New(_) if !choice.peer.trim().is_empty() => {
            super::repo_links::new_repo_refusal(s, &me, choice.peer, new).await
        }
        _ => None,
    };
    let peers = s.agent.peers();
    let squads = s.squads.lock().unwrap().clone();
    let recipients = crate::plan::Recipients::of(&s.agent, &me);
    let waits_for = |name: &str| {
        recipients
            .trust
            .get_by_name(name)
            .is_some_and(|p| p.paused || recipients.workers.contains(&p.id))
    };
    let owner = Owner {
        peers: &peers,
        squads: &squads,
        waits_for: &waits_for,
    };
    Ok(check(&owner, choice, repo))
}

#[derive(Deserialize)]
pub(super) struct CheckBody {
    #[serde(default)]
    peer: String,
    #[serde(default)]
    folder: Option<String>,
    /// A new repository: its name, or empty while it has none yet (its name isn't checked
    /// then).
    #[serde(default)]
    new_repo: Option<String>,
    #[serde(default)]
    starter: Starter,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default = "super::yes")]
    private: bool,
    #[serde(default)]
    reviewers: Option<String>,
    #[serde(default)]
    test: Option<String>,
    #[serde(default)]
    lint: Option<String>,
}

/// `POST /api/ideas/check`: why the choices of New from an idea can't work, by field
/// (`problems`), and the first that stops Start (`blocking`). Makes nothing.
pub(super) async fn route(
    State(s): State<AppState>,
    Json(body): Json<CheckBody>,
) -> Result<Json<Value>, ApiError> {
    let word = |v: &Option<String>, default: &'static str| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(default)
            .to_owned()
    };
    let (test, lint) = (word(&body.test, "test"), word(&body.lint, "lint"));
    let name = body.new_repo.as_deref().map(str::trim);
    let place = match name {
        Some(_) => Place::New(body.starter),
        None => Place::Folder(body.folder.as_deref().map_or("", str::trim)),
    };
    let new = name.filter(|n| !n.is_empty()).map(|name| NewRepo {
        name: name.to_owned(),
        owner: body.owner.clone().filter(|o| !o.trim().is_empty()),
        private: body.private,
        starter: body.starter,
        folder: Some(name.to_owned()),
        ..NewRepo::default()
    });
    let choice = Choice {
        peer: body.peer.trim(),
        place,
        reviewers: body.reviewers.as_deref(),
        test: &test,
        lint: &lint,
    };
    let problems = problems(&s, &choice, new.as_ref())
        .await
        .map_err(internal)?;
    Ok(Json(
        json!({ "blocking": problems.blocking(), "problems": problems }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Provider;
    use crate::shares::ShareInfo;

    fn share(name: &str, access: Access, checks: &[&str]) -> ShareInfo {
        ShareInfo {
            name: name.into(),
            access,
            checks: checks.iter().map(|c| (*c).into()).collect(),
            pull_requests: true,
            ..Default::default()
        }
    }

    fn peer(name: &str, coding: bool, shares: Vec<ShareInfo>) -> PeerInfo {
        PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: if coding {
                vec![Provider::Copilot]
            } else {
                Vec::new()
            },
            shares,
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    fn choice<'a>(peer: &'a str, place: Place<'a>) -> Choice<'a> {
        Choice {
            peer,
            place,
            reviewers: None,
            test: "test",
            lint: "lint",
        }
    }

    /// Each choice of New from an idea that can't work is said, next to its field, with why:
    /// a peer that isn't connected (unless its steps wait for it) or runs no coding tasks, a
    /// squad that doesn't exist or has no connected coding member, a folder no one may work
    /// in, a worker that can't have the new repository, a reviewers squad that no longer
    /// exists; and the checks the folder or starter doesn't offer, which don't stop Start.
    #[test]
    fn an_impossible_choice_is_flagged_with_why_before_start() {
        let data = share("data", Access::ReadOnly, &[]);
        let peers = vec![
            peer(
                "office",
                true,
                vec![
                    data.clone(),
                    share("app", Access::Full, &["test", "lint"]),
                    share("docs", Access::ReadOnly, &[]),
                    share("web", Access::Full, &["test"]),
                ],
            ),
            peer(
                "laptop",
                true,
                vec![
                    data.clone(),
                    share("web", Access::WorkspaceWrite, &["test", "lint"]),
                ],
            ),
            peer("chatter", false, vec![data.clone()]),
        ];
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["office".into(), "laptop".into()])
            .unwrap();
        squads.set("away", vec!["desk".into()]).unwrap();
        squads.set("qa", vec!["office".into()]).unwrap();
        let waits_for = |name: &str| name == "worker";
        let owner = Owner {
            peers: &peers,
            squads: &squads,
            waits_for: &waits_for,
        };
        let at = |c: &Choice<'_>| check(&owner, c, None);
        let fine = Problems::default();

        // What can work says nothing.
        assert_eq!(at(&choice("office", Place::Folder("app"))), fine);
        assert_eq!(at(&choice("#devboxes", Place::Folder("app"))), fine);
        assert_eq!(at(&choice("worker", Place::Folder("app"))), fine);
        assert_eq!(at(&choice("office", Place::New(Starter::Python))), fine);

        // The peer or squad.
        let gone = at(&choice("desk", Place::Folder("app")));
        assert_eq!(
            gone.peer.as_deref(),
            Some("desk isn't connected: connect it, or pick a peer or squad that is")
        );
        assert_eq!(gone.blocking(), gone.peer.as_deref());
        assert_eq!(
            at(&choice("chatter", Place::Folder("data")))
                .peer
                .as_deref(),
            Some(
                "chatter runs no coding tasks: pick a peer that runs Copilot, Claude or Codex, \
                 or a squad with one"
            )
        );
        let squad = at(&choice("#m365", Place::Folder("app")));
        assert!(
            squad
                .peer
                .as_deref()
                .is_some_and(|p| p.starts_with("there is no squad #m365 for the work: pick one")),
            "{squad:?}"
        );
        assert_eq!(
            at(&choice("#away", Place::Folder("app"))).peer.as_deref(),
            Some(
                "no member of #away that runs coding tasks is connected: connect one, or pick \
                 another peer or squad"
            )
        );

        // The folder: shared, and one the owner may edit.
        assert_eq!(
            at(&choice("office", Place::Folder("api")))
                .folder
                .as_deref(),
            Some("office shares no folder 'api' with you (it shares: app, docs, web)")
        );
        let read_only = at(&choice("office", Place::Folder("docs")));
        assert_eq!(
            read_only.folder.as_deref(),
            Some(
                "you may only read folder 'docs' on office: the flow's stages write their work \
                 there, so pick a folder you may edit"
            )
        );
        assert_eq!(read_only.blocking(), read_only.folder.as_deref());
        assert_eq!(
            at(&choice("#devboxes", Place::Folder("docs")))
                .folder
                .as_deref(),
            Some(
                "no connected member of #devboxes can work in folder 'docs': you may only read \
                 folder 'docs' on office: the flow's stages write their work there, so pick a \
                 folder you may edit; laptop shares no folder 'docs' with you (it shares: web)"
            )
        );

        // The new repository: why the worker can't have it, unless the peer itself can't
        // do the work.
        let why = "laptop doesn't let you control it, so it doesn't link a new repository for you";
        let repo = check(
            &owner,
            &choice("laptop", Place::New(Starter::Go)),
            Some(why.into()),
        );
        assert_eq!(repo.repo.as_deref(), Some(why));
        assert_eq!(repo.blocking(), Some(why));
        assert_eq!(
            check(
                &owner,
                &choice("laptop", Place::Folder("web")),
                Some(why.into())
            )
            .repo,
            None
        );
        let no_squad = check(
            &owner,
            &choice("#m365", Place::New(Starter::Go)),
            Some("there is no squad #m365".into()),
        );
        assert!(no_squad.peer.is_some() && no_squad.repo.is_none());

        // The reviewers: a squad of the owner's.
        let mut gone = choice("office", Place::Folder("app"));
        gone.reviewers = Some("#reviewers");
        let problems = at(&gone);
        assert!(
            problems.reviewers.as_deref().is_some_and(|r| r.starts_with(
                "there is no squad #reviewers for the reviewers: pick one of yours (#any, \
                 #away, #devboxes, #qa)"
            )),
            "{problems:?}"
        );
        assert_eq!(problems.blocking(), problems.reviewers.as_deref());
        gone.reviewers = Some("qa");
        assert_eq!(at(&gone), fine);

        // The checks: said, without stopping Start. A squad needs one member that runs them.
        let web = at(&choice("office", Place::Folder("web")));
        assert_eq!(
            web.checks.as_deref(),
            Some(
                "The implementation runs the checks test and lint: folder 'web' on office has \
                 no check lint (it has: test); its owner adds one with share add --check \
                 NAME=COMMAND. Fix it before then, or name checks the folder has."
            )
        );
        assert_eq!(web.blocking(), None);
        assert_eq!(
            at(&choice("laptop", Place::Folder("web")))
                .checks
                .as_deref(),
            Some(
                "The implementation runs the checks test and lint: its checks need full access \
                 in folder 'web' on laptop; you have workspace-write. Fix it before then, or \
                 name checks the folder has."
            )
        );
        let mut named = choice("office", Place::Folder("web"));
        named.lint = "spec:api";
        assert_eq!(at(&named), fine, "built-in checks are always there");
        let squad = at(&choice("#devboxes", Place::Folder("web")));
        assert!(
            squad
                .checks
                .as_deref()
                .is_some_and(|c| c.contains("on office has no check lint")
                    && c.contains("full access in folder 'web' on laptop")),
            "{squad:?}"
        );
        assert_eq!(
            at(&choice("office", Place::New(Starter::Empty)))
                .checks
                .as_deref(),
            Some(
                "The implementation runs the checks test and lint, which the empty starter \
                 doesn't have: add them to the new repository before then, or pick a starter \
                 that has them."
            )
        );
    }
}
