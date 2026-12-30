//! Azure Boards' side of closing the Tasks a run left once the work item it was for is closed
//! (see [`crate::tracker::closed_work`], which decides): what their states say, read in one
//! query, and the changes that close them.

use super::*;
use crate::inbox::sources::azure::quoted;
use crate::tracker::closed_work::State;

/// The most work items one query asks the states of.
const STATES: usize = 200;
/// The field that says when a work item's state last changed.
const STATE_CHANGED: &str = "Microsoft.VSTS.Common.StateChangeDate";

/// A work item as [`Look::states`] read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tracker) struct Read {
    /// Its state's name.
    pub(in crate::tracker) name: String,
    /// Closed in a Completed or Removed state, open in another.
    pub(in crate::tracker) state: State,
    /// When its state last changed, as Azure DevOps says it.
    pub(in crate::tracker) changed: Option<String>,
}

/// The state a Task of work that won't be done goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tracker) struct Left {
    pub(in crate::tracker) state: String,
    /// Whether it says the work won't be done: not the state of a Task that is done, for a
    /// process that has no other.
    pub(in crate::tracker) removed: bool,
}

/// One look at a project's work items: each type's states are read once.
pub(in crate::tracker) struct Look {
    boards: Boards,
    /// What Azure DevOps answered, by type; none when it didn't.
    types: tokio::sync::Mutex<BTreeMap<String, Option<Value>>>,
}

impl Look {
    pub(in crate::tracker) async fn connect(
        profile: &Profile,
        project: &BoardsProject,
    ) -> Result<Self> {
        // A run on a work item its plan names uses the account of the project's first connected
        // repository (see [`boards_repo`](crate::tracker::mapping::boards_repo)).
        let boards = Boards::connect(profile, project, None).await?;
        Ok(Self::new(boards))
    }

    pub(super) fn new(boards: Boards) -> Self {
        Self {
            boards,
            types: tokio::sync::Mutex::default(),
        }
    }

    /// The states of the work items `ids`, in one query. One the project doesn't have, or the
    /// account can't read, is missing: Azure DevOps doesn't say which.
    pub(in crate::tracker) async fn states(&self, ids: &[u64]) -> Result<HashMap<u64, Read>> {
        let mut found = HashMap::new();
        for ids in ids.chunks(STATES) {
            let files = AzFiles::new()?;
            let query = wiql(&self.boards.project.project, ids);
            let path = files.write("states.wiql", &query)?;
            let listed = self
                .boards
                .az(&[
                    "boards",
                    "query",
                    &format!("--wiql=@{}", path.display()),
                    &self.boards.organization(),
                    &format!("--project={}", self.boards.project.project),
                    "--output",
                    "json",
                ])
                .await
                .map_err(|e| self.boards.refused(Need::Read, e))?;
            let listed = listed.as_array();
            for item in listed.context("az boards query answered no list")? {
                let fields = &item["fields"];
                let (Some(id), Some(kind), Some(name)) = (
                    item["id"].as_u64(),
                    fields["System.WorkItemType"].as_str(),
                    fields["System.State"].as_str(),
                ) else {
                    continue;
                };
                let state = self.state(kind, name).await;
                let name = name.to_owned();
                let changed = fields[STATE_CHANGED].as_str().map(str::to_owned);
                let read = Read {
                    name,
                    state,
                    changed,
                };
                found.insert(id, read);
            }
        }
        Ok(found)
    }

    /// Whether a work item of type `kind` is open in state `name`, by the state's category.
    async fn state(&self, kind: &str, name: &str) -> State {
        let listed = self.type_states(kind).await;
        let states = listed
            .as_ref()
            .and_then(|listed| listed["value"].as_array());
        let state = states
            .into_iter()
            .flatten()
            .find(|state| state["name"].as_str() == Some(name));
        match state.and_then(|state| state["category"].as_str()) {
            Some("Completed" | "Removed") => State::Closed,
            Some(_) => State::Open,
            None => State::Unread,
        }
    }

