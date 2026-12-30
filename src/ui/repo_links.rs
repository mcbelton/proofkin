use super::*;

pub(super) async fn github_sign_in(
    State(s): State<AppState>,
    Json(body): Json<GithubLoginBody>,
) -> Result<Json<Value>, ApiError> {
    let mut profile = s.info.profile.reload().map_err(internal)?;
    let login = tokio::task::spawn_blocking(move || {
        profile
            .github_login(&body.user, &body.host)
            .map(|l| (l, body.host))
    })
    .await
    .map_err(internal)?
    .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!("Signed in to GitHub as {}@{}", login.0, login.1),
    );
    // The Tracker card says whether the profile is signed in to GitHub.
    s.tracker_state.changed();
    s.repo_accounts.changed();
    s.start_changed();
    // Which projects' documents can be read.
    s.broadcast_peers();
    Ok(Json(json!({ "login": login.0 })))
}

#[derive(Deserialize)]
pub(super) struct LinkBody {
    repo: String,
    name: Option<String>,
    #[serde(default)]
    access: Access,
    /// `name=command` lines.
    #[serde(default)]
    checks: Vec<String>,
    /// Allowlisted peers to grant the folder to.
    #[serde(default)]
    grant: Vec<String>,
}

pub(super) async fn link_repo(
    State(s): State<AppState>,
    Json(body): Json<LinkBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let checks: Vec<String> = body
        .checks
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .collect();
    let checks = crate::shares::parse_checks(&checks).map_err(|e| bad_request(format!("{e:#}")))?;
    let name = body.name.filter(|n| !n.trim().is_empty());
    crate::start::check_link_host(&profile, &body.repo, None)
        .await
        .map_err(link_error)?;
    let repo_notes =
        check_link_grant(&s, &profile, &body.repo, name.as_deref(), &body.grant).await?;
    let (repo, _) = crate::github::link(&profile, &body.repo, name.as_deref(), body.access, checks)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.publish_shares(&profile);
    grant_folder(&s, &repo.name, &body.grant)?;
    s.system(
        "info",
        format!(
            "Linked {} as folder {} (a worktree per task){}",
            repo.slug,
            repo.name,
            repo_notes
                .iter()
                .map(|note| format!("; {note}"))
                .collect::<String>()
        ),
    );
    s.broadcast_peers();
    s.repo_accounts.changed();
    s.start_changed();
    Ok(Json(json!({ "name": repo.name, "branch": repo.branch })))
}

fn link_error(error: anyhow::Error) -> ApiError {
    let (status, Json(mut body)) = bad_request(format!("{error:#}"));
    if let Some(connect) = error.downcast_ref::<crate::start::ConnectInstead>() {
        body["connect"] = json!(connect);
    }
    (status, Json(body))
}

/// Grants folder `folder` to the allowlisted peers named in `grant`.
fn grant_folder(s: &Shared, folder: &str, grant: &[String]) -> Result<(), ApiError> {
    if grant.is_empty() {
        return Ok(());
    }
    s.edit_trust(
        |trust| {
            let mut granted = Vec::new();
            for peer in &mut trust.peers {
                if grant.contains(&peer.name) && !peer.shares.iter().any(|f| f == folder) {
                    peer.shares.push(folder.to_owned());
                    granted.push(peer.id);
                }
            }
            Ok(granted)
        },
        |agent, granted| {
            let live = agent.trusted();
            for id in granted {
                if let Some(mut peer) = live.unheld(id)
                    && !peer.shares.iter().any(|f| f == folder)
                {
                    peer.shares.push(folder.to_owned());
                    agent.allow(peer);
                }
            }
        },
    )
    .map(drop)
    .map_err(trust_edit_error)
}

#[derive(Deserialize)]
pub(super) struct NewRepoBody {
    #[serde(flatten)]
    repo: crate::repo_new::NewRepo,
    /// The access peers get to the folder on this agent.
    #[serde(default)]
    access: Access,
    /// A worker or `#squad` of the owner's to link it on, instead of this agent (see
    /// [`crate::repo_new::anywhere`]).
    #[serde(default)]
    peer: Option<String>,
    /// Allowlisted peers to grant the folder on this agent to.
    #[serde(default)]
    grant: Vec<String>,
    /// The owner confirmed the name, the visibility and the owner: without it, only what
    /// would be made is said, and nothing is.
    #[serde(default)]
    confirm: bool,
}

