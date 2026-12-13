//! The assigned-work handler's plans (#2193, see [`super`]): for the issue or work item its
//! model proposes a plan for, a plan of the owner's work in that work's repository, drafted by
//! the owner's planner (the agent's web UI, see [`Planner`]) and started by the plan's policy,
//! only on the members the owner allows for that repository, with a reply on the issue or work
//! item once it starts.
//!
//! - **Drafting** ([`draft`]): Proofkin reads the issue or work item again with its
//!   repository's account, and plans for it only while it is still the owner's work. The
//!   planner gets the goal the handler's model proposed, followed by what Proofkin requires of
//!   the plan (see [`goal_for`]), and the issue's or work item's own text apart, as data (see
//!   [`ItemText`]): the drafter reads it in an envelope of its own, as it reads an issue it read
//!   itself (see [`crate::plan_draft`]), so that nothing it says is an instruction. A drafted
//!   plan must run each of its steps only on the members the settings allow for the repository
//!   (see [`runs_off`] and [`super::Settings::members`]), have a pull request step, and work in
//!   that repository alone (see [`works_only_in`]); one that doesn't isn't drafted, saying why.
//!   Work in a repository with no members allowed gets no plan.
//! - **Its reply** is drafted with it, in Proofkin's own words, never the model's nor the
//!   item's, with the AI label: that a plan started for it, which opens a pull request in its
//!   repository (see [`reply_text`]). It is part of the plan's change, which a practice draft
//!   shows, a sign-off signs, and is made: posted as a comment on the issue or work item, with
//!   its repository's account, once the plan started, never before.
//! - **Starting** ([`start`]), by the plan's policy (`practice` starts nothing, `ask` once the
//!   owner signs it off, `auto` at once), is checked again just before, as every action is: the
//!   plan, as the owner may have edited it, still keeps to what drafting required, on the
//!   members the settings allow now, no other plan for its issue or work item is followed
//!   through (see [`super::through::planned_already`]), and its repository and the reply's are
//!   still private, as their accounts read them. A plan that doesn't keep to it doesn't start,
//!   and nothing is posted. A reply that can't be posted once the plan started leaves the plan
//!   running, and the change says so.

use serde_json::{Value, json};

use super::{Settings, Taken, Taking, through};
use crate::inbox::actions::act::{
    Acting, Action, Change, Comment, Draft, ItemText, Made, Planner, Repository, label,
    works_only_in,
};
use crate::inbox::actions::engine::work_item_repo;
use crate::inbox::actions::handlers::{ActionKind, Handlers};
use crate::inbox::actions::runs::{On, Proposal, Run};
use crate::inbox::{InboxRepos, Ref};
use crate::plan::{ANY_SQUAD, Plan, Target};
use crate::profile::Profile;
use crate::repo_account::{AzureRepo, RepoAccounts};
use crate::tracker::WorkRepos;

/// Whether `run` is a run of a handler made from the assigned-work built-in, as `profile` keeps
/// its handlers now: a plan its model proposes is drafted as [`draft`] says.
pub(in crate::inbox::actions) fn plans_for(profile: &Profile, run: &Run) -> Result<bool, String> {
    let handlers = Handlers::load(profile).map_err(|e| format!("{e:#}"))?;
    Ok(handlers
        .get(&run.handler)
        .and_then(|handler| handler.builtin.as_deref())
        .is_some_and(|builtin| builtin.eq_ignore_ascii_case(super::NAME)))
}

/// Whether `change` is a plan [`draft`] drafted, which starts as [`start`] says: one that names
/// the members it may run on.
pub(in crate::inbox::actions) fn drafted(change: &Change) -> bool {
    change.action == ActionKind::Plan && change.at.get("members").is_some()
}

