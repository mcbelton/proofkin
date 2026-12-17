//! New issues on the board (#2814). Each time the tracker looks (`tracker sync`, **Check
//! now**, and the agent's periodic check), the open issues filed in its repository since its
//! last look go on its board as Ready (its to-do status), so the board's items list them and
//! planning from them doesn't leave them out: those filed outside Proofkin too, with
//! `gh issue create` or on GitHub. An issue on the board already is left as it is, with its
//! status. Only issues filed by the tracker's account or by someone who can push to the
//! repository go on it: on a public repository anyone can file one, and the board's Ready
//! items are planned and suggested from. The owner narrows them to those
//! with a label, or turns it off (see [`NewIssueFilter`]).
//!
//! What is new is what was filed after the last look: the tracker keeps the newest issue
//! number it looked at ([`NewIssues::after`]). Linking it notes the newest issue there then
//! (or its first look, when that couldn't be read, notes it and adds none), so the issues filed
//! before stay where they are (Add existing issues puts them on the board), and those filed
//! after go on it, even those filed before its first look.
//! An issue filed in the last [`GRACE_MINUTES`] waits for the next look: Proofkin puts the issues it
//! files on the board itself, with their own status, moments after it makes them. One that
//! couldn't be put on the board is tried again at the next look.

use super::*;
use chrono::{DateTime, TimeDelta, Utc};

/// How many minutes after an issue is filed a look leaves it for the next one.
const GRACE_MINUTES: i64 = 5;
/// Issues read to a page, newest first.
const PAGE: usize = 50;
/// The most pages one look reads.
const MAX_PAGES: usize = 10;

const NEW_ISSUES_QUERY: &str = "query NewIssues($owner: String!, $name: String!, $first: Int!, $after: String, $status: String!) { repository(owner: $owner, name: $name) { issues(first: $first, after: $after, orderBy: { field: CREATED_AT, direction: DESC }) { pageInfo { hasNextPage endCursor } nodes { id number title state createdAt author { login } authorAssociation labels(first: 20) { nodes { name } } projectItems(first: 20) { nodes { id project { id } status: fieldValueByName(name: $status) { ... on ProjectV2ItemFieldSingleSelectValue { name } } } } } } } }";

/// Which of its repository's new issues a tracker puts on its board, and up to which issue it
/// has looked (see the [module](self)).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewIssues {
    #[serde(default, skip_serializing_if = "NewIssueFilter::is_every")]
    pub add: NewIssueFilter,
    /// The newest issue number the last look saw: those after it are new. None before the
    /// first look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
}

impl NewIssues {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Which new open issues go on the board.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewIssueFilter {
    /// Every one filed by someone who can push to the repository (the default).
    #[default]
    Every,
    /// Those of them with this label, whatever its case.
    Label(String),
    /// None.
    Off,
}

impl NewIssueFilter {
    fn is_every(&self) -> bool {
        *self == Self::Every
    }

    /// The filter `text` names: `all`, `off` or `label:<name>`.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if let Some((key, label)) = text.split_once(':')
            && key.trim().eq_ignore_ascii_case("label")
        {
            let label = label.trim();
            if label.is_empty() {
                bail!("label: names no label");
            }
            return Ok(Self::Label(label.to_owned()));
        }
        match text.to_ascii_lowercase().as_str() {
            "all" | "every" | "on" => Ok(Self::Every),
            "off" | "none" => Ok(Self::Off),
            _ => bail!("{text:?} isn't all, off or label:<name>"),
        }
    }

    /// What it puts on the board, in words.
    pub fn describe(&self) -> String {
        match self {
            Self::Every => {
                "every new open issue filed by someone who can push to the repository goes on \
                 the board as to do"
                    .to_owned()
            }
            Self::Label(label) => format!(
                "new open issues labeled {label:?}, filed by someone who can push to the \
                 repository, go on the board as to do"
            ),
            Self::Off => "new issues aren't put on the board".to_owned(),
        }
    }