/// `POST /api/new-repo` (#1155): a new GitHub repository from a starter, linked as a folder
/// with the starter's checks, on this agent, or on a worker or squad of the owner's (see
/// [`crate::repo_new::anywhere`]). Without `confirm`, it says what it would make and makes
/// nothing.
pub(super) async fn new_repo(
    State(s): State<AppState>,
    Json(body): Json<NewRepoBody>,
) -> Result<Json<Value>, ApiError> {
    let me = s.info.profile.reload().map_err(internal)?;
    let refused = |e: anyhow::Error| bad_request(format!("{e:#}"));
    let peer = body
        .peer
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    if !body.confirm {
        let planned = match &peer {
            Some(name) => plan_new_repo(&s, &me, name, &body.repo).await,
            None => crate::repo_new::plan(&me, &body.repo).await,
        }
        .map_err(refused)?;
        let message = format!("{} Nothing is created until you confirm.", planned.summary);
        return Ok(Json(json!({ "plan": planned, "message": message })));
    }
    let (made, on, note) = match &peer {
        Some(name) => {
            let on = make_new_repo(&s, &me, name, &body.repo)
                .await
                .map_err(refused)?;
            let mut note: String = on
                .linked
                .iter()
                .filter_map(|l| match &l.worker {
                    Some(worker) if worker.is_running() => Some(format!(
                        " Restart {} so it lets you use the folder.",
                        l.name
                    )),
                    Some(_) => Some(format!(" Start {} to work in it.", l.name)),
                    None => None,
                })
                .collect();
            if !on.skipped.is_empty() {
                note.push_str(&format!(" Not on: {}.", on.skipped.join("; ")));
            }
            let names = on.names();
            (on.made, names, note)
        }
        None => {
            let made = crate::repo_new::create(&me, &body.repo, body.access, None)
                .await
                .map_err(refused)?;
            s.agent.publish_shares(&me);
            let (granted, said) = new_repo_grant(&s, &me, &made.folder, &body.grant).await?;
            grant_folder(&s, &made.folder, &granted)?;
            s.broadcast_peers();
            s.repo_accounts.changed();
            s.start_changed();
            let note: String = said.iter().map(|words| format!(" {words}.")).collect();
            (made, "this agent".to_owned(), note)
        }
    };
    let message = format!("{}{note}", crate::repo_new::made_text(&made, &on));
    s.system("info", message.clone());
    Ok(Json(
        json!({ "made": made, "peer": peer, "message": message }),
    ))
}

/// What making `new` for `on`, a worker or `#squad` of the owner's, would make (see
/// [`crate::repo_new::anywhere::plan`]): each connected peer is asked whether it could link
/// it. Makes nothing.
pub(super) async fn plan_new_repo(
    s: &Shared,
    me: &crate::Profile,
    on: &str,
    new: &crate::repo_new::NewRepo,
) -> anyhow::Result<crate::repo_new::Planned> {
    let squads = s.squads.lock().unwrap().clone();
    let owner = new_repo_owner(s, me, &squads);
    Ok(crate::repo_new::anywhere::plan(&owner, on, new)
        .await?
        .planned)
}

/// Makes `new` with the owner's GitHub account for `on`, a worker or `#squad` of the
/// owner's, linked as a folder taking pull request steps on the worker, or on each member of
/// the squad that can have it (see [`crate::repo_new::anywhere::make`]).
pub(super) async fn make_new_repo(
    s: &Shared,
    me: &crate::Profile,
    on: &str,
    new: &crate::repo_new::NewRepo,
) -> anyhow::Result<crate::repo_new::anywhere::MadeOn> {
    let squads = s.squads.lock().unwrap().clone();
    let owner = new_repo_owner(s, me, &squads);
    crate::repo_new::anywhere::make(&owner, on, new).await
}

/// Why the owner `me` can't have a new repository made and linked on `on`, a worker or
/// `#squad` of theirs, in words; none when they can. With `new`, its name is checked too,
/// asking each peer whether it could link it (see [`crate::repo_new::anywhere::check`]).
/// Makes nothing.
pub(super) async fn new_repo_refusal(
    s: &Shared,
    me: &crate::Profile,
    on: &str,
    new: Option<&crate::repo_new::NewRepo>,
) -> Option<String> {
    let squads = s.squads.lock().unwrap().clone();
    let owner = new_repo_owner(s, me, &squads);
    crate::repo_new::anywhere::check(&owner, on, new).await
}