/// The plan of the owner's work that `proposal` proposes for the issue or work item it acts on,
/// drafted by `planner` (see the module's documentation): `{"repo", "issue", "goal", "members",
/// "reply"}`, the repository it works in, the issue or work item as the drafter names it, the
/// goal the handler's model proposed, the members it may run on, and the reply posted once it
/// starts (`{"repo", "issue"}` or `{"repo", "work_item"}`, with its `label` and `text`), with
/// the plan as its text; or why there is none, in words.
pub(in crate::inbox::actions) async fn draft(
    acting: &Acting<'_>,
    proposal: &Proposal,
    planner: &dyn Planner,
) -> Result<Draft, String> {
    let profile = acting.profile;
    let named = match proposal.on.as_ref() {
        Some(On::Named { named }) if matches!(named, Ref::Issue { .. } | Ref::WorkItem { .. }) => {
            named
        }
        _ => return Err(not_an_item(proposal)),
    };
    let handlers = Handlers::load(profile).map_err(|e| format!("{e:#}"))?;
    let handler = handlers
        .get(&acting.run.handler)
        .ok_or_else(|| format!("the handler {} is gone", acting.run.handler))?;
    let settings = Settings::load(profile).map_err(|e| format!("{e:#}"))?;
    let repos = InboxRepos::load(profile).map_err(|e| format!("{e:#}"))?;
    let accounts = RepoAccounts::load(&profile.dir).map_err(|e| format!("{e:#}"))?;
    let taking = Taking {
        profile,
        gh: acting.gh,
        az: acting.az,
        store: acting.store,
        handler,
        settings: &settings,
        on: repos.on(&accounts),
    };
    let taken = match named {
        Ref::Issue { repo, number } => taking.issue(named, repo, *number).await?,
        Ref::WorkItem { organization, id } => {
            let repo = acting
                .request
                .and_then(|request| work_item_repo(request, named))
                .or_else(|| proposal.repo.clone());
            taking
                .work_item(named, organization.as_deref(), *id, repo.as_deref())
                .await?
        }
        Ref::PullRequest { .. } | Ref::Repository { .. } => return Err(not_an_item(proposal)),
    };
    let work = match taken {
        Taken::Work(work) => work,
        Taken::Not(why) => return Err(format!("{named} isn't your work to plan now: {why}")),
    };
    let repo = work.repo.to_string();
    let members = settings.members_of(&repo);
    if members.is_empty() {
        return Err(no_members(&repo));
    }
    let (issue, mut reply) = named_for(named, &repo)?;
    let goal = proposal.text.trim();
    let read = ItemText {
        text: work.text,
        labels: work.labels,
    };
    let plan = planner
        .draft(&goal_for(goal, &repo, &members), Some(&issue), Some(&read))
        .await?;
    let works = planner.works_in(&plan).await?;
    keeps_to(&plan, &works, &repo, &members)
        .map_err(|why| format!("its model drafted a plan, but {why}"))?;
    reply["label"] = json!(label(profile));
    reply["text"] = json!(reply_text(&repo));
    Ok(Draft {
        at: json!({
            "repo": repo, "issue": issue, "goal": goal, "members": members, "reply": reply,
        }),
        title: None,
        text: plan,
    })
}

/// Starts the plan `change` drafted (see [`draft`]) on the owner's peers through `planner`, once
/// it still keeps to what drafting required, then posts its reply on the issue or work item, as
/// the comment action posts one (see the module's documentation); `automatic` when no person
/// signed it off. Done, with a link to the reply, and the plan, its run and the reply's comment
/// as what it made.
pub(in crate::inbox::actions) async fn start(
    acting: &Acting<'_>,
    change: &Change,
    planner: &dyn Planner,
    automatic: bool,
) -> Made {
    let reply = match checked(acting, change, planner).await {
        Ok(reply) => reply,
        Err(why) => return Made::Failed(format!("the plan didn't start: {why}")),
    };
    let started = match planner.start(&change.text).await {
        Ok(started) => started,
        Err(why) => return Made::Failed(format!("the plan didn't start: {why}")),
    };
    let mut made = json!({ "plan": started.plan, "run": started.run });
    let on = &change.target;
    match Comment.make(acting, &reply, automatic).await {
        Made::Done { link, made: posted } => {
            if !posted.is_null() {
                made["reply"] = posted;
            }
            Made::Done { link, made }
        }
        Made::Failed(why) => Made::Partly {
            link: None,
            made,
            why: format!("its reply on {on} wasn't posted: {why}"),
        },
        Made::Uncertain(why) | Made::Partly { why, .. } => Made::Partly {
            link: None,
            made,
            why: format!("whether its reply on {on} was posted isn't known ({why})"),
        },
    }
}