    fn takes(&self, labels: &[&str]) -> bool {
        match self {
            Self::Every => true,
            Self::Label(wanted) => labels.iter().any(|l| l.eq_ignore_ascii_case(wanted)),
            Self::Off => false,
        }
    }
}

/// What a look for new issues did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NewIssuesAdded {
    /// The issues it put on the board.
    pub added: Vec<Added>,
    pub problems: Vec<String>,
    /// How far it looked: the next look's [`NewIssues::after`].
    #[serde(skip)]
    pub after: Option<u64>,
}

/// An issue filed after the last look, as it reads it.
struct Filed {
    id: String,
    number: u64,
    title: String,
    open: bool,
    created: Option<DateTime<Utc>>,
    labels: Vec<String>,
    on_board: bool,
    /// Its item on the board when it is on it without a status, as a look whose status
    /// GitHub refused leaves it.
    unset_item: Option<String>,
    /// Filed by the tracker's account or by someone who can push to the repository.
    trusted: bool,
}

/// Whether an issue filed by `author`, with `association` to the repository, may go on the
/// board unasked: the tracker's account (`login`) filed it, or someone who can push to the
/// repository did. Anyone else's waits for the owner to add it (Add existing issues).
fn trusted_author(author: Option<&str>, association: Option<&str>, login: &str) -> bool {
    matches!(association, Some("OWNER" | "MEMBER" | "COLLABORATOR"))
        || author.is_some_and(|a| !login.is_empty() && a.eq_ignore_ascii_case(login))
}

impl Tracker {
    /// Puts on the board, as to do, the open issues of the repository filed since the last
    /// look ([`NewIssues::after`]) that its filter takes and that aren't on it, but those filed
    /// in the [`GRACE_MINUTES`] before `now`; says how far it looked. Without a board, or with the
    /// filter off, it reads nothing. The first look notes the newest issue and adds none.
    pub async fn add_new_issues(&self, now: DateTime<Utc>) -> Result<NewIssuesAdded> {
        let setting = &self.config.new_issues;
        let mut result = NewIssuesAdded {
            after: setting.after,
            ..NewIssuesAdded::default()
        };
        let Some(board) = &self.board else {
            return Ok(result);
        };
        if setting.add == NewIssueFilter::Off {
            return Ok(result);
        }
        let Some(after) = setting.after else {
            let (newest, _) = self.filed_page(board, 1, Value::Null).await?;
            result.after = Some(newest.first().map_or(0, |f| f.number));
            return Ok(result);
        };
        let mut filed = Vec::new();
        let mut cursor = Value::Null;
        let mut reached = false;
        for _ in 0..MAX_PAGES {
            let (page, next) = self.filed_page(board, PAGE, cursor).await?;
            reached = page.iter().any(|f| f.number <= after);
            filed.extend(page.into_iter().filter(|f| f.number > after));
            match next {
                Some(next) if !reached => cursor = next,
                _ => {
                    reached = true;
                    break;
                }
            }
        }
        if !reached {
            result.problems.push(format!(
                "More than {} issues were filed since the last look: only the newest were \
                 looked at",
                PAGE * MAX_PAGES
            ));
        }
        let newest = filed.iter().map(|f| f.number).max().unwrap_or(after);
        let mut waiting: Vec<u64> = Vec::new();
        let mut adding: Vec<&Filed> = Vec::new();
        // Each one on the board now, its item, and whether it was on it already.
        let mut put: Vec<(&Filed, String, bool)> = Vec::new();
        for f in &filed {
            let labels: Vec<&str> = f.labels.iter().map(String::as_str).collect();
            // One on the board keeps its status; one there without a status, as a look whose
            // status GitHub refused leaves it, gets one.
            let placed = f.on_board && f.unset_item.is_none();
            if !f.open || placed || !f.trusted || !setting.add.takes(&labels) {
                continue;
            }
            if f.created
                .is_some_and(|at| at > now - TimeDelta::minutes(GRACE_MINUTES))
            {
                waiting.push(f.number);
                continue;
            }
            match &f.unset_item {
                Some(item) => put.push((f, item.clone(), true)),
                None => adding.push(f),
            }
        }
        adding.sort_by_key(|f| f.number);
        let ids: Vec<String> = adding.iter().map(|f| f.id.clone()).collect();
        for (f, item) in adding.into_iter().zip(self.board_add(&ids).await) {
            match item {
                Ok(item) => put.push((f, item, false)),
                Err(e) => {
                    result.problems.push(format!("#{}: {e:#}", f.number));
                    waiting.push(f.number);
                }
            }
        }
        put.sort_by_key(|(f, _, _)| f.number);
        let (numbers, ops): (Vec<u64>, Vec<Op>) = put
            .iter()
            .filter_map(|(f, item, _)| Some((f.number, self.status_op(item, Status::Todo)?)))
            .unzip();
        let mut unset = HashSet::new();
        for (n, r) in numbers
            .into_iter()
            .zip(self.run_ops("NewIssueStatuses", ops).await)
        {
            // One whose status GitHub refused is looked at again next time.
            if let Err(e) = r {
                result.problems.push(format!("#{n}'s status: {e:#}"));
                unset.insert(n);
                waiting.push(n);
            }
        }
        let todo = board
            .status
            .as_ref()
            .and_then(|f| f.option_name(Status::Todo));
        result.added = put
            .into_iter()
            .map(|(f, _, already)| Added {
                number: f.number,
                kind: "issue",
                title: f.title.clone(),
                open: true,
                status: todo.clone().filter(|_| !unset.contains(&f.number)),
                already,
            })
            .collect();
        // What waits is looked at again next time, and what was filed after it with it.
        result.after = Some(waiting.iter().min().map_or(newest, |n| n - 1));
        Ok(result)
    }