/// The owner `me`, as this agent makes a new repository for them.
fn new_repo_owner<'a>(
    s: &'a Shared,
    me: &'a crate::Profile,
    squads: &'a crate::plan::SquadStore,
) -> crate::repo_new::anywhere::Owner<'a> {
    crate::repo_new::anywhere::Owner {
        profile: me,
        id: s.agent.id(),
        squads,
        peers: &s.agent,
    }
}

/// Of the allowlisted peers named `grant`, those that may have folder `folder`, which holds
/// a repository just made on GitHub: when this agent checks other people's peers' GitHub
/// access (see [`crate::repo_access`]), each one that may delegate tasks only if the GitHub
/// account it proved may read the repository. Returns their names, and what to say about
/// those that don't get it and those that get it read-only.
async fn new_repo_grant(
    s: &AppState,
    profile: &crate::Profile,
    folder: &str,
    grant: &[String],
) -> Result<(Vec<String>, Vec<String>), ApiError> {
    let Some(access) = s.agent.repo_access().filter(|_| !grant.is_empty()) else {
        return Ok((grant.to_vec(), Vec::new()));
    };
    let trust = profile.trust().map_err(internal)?;
    let repos = crate::github::RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let shares = s.agent.shares();
    let folders = [folder.to_owned()];
    let (mut granted, mut said) = (Vec::new(), Vec::new());
    for name in grant {
        // Folders only matter to peers that may delegate tasks (see `check_repo_grant`).
        let Some(peer) = trust.get_by_name(name).filter(|p| p.can_delegate) else {
            granted.push(name.clone());
            continue;
        };
        match access
            .check_grant(&trust, &peer.id, name, &[], &folders, &shares, &repos.repos)
            .await
        {
            Ok(notes) => {
                granted.push(name.clone());
                said.extend(notes);
            }
            Err(why) => said.push(why),
        }
    }
    Ok((granted, said))
}

/// Before linking repository `input` as folder `name` and sharing it with the peers named
/// `grant`: when this agent checks other people's peers' GitHub access (see
/// [`crate::repo_access`]), that the GitHub account each of them that may delegate tasks
/// proved may read it. Ok: notes on those that get it read-only; Err: why one can't have it.
async fn check_link_grant(
    s: &AppState,
    profile: &crate::Profile,
    input: &str,
    name: Option<&str>,
    grant: &[String],
) -> Result<Vec<String>, ApiError> {
    let Some(access) = s.agent.repo_access().filter(|_| !grant.is_empty()) else {
        return Ok(Vec::new());
    };
    let trust = profile.trust().map_err(internal)?;
    let peers: Vec<&TrustedPeer> = trust
        .peers
        .iter()
        .filter(|p| p.can_delegate && grant.contains(&p.name) && !access.owns(&trust, &p.id))
        .collect();
    if peers.is_empty() {
        return Ok(Vec::new());
    }
    let creds = profile
        .github()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let (host, slug) =
        crate::github::parse_link(input, &creds.host).map_err(|e| bad_request(format!("{e:#}")))?;
    let folder = match name {
        Some(name) => name.to_owned(),
        None => crate::github::default_name(&slug).map_err(|e| bad_request(format!("{e:#}")))?,
    };
    let repo = crate::github::Repo {
        name: folder.clone(),
        slug,
        host,
        path: std::path::PathBuf::new(),
        branch: String::new(),
    };
    let mut notes = Vec::new();
    for peer in peers {
        let note = access
            .check_folder(&trust, &peer.id, &peer.name, &folder, &repo)
            .await
            .map_err(bad_request)?;
        notes.extend(note);
    }
    Ok(notes)
}

pub(super) async fn unlink_repo(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let folder = name.clone();
    let (_, followed) =
        tokio::task::spawn_blocking(move || crate::github::unlink(&profile, &folder, false))
            .await
            .map_err(internal)?
            .map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.publish_shares(&s.info.profile);
    s.system("info", format!("Unlinked {name} (the clone stays on disk)"));
    s.broadcast_peers();
    s.repo_accounts.changed();
    s.start_changed();
    let answer = json!({ "unlinked": name });
    Ok(super::tools::say_followed(&s, &followed, answer))
}