    /// The states of type `kind`, as Azure DevOps lists them.
    async fn type_states(&self, kind: &str) -> Option<Value> {
        let mut types = self.types.lock().await;
        if let Some(known) = types.get(kind) {
            return known.clone();
        }
        let read = async {
            check_type(kind)?;
            self.boards
                .read("workItemTypeStates", &[("type", kind)])
                .await
        };
        let read = read
            .await
            .inspect_err(|e| eprintln!("Tracker: reading the states of a {kind}: {e:#}"))
            .ok();
        types.insert(kind.to_owned(), read.clone());
        read
    }

    /// The state the Tasks of work that won't be done go to: their type's Removed state, or the
    /// one a Task that is done closes to where the process has none.
    pub(in crate::tracker) async fn left(&self) -> Result<Left> {
        let listed = self.type_states(TASK).await;
        let listed = listed.with_context(|| {
            format!(
                "could not read the states of a Task in Azure DevOps project {}",
                self.boards.project.name()
            )
        })?;
        let states = States::of(&listed)?;
        Ok(match states.removed {
            Some(state) => Left {
                state,
                removed: true,
            },
            None => Left {
                state: states.completed,
                removed: false,
            },
        })
    }

    /// Whether work item `id` already says why `run` (as [`run_name_first`] says it) left its
    /// Tasks, among its comments. A mark no one sees may not outlive Azure Boards' cleaning of a
    /// comment's HTML, so the comment's own first words are looked for. An error if it isn't
    /// among those read and there are more.
    pub(in crate::tracker) async fn has_said(&self, id: u64, run: &str) -> Result<bool> {
        let said = text::plain(&text::words(&text::left_lead(run)), false);
        let item = id.to_string();
        let mut token: Option<String> = None;
        let mut seen = 0;
        for _ in 0..MAX_COMMENT_PAGES {
            let query: Vec<(&str, &str)> = token
                .iter()
                .map(|token| ("continuationToken", token.as_str()))
                .collect();
            let page = self
                .boards
                .read_with("comments", &[("workItemId", &item)], &query)
                .await?;
            let comments = page["comments"]
                .as_array()
                .with_context(|| format!("Azure DevOps didn't list the comments on #{id}"))?;
            let found = comments
                .iter()
                .filter_map(|comment| comment["text"].as_str())
                .any(|html| text::plain(html, false).contains(&said));
            if found {
                return Ok(true);
            }
            seen += comments.len() as u64;
            token = page["continuationToken"]
                .as_str()
                .filter(|token| !token.is_empty())
                .map(str::to_owned);
            if token.is_none() {
                if page["totalCount"]
                    .as_u64()
                    .is_none_or(|total| seen >= total)
                {
                    return Ok(false);
                }
                break;
            }
        }
        bail!(
            "could not read all the comments on work item #{id}, so whether one says why already \
             isn't known"
        )
    }

    /// Says on work item `id`, in state `closed`, why the Tasks `tasks` of `run` go to `left`.
    /// It keeps its state.
    pub(in crate::tracker) async fn say(
        &self,
        id: u64,
        run: &str,
        closed: &str,
        tasks: &[IssueRef],
        left: &Left,
    ) -> Result<()> {
        let comment = text::left(run, closed, tasks, left);
        self.boards.update(id, None, Some(&comment)).await
    }

    /// Moves Task `id` to `left`.
    pub(in crate::tracker) async fn close(&self, id: u64, left: &Left) -> Result<()> {
        self.boards.update(id, Some(&left.state), None).await
    }
}

/// The WIQL query of the types and states of the work items `ids` of `project`, and when the
/// states last changed.
fn wiql(project: &str, ids: &[u64]) -> String {
    let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
    format!(
        "SELECT [System.Id], [System.WorkItemType], [System.State], [{STATE_CHANGED}] FROM \
         WorkItems WHERE [System.TeamProject] = {} AND [System.Id] IN ({})",
        quoted(project),
        ids.join(", ")
    )
}