    /// Notes the newest issue of the repository as where looks for new issues start, as the
    /// tracker is linked (see [`prepare_link`]): those filed after it go on the board at the
    /// first look. Nothing without a board, or when the issues can't be read: the first look
    /// notes it then.
    pub(super) async fn note_newest_issue(&mut self) {
        if self.config.new_issues.after.is_some() {
            return;
        }
        let Some(board) = &self.board else {
            return;
        };
        if let Ok((newest, _)) = self.filed_page(board, 1, Value::Null).await {
            self.config.new_issues.after = Some(newest.first().map_or(0, |f| f.number));
        }
    }

    /// A page of the repository's issues, newest first, and the cursor of the next.
    async fn filed_page(
        &self,
        board: &Board,
        first: usize,
        cursor: Value,
    ) -> Result<(Vec<Filed>, Option<Value>)> {
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let status = board
            .status
            .as_ref()
            .map_or("Status", |field| field.name.as_str());
        let data = self
            .api
            .graphql(
                NEW_ISSUES_QUERY,
                json!({ "owner": owner, "name": name, "first": first, "after": cursor,
                        "status": status }),
            )
            .await?
            .ok()
            .with_context(|| format!("reading the new issues of {}", self.config.repo))?;
        let list = data
            .pointer("/repository/issues")
            .cloned()
            .unwrap_or_default();
        let filed = list
            .get("nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default();
                let names = |pointer: &str| {
                    v.pointer(pointer)
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                };
                let items = names("/projectItems/nodes");
                let item = items
                    .iter()
                    .find(|i| i.pointer("/project/id").and_then(Value::as_str) == Some(&board.id));
                Some(Filed {
                    id: text("id").to_owned(),
                    number: v.get("number")?.as_u64()?,
                    title: text("title").to_owned(),
                    open: text("state") == "OPEN",
                    created: DateTime::parse_from_rfc3339(text("createdAt"))
                        .ok()
                        .map(|at| at.with_timezone(&Utc)),
                    labels: names("/labels/nodes")
                        .iter()
                        .filter_map(|l| l.get("name")?.as_str().map(str::to_owned))
                        .collect(),
                    on_board: item.is_some(),
                    unset_item: item
                        .filter(|i| board.status.is_some() && i.pointer("/status/name").is_none())
                        .and_then(|i| i.get("id")?.as_str().map(str::to_owned)),
                    trusted: trusted_author(
                        v.pointer("/author/login").and_then(Value::as_str),
                        v.get("authorAssociation").and_then(Value::as_str),
                        &self.login,
                    ),
                })
            })
            .collect();
        let next = match list
            .pointer("/pageInfo/hasNextPage")
            .and_then(Value::as_bool)
        {
            Some(true) => list.pointer("/pageInfo/endCursor").cloned(),
            _ => None,
        };
        Ok((filed, next))
    }
}