fn linked(
    s: &Shared,
    name: &str,
) -> Result<(crate::github::Repo, crate::github::GithubCredentials), ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let repo = crate::github::RepoStore::load(&profile.repos_path())
        .map_err(internal)?
        .get(name)
        .map_err(|e| bad_request(format!("{e:#}")))?
        .clone();
    let creds = profile
        .github()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok((repo, creds))
}

pub(super) async fn sync_repo(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    let head = creds
        .sync(&repo)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "head": head, "branch": repo.branch })))
}

#[derive(Deserialize)]
pub(super) struct PrBody {
    branch: String,
    title: String,
    #[serde(default)]
    body: String,
    /// Append the proof the branch's commit carries, if it has one (default: yes).
    #[serde(default = "yes")]
    proof: bool,
}

pub(super) fn yes() -> bool {
    true
}

pub(super) async fn open_pr(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<PrBody>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    if body.title.trim().is_empty() {
        return Err(bad_request("the pull request needs a title"));
    }
    let mut text = body.body;
    let mut proven = false;
    creds
        .push(&repo, &body.branch)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if body.proof {
        let profile = s.info.profile.reload().map_err(internal)?;
        if let Ok(Some(proof)) = creds.pr_proof(&repo, &body.branch, &profile).await {
            text += &proof.markdown;
            proven = true;
        }
    }
    let url = creds
        .create_pr(&repo, &body.branch, body.title.trim(), &text)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!(
            "Opened pull request {url}{}",
            if proven { " with its proof" } else { "" }
        ),
    );
    Ok(Json(json!({ "url": url, "proof": proven })))
}

/// Add CI (#1153): what it offers linked repository `name`, as its clone has it: the
/// workflow, its runner, toolchains and checks, and what the owner confirms (`offer` is null
/// when the repository has a workflow).
pub(super) async fn add_ci_offer(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let offer =
        crate::add_ci::offer_for(&profile, &name).map_err(|e| bad_request(format!("{e:#}")))?;
    let summary = offer.as_ref().map(|offer| offer.summary(&name));
    Ok(Json(json!({ "offer": offer, "summary": summary })))
}

/// Add CI: opens the pull request that adds the workflow to linked repository `name`.
pub(super) async fn add_ci_open(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let (offer, url) = crate::add_ci::open_pull_request(&profile, &name)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!(
            "Opened pull request {url}: it adds CI to {name} ({})",
            offer.path
        ),
    );
    Ok(Json(json!({ "url": url, "offer": offer })))
}

#[derive(Deserialize)]
pub(super) struct ProofQuery {
    branch: String,
}

/// How well Proofkin fits the repository linked as folder `name` on this profile or one of its
/// digital workers (see [`crate::repo_fit::fit`]): its rows, from what Connect a repository and
/// doctor kept. Reads no host and changes nothing.
pub(super) async fn repo_fit(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let report = tokio::task::spawn_blocking(move || crate::repo_fit::fit(&profile, &name))
        .await
        .map_err(internal)?
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!(report)))
}

/// Where the work of each of a linked repository's task branches is (see
/// [`crate::github::branch_states`]), asked of GitHub with the profile's account, against
/// the repository's branch as GitHub has it now (fetched when the last fetch is a few
/// minutes old); what went wrong instead, if GitHub can't say.
pub(super) async fn repo_branches(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    // Offline, the clone's own copy is used: the states are as of its last fetch.
    let stale = creds
        .refresh_base(&repo, Duration::from_secs(300))
        .await
        .err()
        .map(|e| format!("{e:#}"));
    let branches = crate::github::task_branches(&repo)
        .await
        .unwrap_or_default();
    let api = crate::tracker::GhApi::new(creds);
    Ok(Json(
        match crate::github::branch_states(&api, &repo, &branches).await {
            Ok(states) => json!({ "states": states, "fetch_error": stale }),
            Err(e) => json!({ "states": {}, "error": format!("{e:#}"), "fetch_error": stale }),
        },
    ))
}