/// The reply of the plan `change` drafted (see [`reply_of`]), once the plan, as it is now, still
/// keeps to what drafting required on the members the settings allow now (see [`keeps_to`]),
/// no other plan for its issue or work item is followed through (see
/// [`through::planned_already`]), and the repository it works in and the reply's are still
/// private, as their accounts read them; or why not, in words.
async fn checked(
    acting: &Acting<'_>,
    change: &Change,
    planner: &dyn Planner,
) -> Result<Change, String> {
    let repo = change
        .at
        .get("repo")
        .and_then(Value::as_str)
        .ok_or("it names no repository to plan in")?;
    let reply = reply_of(change)?;
    let item = through::followed(change).map_err(|e| format!("{e:#}"))?;
    let planned = through::planned_already(acting.profile, &item).map_err(|e| format!("{e:#}"))?;
    if let Some(why) = planned {
        return Err(why);
    }
    let settings = Settings::load(acting.profile).map_err(|e| format!("{e:#}"))?;
    let members = settings.members_of(repo);
    if members.is_empty() {
        return Err(no_members(repo));
    }
    let (profile, gh, az, store) = (acting.profile, acting.gh, acting.az, acting.store);
    Repository::reached(profile, gh, az, store, repo).await?;
    let works = planner.works_in(&change.text).await?;
    keeps_to(&change.text, &works, repo, &members)?;
    let replied_in = reply.repo.as_deref().unwrap_or(repo);
    if !replied_in.eq_ignore_ascii_case(repo) {
        Repository::reached(profile, gh, az, store, replied_in)
            .await
            .map_err(|why| format!("its reply can't be posted: {why}"))?;
    }
    Ok(reply)
}

/// The comment the plan `change` drafted posts on its issue or work item once it starts: on
/// what the change acts on, where its `reply` says (`{"repo", "issue"}` or `{"repo",
/// "work_item"}`), with the label and the text it was drafted with.
fn reply_of(change: &Change) -> Result<Change, String> {
    let mut at = change
        .at
        .get("reply")
        .filter(|reply| reply.is_object())
        .cloned()
        .ok_or("it names no reply to post on its issue or work item")?;
    let text = at
        .as_object_mut()
        .and_then(|reply| reply.remove("text"))
        .and_then(|text| text.as_str().map(str::to_owned))
        .filter(|text| !text.trim().is_empty())
        .ok_or("its reply says nothing")?;
    let repo = at["repo"]
        .as_str()
        .map(str::to_owned)
        .ok_or("its reply names no repository")?;
    if at["issue"]
        .as_u64()
        .or_else(|| at["work_item"].as_u64())
        .is_none()
    {
        return Err("its reply names no issue and no work item".to_owned());
    }
    Ok(Change {
        action: ActionKind::Comment,
        target: change.target.clone(),
        repo: Some(repo),
        at,
        title: None,
        text,
    })
}

/// Whether the plan `text`, for the owner's work in `repo` (`host/slug`), keeps to what this
/// handler's plans must (see the module's documentation): each of its steps runs only on
/// `members` (see [`runs_off`]), it has a pull request step in a folder, and it works in `repo`
/// alone, as the members that may run its steps report its folders (`works`, see
/// [`works_only_in`]), so that its pull request opens there. `Ok`, or why not, in words.
fn keeps_to(text: &str, works: &WorkRepos, repo: &str, members: &[String]) -> Result<(), String> {
    let plan =
        Plan::parse(text).map_err(|e| format!("it isn't a plan Proofkin can read: {e:#}"))?;
    if let Some(why) = runs_off(&plan, repo, members) {
        return Err(why);
    }
    if !plan
        .steps
        .iter()
        .any(|step| step.pr && step.share.is_some())
    {
        return Err(format!(
            "it has no pull request step (pr) in a folder of {repo}, to open the change's pull \
             request there"
        ));
    }
    works_only_in(works, repo)
}

/// Where a step of `plan` would run other than on `members`, the members allowed to work on
/// `repo`, if one would, in words: on a peer or a squad they don't name, or falling back to
/// such a squad; as a team step, whose lead hands it to its own team; on @workiq; or pinned to a
/// peer they name, but following its folder's squad while that peer is away, without
/// `pin=strict`. A sign-off may go to the owner (`@me`); `#any` among `members` allows every
/// peer and squad.
fn runs_off(plan: &Plan, repo: &str, members: &[String]) -> Option<String> {
    let squad_named = |member: &str, name: &str| member.strip_prefix('#') == Some(name);
    let any = members.iter().any(|member| squad_named(member, ANY_SQUAD));
    let peer_ok = |name: &str| any || members.iter().any(|member| member == name);
    let squad_ok = |name: &str| any || members.iter().any(|member| squad_named(member, name));
    let only = || format!("only {} may work on {repo}", listed(members));
    for step in &plan.steps {
        let id = &step.id;
        if step.team.is_some() {
            return Some(format!(
                "step '{id}' is a team step, which its lead hands to its own team: {}",
                only()
            ));
        }
        match &step.target {
            Target::Workiq => {
                return Some(format!(
                    "step '{id}' runs on @workiq, not on a member: {}",
                    only()
                ));
            }
            Target::Squad(name) if !squad_ok(name) => {
                return Some(format!("step '{id}' runs on #{name}: {}", only()));
            }
            Target::Peer(name) if step.approve && name == "me" => {}
            Target::Peer(name) if !peer_ok(name) => {
                return Some(format!("step '{id}' runs on @{name}: {}", only()));
            }
            Target::Peer(name)
                if name != "me"
                    && step.runs_model()
                    && step.fallback.is_none()
                    && !step.pin.strict
                    && !any =>
            {
                return Some(format!(
                    "step '{id}' is pinned to @{name} without pin=strict, so it would move to \
                     another member while @{name} is away: {}",
                    only()
                ));
            }
            _ => {}
        }
        if let Some(fallback) = &step.fallback
            && !squad_ok(&fallback.squad)
        {
            return Some(format!(
                "step '{id}' falls back to #{}: {}",
                fallback.squad,
                only()
            ));
        }
    }
    None
}

