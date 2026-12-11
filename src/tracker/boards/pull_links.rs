//! A pull request step's pull request linked to its run's work item in Azure Boards (#1891). On
//! Azure Repos the step links its pull request to its step's Task, or to the run's work item,
//! when it opens it and again if the link goes missing (`az repos pr work-item`), so a branch
//! policy that checks for linked work items passes. It links with the account of the pull
//! request's repository, and only that work item, once it read it in the project the run is
//! tracked in: a work item's ID is its organization's. On GitHub the pull request's description
//! names the work item instead (see [`crate::pulls::Asked::work_item`]).

use super::*;
use crate::plan::NamedWorkItem;
use crate::repo_account::AzureRepo;

/// Links pull request `number` of Azure Repos repository `repo` to Azure Boards work item
/// `item`, with the repository's `account` and its `token` through `cli`, unless it is linked
/// already: whether it linked it now. A work item of another organization or project than the
/// one `item` names is refused, and changes nothing. When Azure DevOps refuses the account, it
/// says which permission the account lacks in which project, as the run's tracking does.
pub(crate) async fn link_pull_request(
    repo: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    cli: Cli,
    number: u64,
    item: &NamedWorkItem,
) -> Result<bool> {
    let project = BoardsProject::parse(&item.project)?;
    let boards = Boards::with(
        project,
        &repo.repo_ref(),
        account.clone(),
        token.to_owned(),
        cli,
    );
    boards.link_pull_request(repo, number, item.id).await
}

impl Boards {
    /// Links pull request `number` of `repo` to the project's work item `id`, unless it is
    /// linked already: whether it linked it now (see [`link_pull_request`]).
    async fn link_pull_request(&self, repo: &AzureRepo, number: u64, id: u64) -> Result<bool> {
        if !self
            .project
            .organization
            .eq_ignore_ascii_case(&repo.organization)
        {
            bail!(
                "work item {id} is in Azure DevOps organization {}, and pull request {number} in \
                 {}: Azure DevOps links a pull request only to its own organization's work items",
                self.project.organization,
                repo.organization
            );
        }
        let pull = format!("--id={number}");
        let listed = self
            .az(&[
                "repos",
                "pr",
                "work-item",
                "list",
                &pull,
                &self.organization(),
                "--output",
                "json",
            ])
            .await
            .map_err(|e| self.refused(Need::Read, e))?;
        if work_items(&listed).contains(&id) {
            return Ok(false);
        }
        // Read first: only a work item of the project is linked.
        self.shown(id).await?;
        let item = format!("--work-items={id}");
        let linked = self
            .az(&[
                "repos",
                "pr",
                "work-item",
                "add",
                &pull,
                &item,
                &self.organization(),
                "--output",
                "json",
            ])
            .await
            .map_err(|e| self.refused(Need::Write, e))?;
        if !work_items(&linked).contains(&id) {
            bail!(
                "Azure DevOps didn't confirm that it linked work item {id} to pull request \
                 {number}"
            );
        }
        Ok(true)
    }
}