/// What a pull request from a task branch would carry: its commits, files and diff
/// (see [`crate::github::branch_changes`]), to review before opening it or deleting it.
pub(super) async fn branch_changes(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<ProofQuery>,
) -> Result<Json<Value>, ApiError> {
    let (repo, _) = linked(&s, &name)?;
    crate::github::branch_changes(&repo, &q.branch)
        .await
        .map(|c| Json(json!(c)))
        .map_err(|e| bad_request(format!("{e:#}")))
}

/// Deletes a task branch of a linked repository, on GitHub and in the clone.
pub(super) async fn delete_task_branch(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<ProofQuery>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    creds
        .delete_branch(&repo, &q.branch)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!("Deleted task branch {} of {}", q.branch, repo.slug),
    );
    super::github::github_changed(&s).await;
    Ok(Json(json!({ "deleted": q.branch })))
}

/// The proof a pull request from task branch `branch` would carry (see
/// [`crate::github::branch_proof`]), for the pull request form.
pub(super) async fn branch_proof(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<ProofQuery>,
) -> Result<Json<Value>, ApiError> {
    let (repo, _) = linked(&s, &name)?;
    let profile = s.info.profile.reload().map_err(internal)?;
    Ok(Json(
        // The preview assumes the notes ref will reach the repository.
        match crate::github::branch_proof(&repo.path, &q.branch, &profile, true).await {
            Ok(Some(proof)) => json!({ "proof": proof }),
            Ok(None) => json!({
                "proof": null,
                "reason": "Its commit has no signed record (not made by a task of this version).",
            }),
            Err(e) => json!({ "proof": null, "reason": format!("{e:#}") }),
        },
    ))
}

/// This boss's clones of its linked repositories, as `profile` has them now, brought up to
/// date with the accounts of their hosts, but never one a task works in (#1576).
pub(super) fn linked_clones(s: &Shared, profile: &Profile) -> crate::github::clones::Clones {
    let agent = s.agent.clone();
    crate::github::clones::Clones::of(profile).sparing(move |path| agent.works_in(path))
}

/// Tells the feed of the clones `updated` reads as they are, each once (see
/// [`crate::github::clones::Notices`]).
pub(super) fn tell_kept_clones(s: &Shared, updated: &crate::github::clones::Updated) {
    let now = crate::runs::unix_now();
    for kept in s.kept_clones.news(updated) {
        s.system("warn", kept.text(now));
    }
}