/// Looks for the new issues of each linked tracker's repository (see
/// [`Tracker::add_new_issues`]), keeping how far each looked.
pub async fn add_new_issues(profile: &Profile) -> [(Slot, Result<NewIssuesAdded>); 2] {
    let (main, tasks) = tokio::join!(
        add_new_in_slot(profile, Slot::Main),
        add_new_in_slot(profile, Slot::Tasks),
    );
    [(Slot::Main, main), (Slot::Tasks, tasks)]
}

async fn add_new_in_slot(profile: &Profile, slot: Slot) -> Result<NewIssuesAdded> {
    let path = slot.path(profile);
    let Some(config) = TrackerConfig::load(&path)?
        .filter(|c| c.project.is_some() && c.new_issues.add != NewIssueFilter::Off)
    else {
        return Ok(NewIssuesAdded::default());
    };
    let tracker = config.connect(profile).await?;
    add_new_to(&path, &tracker, Utc::now()).await
}

/// Sets which new issues `slot`'s linked GitHub tracker puts on its board; its setting now.
pub fn set_new_issues(profile: &Profile, slot: Slot, add: NewIssueFilter) -> Result<NewIssues> {
    let path = slot.path(profile);
    let _lock = FileLock::acquire(&path)?;
    let Some(mut config) = TrackerConfig::load(&path)? else {
        bail!(
            "profile '{}' has no {} on GitHub",
            profile.name,
            slot.label()
        );
    };
    if config.new_issues.add != add {
        config.new_issues.add = add;
        config.save(&path)?;
    }
    Ok(config.new_issues)
}