/// The IDs of the work items az lists: those a pull request is linked to, as
/// `az repos pr work-item list` and `add` answer them.
fn work_items(listed: &Value) -> Vec<u64> {
    listed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["id"].as_u64())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The account the fake az has signed in.
    const USER: &str = "worker@example.com";

    /// The Azure Repos tests' fake az (`tests/fixtures/azure_repos_az.cjs`), run with node in a
    /// folder of its own, with pull request 7 of acme/app/app and project acme/app's work items
    /// `items`, which the account may `access` (`write`, `read` or `none`): Azure Boards through
    /// it, with its az login account, and the folder.
    fn fake_az(items: Value, access: &str) -> (Boards, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-az.cjs");
        std::fs::write(
            &script,
            include_str!("../../../tests/fixtures/azure_repos_az.cjs"),
        )
        .unwrap();
        let pull = json!({
            "pullRequestId": 7,
            "status": "active",
            "sourceRefName": "refs/heads/p2p/boss/7",
            "lastMergeSourceCommit": { "commitId": "a".repeat(40) },
        });
        let state = json!({
            "user": USER,
            "prs": [pull],
            "boards": { "items": items, "access": access },
        });
        std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
        let boards = Boards::with(
            BoardsProject::parse("ado:acme/app").unwrap(),
            &repo().repo_ref(),
            RepoAccount::AzLogin { user: USER.into() },
            String::new(),
            Cli::az_with_program("node", vec![script.display().to_string()]),
        );
        (boards, dir)
    }

    fn repo() -> AzureRepo {
        AzureRepo::of_linked(AZURE_HOST, "acme/app/app").unwrap()
    }

    /// Work item `id` of type `kind`, in `project`.
    fn item(id: u64, kind: &str, project: &str) -> Value {
        json!({
            "id": id, "type": kind, "title": format!("Item {id}"), "description": "",
            "state": "New", "parent": null, "comments": [], "project": project,
        })
    }

    /// What the fake az keeps: the work items pull request 7 is linked to, and each pull request
    /// link it made, by work item.
    fn linked(dir: &tempfile::TempDir) -> (Value, Vec<u64>) {
        let text = std::fs::read_to_string(dir.path().join("state.json")).unwrap();
        let state: Value = serde_json::from_str(&text).unwrap();
        let made = std::fs::read_to_string(dir.path().join("workitems.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|line| line["pullRequest"] == 7)
            .map(|line| line["item"].as_u64().unwrap())
            .collect();
        (state["prs"][0]["workItemRefs"].clone(), made)
    }

    /// Issue #1891: a pull request is linked to the work item of the project its run is tracked
    /// in, once: linked already, it isn't linked again. A work item of another project, or one
    /// a run names in another organization, is refused, and no other work item is linked.
    #[tokio::test]
    async fn a_pull_request_is_linked_once_and_only_to_a_work_item_of_its_runs_project() {
        let items = json!([
            item(1, "User Story", "app"),
            item(2, "Task", "app"),
            item(5, "Task", "other"),
        ]);
        let (boards, dir) = fake_az(items, "write");
        assert!(boards.link_pull_request(&repo(), 7, 2).await.unwrap());
        assert!(!boards.link_pull_request(&repo(), 7, 2).await.unwrap());
        let (refs, made) = linked(&dir);
        assert_eq!(refs.as_array().unwrap().len(), 1, "{refs}");
        assert_eq!(refs[0]["id"], "2");
        assert_eq!(made, [2]);

        let refused = boards.link_pull_request(&repo(), 7, 5).await.unwrap_err();
        assert_eq!(
            format!("{refused:#}"),
            "work item 5 isn't in Azure DevOps project acme/app"
        );
        let elsewhere = NamedWorkItem {
            project: "ado:contoso/app".into(),
            id: 2,
        };
        let script = dir.path().join("fake-az.cjs").display().to_string();
        let account = RepoAccount::AzLogin { user: USER.into() };
        let cli = Cli::az_with_program("node", vec![script]);
        let refused = link_pull_request(&repo(), &account, "", cli, 7, &elsewhere)
            .await
            .unwrap_err();
        assert!(
            format!("{refused:#}").starts_with(
                "work item 2 is in Azure DevOps organization contoso, and pull request 7 in acme"
            ),
            "{refused:#}"
        );
        assert_eq!(linked(&dir).1, [2]);
    }

    /// Issue #1891: an account that may read work items but not change them can't link one to a
    /// pull request: it says plainly which permission it lacks in which project, as the run's
    /// tracking does, and links nothing.
    #[tokio::test]
    async fn without_work_items_write_a_pull_request_isnt_linked_and_says_which_permission_lacks() {
        let (boards, dir) = fake_az(json!([item(2, "Task", "app")]), "read");
        let refused = boards.link_pull_request(&repo(), 7, 2).await.unwrap_err();
        let said = format!("{refused:#}");
        assert!(
            said.starts_with(
                "az login account worker@example.com can't create or change work items in Azure \
                 DevOps project acme/app: it lacks the Work Items (Read & write) permission \
                 there (Edit work items in this node"
            ),
            "{said}"
        );
        let (refs, made) = linked(&dir);
        assert!(refs.is_null() || refs == json!([]), "{refs}");
        assert!(made.is_empty());
    }
}