/// Brings this boss's clones of the linked repositories `plan`'s folders use up to date
/// before it checks or starts the plan, as a task's is before it starts (#1576), with
/// `profile`, the connected `peers` and `squads` as the check has them: the feed hears once
/// of each it reads as it is, and the plan check warns of them.
pub(super) async fn plan_clones(
    s: &Shared,
    profile: &Profile,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> crate::github::clones::Updated {
    let updated = linked_clones(s, profile)
        .update_plan(plan, peers, squads)
        .await;
    tell_kept_clones(s, &updated);
    updated
}

/// Brings this boss's linked clones up to date every [`crate::github::clones::EVERY`] while
/// it runs (#1576), as [`repo_branches`] only fetches their repositories' branches: what it
/// reads of them stays current between plans. A clone a task works in waits for the next
/// time; the feed hears once of each kept as it is.
pub(super) fn keep_clones_current(s: &AppState) {
    let (profile, feed) = (Arc::downgrade(s), Arc::downgrade(s));
    crate::github::clones::keep_current(
        &s.agent,
        move || profile.upgrade().map(|s| s.profile_now()),
        move |updated| {
            if let Some(s) = feed.upgrade() {
                tell_kept_clones(&s, updated);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo_account::{RepoAccounts, WorkAccount};
    use crate::start::tests::with_fake_gh;

    #[test]
    fn link_repo_offers_the_hosts_login_and_warns_only_for_work() {
        with_fake_gh(
            "ui::repo_links::tests::link_repo_offers_the_hosts_login_and_warns_only_for_work",
            async |dir| {
                let boss = crate::ui::images::tests::boss().await;
                let profile = &boss.server.shared.info.profile;
                profile.set_github("alice", "github.com").unwrap();
                let status = dir.join("auth-status.json");
                let mut hosts = json!({
                    "github.com": [{"state":"success", "login":"alice"}],
                    "corp.ghe.com": [
                        {"state":"success", "login":"other"},
                        {"state":"success", "login":"alice-corp", "active":true}
                    ]
                });
                std::fs::write(&status, json!({"hosts": hosts}).to_string()).unwrap();
                let refused = async |repo: &str| {
                    let (code, body) = boss.post("/api/repos", json!({"repo": repo})).await;
                    assert_eq!(code, 400, "{body}");
                    assert!(
                        body["error"]
                            .as_str()
                            .unwrap()
                            .contains("Connect a repository")
                    );
                    let connect = &body["connect"];
                    assert!(
                        connect["reason"]
                            .as_str()
                            .unwrap()
                            .contains("profile's own GitHub account")
                    );
                    connect.clone()
                };
                let corp = refused("corp.ghe.com/acme/app").await;
                assert_eq!(corp["host"], "corp.ghe.com");
                assert_eq!(corp["url"], "https://corp.ghe.com/acme/app");
                assert_eq!(corp["account"], "alice-corp");
                let (code, offered) = boss
                    .post("/api/repo-connect/accounts", json!({"url": corp["url"]}))
                    .await;
                assert_eq!(code, 200, "{offered}");
                let options = &offered["choices"][0]["fields"][0]["options"];
                assert_eq!(options, &json!(["other", corp["account"]]));
                assert!(corp["login_command"].is_null());
                assert_eq!(corp["work"], true);
                let note = corp["work_note"].as_str().unwrap();
                for text in [
                    "work repository",
                    "company-managed",
                    "corp.ghe.com",
                    "(own)",
                    "(off)",
                ] {
                    assert!(note.contains(text), "{note}");
                }

                hosts["corp.ghe.com"] = json!([{"state":"failure", "login":"alice-corp"}]);
                std::fs::write(&status, json!({"hosts": hosts}).to_string()).unwrap();
                let missing = refused("https://corp.ghe.com/acme/app.git").await;
                assert_eq!(missing["url"], corp["url"]);
                assert!(missing["account"].is_null());
                assert_eq!(
                    missing["login_command"],
                    "gh auth login --hostname corp.ghe.com"
                );
                assert_eq!(missing["work"], true);
                assert_eq!(missing["work_note"], note);

                profile.set_github("alice-corp", "corp.ghe.com").unwrap();
                let repo = "github.com/acme/app";
                let personal = refused(repo).await;
                assert_eq!(personal["account"], "alice");
                assert_eq!(personal["work"], false);
                assert!(personal.get("work_note").is_none());
                let marked = WorkAccount::new("github.com", "Alice").unwrap();
                profile.mark_work_account(&marked, true).unwrap();
                let work = refused(repo).await;
                assert_eq!(work["work"], true);
                assert!(work["work_note"].as_str().unwrap().contains("github.com"));

                // Connect keeps a repository's account even when gh has another active one.
                hosts["github.com"] = json!([
                    {"state":"success", "login":"alice", "active":true},
                    {"state":"success", "login":"personal"}
                ]);
                std::fs::write(&status, json!({"hosts": hosts}).to_string()).unwrap();
                let connections = json!({"accounts": [
                    {"host":"github.com", "slug":"acme/app",
                     "account":{"kind":"gh-auth", "user":"personal"}},
                    {"host":"github.com", "slug":"acme/token",
                     "account":{"kind":"github-token"}}
                ]});
                std::fs::write(RepoAccounts::path(&profile.dir), connections.to_string()).unwrap();
                let kept = refused(repo).await;
                assert_eq!(kept["account"], "personal");
                assert_eq!(kept["work"], false);
                assert!(kept.get("work_note").is_none());
                assert_eq!(refused("github.com/acme/token").await["work"], true);

                // Connect keeps no account for another casing, so the active login decides.
                hosts["github.com"] = json!([{"state":"success", "login":"alice", "active":true}]);
                std::fs::write(&status, json!({"hosts": hosts}).to_string()).unwrap();
                assert_eq!(refused(repo).await["work"], false);
                let recased = refused("github.com/acme/App").await;
                let (code, offered) = boss
                    .post("/api/repo-connect/accounts", json!({"url": recased["url"]}))
                    .await;
                assert_eq!(code, 200, "{offered}");
                assert!(offered["kept"].is_null());
                assert_eq!(recased["account"], "alice");
                assert_eq!(recased["work"], true);
                assert!(!profile.repos_path().exists());
                boss.agent.shutdown().await;
            },
        );
    }
}