/// Looks for `tracker`'s new issues at `now`, and keeps how far it looked in its link at
/// `path`, if it still links the same repository.
pub(super) async fn add_new_to(
    path: &Path,
    tracker: &Tracker,
    now: DateTime<Utc>,
) -> Result<NewIssuesAdded> {
    let result = tracker.add_new_issues(now).await?;
    if result.after != tracker.config.new_issues.after {
        let _lock = FileLock::acquire(path)?;
        if let Some(mut config) =
            TrackerConfig::load(path)?.filter(|config| config.same_repo(&tracker.config))
        {
            config.new_issues.after = result.after;
            config.save(path)?;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config};

    fn issue(number: u64, open: bool) -> FakeIssue {
        FakeIssue {
            number,
            open,
            title: format!("Issue {number}"),
            ..FakeIssue::default()
        }
    }

    /// Long after every issue the tests file.
    fn later() -> DateTime<Utc> {
        Fake::created(1_000)
    }

    fn numbers(added: &NewIssuesAdded) -> Vec<(u64, Option<String>)> {
        added
            .added
            .iter()
            .map(|a| (a.number, a.status.clone()))
            .collect()
    }

    async fn look(fake: &Arc<Fake>, new_issues: &NewIssues, now: DateTime<Utc>) -> NewIssuesAdded {
        let config = TrackerConfig {
            new_issues: new_issues.clone(),
            ..config()
        };
        let tracker = Tracker::connect(fake.clone(), config).await.unwrap();
        let added = tracker.add_new_issues(now).await.unwrap();
        assert!(added.problems.is_empty(), "{:?}", added.problems);
        added
    }

    #[tokio::test]
    async fn a_new_issue_from_someone_who_cant_push_stays_off_the_board() {
        let by = |number: u64, author: Option<(&'static str, &'static str)>| FakeIssue {
            author,
            ..issue(number, true)
        };
        let fake = Fake::with(&[
            issue(1, true),
            by(2, Some(("mallory", "NONE"))),
            by(3, Some(("eve", "CONTRIBUTOR"))),
            by(4, Some(("carol", "COLLABORATOR"))),
            by(5, Some(("dave", "MEMBER"))),
            // The tracker's own account, whatever GitHub calls it.
            by(6, Some(("Alice", "CONTRIBUTOR"))),
            by(7, None),
        ]);
        let seen = NewIssues {
            after: Some(1),
            ..NewIssues::default()
        };
        let added = look(&fake, &seen, later()).await;
        let todo = || Some("Todo".to_owned());
        assert_eq!(
            numbers(&added),
            [(4, todo()), (5, todo()), (6, todo()), (7, todo())]
        );
        assert_eq!(fake.status(2), None);
        assert_eq!(fake.status(3), None);
        // They aren't looked at again: the owner adds them by number.
        assert_eq!(added.after, Some(7));
    }

    #[tokio::test]
    async fn an_issue_filed_outside_proofkin_goes_on_the_board_as_ready_at_the_next_look() {
        let fake = Fake::with(&[
            FakeIssue {
                item: Some("PVTI1".into()),
                status: Some("🏗 In progress".into()),
                ..issue(1, true)
            },
            issue(2, true),
            issue(3, false),
        ]);
        // The first look only notes the newest issue: those filed before stay off the board.
        let mut seen = NewIssues::default();
        let first = look(&fake, &seen, later()).await;
        assert!(first.added.is_empty());
        assert_eq!(first.after, Some(3));
        assert!(fake.calls("addProjectV2ItemById").is_empty());
        seen.after = first.after;

        // Filed since, with gh issue create: an open issue, one someone put on the board, a
        // closed one and a pull request.
        {
            let mut issues = fake.issues.lock().unwrap();
            for filed in [
                issue(4, true),
                FakeIssue {
                    item: Some("PVTI5".into()),
                    status: Some("👀 In review".into()),
                    ..issue(5, true)
                },
                issue(6, false),
                FakeIssue {
                    pr: true,
                    ..issue(7, true)
                },
            ] {
                issues.insert(filed.number, filed);
            }
        }
        let next = look(&fake, &seen, later()).await;
        assert_eq!(numbers(&next), [(4, Some("Todo".to_owned()))]);
        assert_eq!(fake.status(4).as_deref(), Some("Todo"));
        assert_eq!(fake.status(5).as_deref(), Some("👀 In review"));
        assert_eq!(fake.status(1).as_deref(), Some("🏗 In progress"));
        assert_eq!(fake.status(2), None, "filed before the first look");
        assert_eq!(fake.calls("addProjectV2ItemById").len(), 1);
        assert_eq!(next.after, Some(6));
        seen.after = next.after;

        // Nothing new: nothing is added again.
        let again = look(&fake, &seen, later()).await;
        assert!(again.added.is_empty());
        assert_eq!(again.after, Some(6));
        assert_eq!(fake.calls("addProjectV2ItemById").len(), 1);
    }

    #[tokio::test]
    async fn new_issues_wait_while_just_filed_or_unadded_and_follow_the_label_filter() {
        let mut labeled = issue(3, true);
        labeled.labels = vec!["LA1".into()];
        let fake = Fake::with(&[
            issue(1, true),
            issue(2, true),
            labeled.clone(),
            issue(4, true),
        ]);
        fake.labels
            .lock()
            .unwrap()
            .push(("LA1".into(), "Proofkin".into()));
        let seen = NewIssues {
            after: Some(1),
            ..NewIssues::default()
        };
        // #4 was filed a minute ago: it waits, and the look comes back to it.
        let young = look(&fake, &seen, Fake::created(4) + TimeDelta::minutes(1)).await;
        assert_eq!(
            numbers(&young),
            [(2, Some("Todo".into())), (3, Some("Todo".into()))]
        );
        assert_eq!(young.after, Some(3));
        let next = look(
            &fake,
            &NewIssues {
                after: young.after,
                ..NewIssues::default()
            },
            later(),
        )
        .await;
        assert_eq!(numbers(&next), [(4, Some("Todo".into()))]);
        assert_eq!(next.after, Some(4));

        // A label filter takes only the issues with that label, whatever its case.
        let fake = Fake::with(&[issue(1, true), issue(2, true), labeled]);
        fake.labels
            .lock()
            .unwrap()
            .push(("LA1".into(), "Proofkin".into()));
        let filtered = NewIssues {
            add: NewIssueFilter::parse("label: proofkin").unwrap(),
            after: Some(1),
        };
        let only = look(&fake, &filtered, later()).await;
        assert_eq!(numbers(&only), [(3, Some("Todo".into()))]);
        assert_eq!(fake.status(2), None);

        // Turned off, it reads nothing and keeps where it was.
        let off = NewIssues {
            add: NewIssueFilter::parse("off").unwrap(),
            after: Some(1),
        };
        let fake = Fake::with(&[issue(1, true), issue(2, true)]);
        let none = look(&fake, &off, later()).await;
        assert!(none.added.is_empty());
        assert_eq!(none.after, Some(1));
        assert!(fake.calls("NewIssues").is_empty());

        // One GitHub won't put on the board is a problem, and tried again next time.
        let fake = Fake::with(&[issue(1, true), issue(2, true), issue(3, true)]);
        fake.add_failures.lock().unwrap().extend([false, false]);
        let config = TrackerConfig {
            new_issues: seen.clone(),
            ..config()
        };
        let tracker = Tracker::connect(fake.clone(), config).await.unwrap();
        let failed = tracker.add_new_issues(later()).await.unwrap();
        assert_eq!(failed.problems.len(), 2, "{:?}", failed.problems);
        assert!(failed.added.is_empty());
        assert_eq!(failed.after, Some(1));
        let retried = look(&fake, &seen, later()).await;
        assert_eq!(
            numbers(&retried),
            [(2, Some("Todo".into())), (3, Some("Todo".into()))]
        );
    }

    #[tokio::test]
    async fn an_issue_filed_between_linking_and_the_first_look_goes_on_the_board() {
        let fake = Fake::with(&[issue(1, true), issue(2, true)]);
        let mut tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        tracker.note_newest_issue().await;
        assert_eq!(tracker.config.new_issues.after, Some(2));
        fake.issues.lock().unwrap().insert(3, issue(3, true));
        let first = look(&fake, &tracker.config.new_issues, later()).await;
        assert_eq!(numbers(&first), [(3, Some("Todo".into()))]);
        assert_eq!(fake.status(2), None, "filed before the link");
        assert_eq!(first.after, Some(3));
    }

    #[tokio::test]
    async fn a_new_issue_whose_status_github_refused_gets_it_at_the_next_look() {
        let fake = Fake::with(&[
            issue(1, true),
            issue(2, true),
            FakeIssue {
                item: Some("PVTI3".into()),
                status: Some("👀 In review".into()),
                ..issue(3, true)
            },
            issue(4, true),
        ]);
        fake.refuse_statuses.lock().unwrap().push(2);
        let seen = NewIssues {
            after: Some(1),
            ..NewIssues::default()
        };
        let config = TrackerConfig {
            new_issues: seen,
            ..config()
        };
        let tracker = Tracker::connect(fake.clone(), config).await.unwrap();
        let first = tracker.add_new_issues(later()).await.unwrap();
        assert_eq!(first.problems.len(), 1, "{:?}", first.problems);
        assert!(first.problems[0].starts_with("#2's status: "));
        assert_eq!(numbers(&first), [(2, None), (4, Some("Todo".into()))]);
        assert_eq!(fake.status(2), None);
        // #2 is looked at again, and what was filed after it with it.
        assert_eq!(first.after, Some(1));

        fake.refuse_statuses.lock().unwrap().clear();
        let seen = NewIssues {
            after: first.after,
            ..NewIssues::default()
        };
        let next = look(&fake, &seen, later()).await;
        assert_eq!(numbers(&next), [(2, Some("Todo".into()))]);
        assert!(next.added[0].already);
        assert_eq!(fake.status(2).as_deref(), Some("Todo"));
        assert_eq!(fake.status(3).as_deref(), Some("👀 In review"));
        assert_eq!(fake.calls("addProjectV2ItemById").len(), 2);
        assert_eq!(next.after, Some(4));
    }

    #[tokio::test]
    async fn a_look_keeps_how_far_it_looked_in_the_link_with_what_else_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracker.json");
        config().save(&path).unwrap();
        let fake = Fake::with(&[issue(1, true), issue(2, true)]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        // Meanwhile a run left its issue open.
        let mut changed = config();
        changed.open_runs = vec![1];
        changed.save(&path).unwrap();
        let first = add_new_to(&path, &tracker, later()).await.unwrap();
        assert_eq!(first.after, Some(2));
        let saved = TrackerConfig::load(&path).unwrap().unwrap();
        assert_eq!(saved.new_issues.after, Some(2));
        assert_eq!(saved.open_runs, [1]);

        // The next look, from the saved link, adds what was filed since.
        fake.issues.lock().unwrap().insert(3, issue(3, true));
        let tracker = Tracker::connect(fake.clone(), saved).await.unwrap();
        let next = add_new_to(&path, &tracker, later()).await.unwrap();
        assert_eq!(numbers(&next), [(3, Some("Todo".into()))]);
        let saved = TrackerConfig::load(&path).unwrap().unwrap();
        assert_eq!(saved.new_issues.after, Some(3));
        assert_eq!(fake.status(2), None);

        // A link to another repository by then isn't changed.
        let other = TrackerConfig {
            repo: "acme/other".into(),
            ..config()
        };
        other.save(&path).unwrap();
        fake.issues.lock().unwrap().insert(4, issue(4, true));
        add_new_to(&path, &tracker, later()).await.unwrap();
        assert_eq!(TrackerConfig::load(&path).unwrap().unwrap(), other);
    }

    #[test]
    fn the_new_issue_filter_reads_all_off_or_a_label_and_is_saved_only_when_changed() {
        assert_eq!(NewIssueFilter::parse("all").unwrap(), NewIssueFilter::Every);
        assert_eq!(NewIssueFilter::parse(" OFF ").unwrap(), NewIssueFilter::Off);
        assert_eq!(
            NewIssueFilter::parse("label:ready to plan").unwrap(),
            NewIssueFilter::Label("ready to plan".into())
        );
        assert!(NewIssueFilter::parse("label:").is_err());
        assert!(NewIssueFilter::parse("some").is_err());
        let saved = serde_json::to_value(config()).unwrap();
        assert!(saved.get("new_issues").is_none(), "{saved}");
        let labeled = TrackerConfig {
            new_issues: NewIssues {
                add: NewIssueFilter::Label("bug".into()),
                after: Some(12),
            },
            ..config()
        };
        let saved = serde_json::to_value(&labeled).unwrap();
        assert_eq!(
            saved["new_issues"],
            json!({ "add": { "label": "bug" }, "after": 12 })
        );
        let read: TrackerConfig = serde_json::from_value(saved).unwrap();
        assert_eq!(read, labeled);
    }
}
