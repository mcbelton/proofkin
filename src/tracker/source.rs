//! Who wrote an issue, for a plan that starts without a person approving it.

use super::*;
use crate::pulls::reviews::Author;

const QUERY: &str = "query IssueSource($owner: String!, $name: String!, $number: Int!, $after: String) { repository(owner: $owner, name: $name) { issue(number: $number) { \
    title body lastEditedAt author { login __typename } editor { login __typename } \
    timelineItems(last: 1, itemTypes: [RENAMED_TITLE_EVENT]) { nodes { ... on RenamedTitleEvent { id actor { login __typename } } } } \
    comments(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { id body lastEditedAt author { login __typename } editor { login __typename } } } } } }";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Written {
    author: Option<Author>,
    editor: Option<Author>,
    last_edited_at: Option<String>,
}

/// An issue's title, body and comments: a digest of them with their edits, and who wrote them.
pub(crate) struct IssueSource {
    pub(crate) sha256: String,
    /// Each once, without the tracker's own account.
    pub(crate) authors: Vec<Author>,
    /// GitHub doesn't name someone who wrote part of it.
    pub(crate) unknown_author: bool,
}

impl IssueSource {
    fn add(&mut self, author: Option<Author>, own: &str) {
        match author {
            None => self.unknown_author = true,
            Some(author) if author.is_user(own) || self.authors.contains(&author) => {}
            Some(author) => self.authors.push(author),
        }
    }

    fn add_written(&mut self, text: &Value, own: &str) -> Result<()> {
        let written = Written::deserialize(text).context("reading who wrote the issue")?;
        self.add(written.author, own);
        if written.last_edited_at.is_some() {
            self.add(written.editor, own);
        }
        Ok(())
    }
}

impl Tracker {
    pub(crate) async fn issue_source(&self, number: u64) -> Result<IssueSource> {
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let mut source = IssueSource {
            sha256: String::new(),
            authors: Vec::new(),
            unknown_author: false,
        };
        let mut text = String::new();
        let mut after: Option<String> = None;
        loop {
            let data = self
                .api
                .graphql(
                    QUERY,
                    json!({ "owner": owner, "name": name, "number": number, "after": after }),
                )
                .await?
                .ok()?;
            let issue = data
                .pointer("/repository/issue")
                .filter(|issue| !issue.is_null())
                .with_context(|| format!("there is no issue #{number} in {}", self.config.repo))?;
            source.add_written(issue, &self.login)?;
            let renames = issue["timelineItems"]["nodes"]
                .as_array()
                .context("GitHub didn't return the issue's renames")?;
            for rename in renames {
                let actor = Option::<Author>::deserialize(&rename["actor"])
                    .context("reading who renamed the issue")?;
                source.add(actor, &self.login);
            }
            let comments = issue["comments"]["nodes"]
                .as_array()
                .context("GitHub didn't return the issue's comments")?;
            for comment in comments {
                source.add_written(comment, &self.login)?;
            }
            text += &json!([
                issue["title"],
                issue["body"],
                issue["lastEditedAt"],
                renames,
                comments
            ])
            .to_string();
            let page = &issue["comments"]["pageInfo"];
            if !page["hasNextPage"]
                .as_bool()
                .context("GitHub didn't say whether the issue has more comments")?
            {
                break;
            }
            let next = page["endCursor"].as_str().map(str::to_owned);
            if next.is_none() || next == after {
                bail!("GitHub repeated a page of the issue's comments");
            }
            after = next;
        }
        source.sha256 = crate::evidence::sha256_hex(text.as_bytes());
        Ok(source)
    }
}