/// What the drafter is asked to plan for `goal`, the handler's model's, in `repo` (`host/slug`)
/// on `members`: the goal, cut so that the whole keeps to [`crate::plan_draft::MAX_GOAL`]
/// characters, then what a plan of the owner's work must do: work in `repo` alone, with a pull
/// request step there, and run only on `members`. The issue's or work item's own text goes to
/// the drafter apart, as data (see [`ItemText`]).
pub(in crate::inbox::actions) fn goal_for(goal: &str, repo: &str, members: &[String]) -> String {
    let rules = format!(
        "\n\nWork in the repository {repo} alone: each step that works in a folder works in a \
         folder of {repo}, and a pull request step (pr) there, after the steps that make the \
         change, opens its pull request. Run each step only on {}, which may work on {repo}: a \
         step a model runs on one of those squads, or pinned to one of those peers with \
         pin=strict, and a sign-off on @me. No other peer or squad, no `or #squad` fallback to \
         another, no team step and no @workiq step.",
        listed(members)
    );
    let room = crate::plan_draft::MAX_GOAL.saturating_sub(rules.chars().count());
    format!("{}{rules}", crate::inbox::cut(goal.trim(), room))
}

/// `members` as a plan names them, in a list: `@peer` and `#squad`.
fn listed(members: &[String]) -> String {
    let named: Vec<String> = members
        .iter()
        .map(|member| {
            if member.starts_with('#') {
                member.clone()
            } else {
                format!("@{member}")
            }
        })
        .collect();
    named.join(", ")
}

/// How plan drafting names the issue or work item `named`, work of `repo` (`host/slug`):
/// `owner/repo#N`, or `ado:<organization>/<project>#N`; and where its reply goes:
/// `{"repo", "issue"}` in the issue's own repository, or `{"repo", "work_item"}` in `repo`,
/// whose project the work item is in.
fn named_for(named: &Ref, repo: &str) -> Result<(String, Value), String> {
    match named {
        Ref::Issue {
            repo: issues,
            number,
        } => {
            let slug = issues.split_once('/').map_or("", |(_, slug)| slug);
            let reply = json!({ "repo": issues, "issue": number });
            Ok((format!("{slug}#{number}"), reply))
        }
        Ref::WorkItem { id, .. } => {
            let (host, slug) = repo.split_once('/').unwrap_or_default();
            let azure = AzureRepo::of_linked(host, slug).map_err(|e| format!("{e:#}"))?;
            let item = format!("ado:{}/{}#{id}", azure.organization, azure.project);
            Ok((item, json!({ "repo": repo, "work_item": id })))
        }
        Ref::PullRequest { .. } | Ref::Repository { .. } => {
            Err(format!("{named} isn't an issue or a work item"))
        }
    }
}

/// What Proofkin replies on an issue or a work item, after the AI label, once a plan for it
/// started in `repo` (`host/slug`): its own words, never the model's nor the item's.
fn reply_text(repo: &str) -> String {
    format!(
        "I've started on this. A plan for it is running, and it will open a pull request in \
         {repo}."
    )
}

/// Why there is no plan of the owner's work in `repo` (`host/slug`): no member may work on it.
fn no_members(repo: &str) -> String {
    format!(
        "no member may work on {repo}: name the peers or squads that may in your assigned-work \
         settings (\"members\" in inbox/{})",
        super::FILE
    )
}

/// Why `proposal` gets no plan from this handler: it acts on something other than an issue or a
/// work item.
fn not_an_item(proposal: &Proposal) -> String {
    format!(
        "this handler plans for an issue or a work item, not for {}",
        proposal.target
    )
}
