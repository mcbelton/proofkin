//! The merge queue's batch branches on GitHub (#1174): building them, what CI says about
//! them, and whether the repository's workflows run CI on them.

use super::*;

impl GithubCredentials {
    /// The commit at the head of `branch`.
    pub(crate) async fn branch_head(&self, slug: &str, branch: &str) -> Result<String> {
        if !safe_branch(branch) {
            bail!("unexpected branch name {branch:?}");
        }
        let endpoint = format!("repos/{slug}/git/ref/heads/{branch}");
        let answer = GhApi::new(self.clone())
            .rest("GET", &endpoint, None)
            .await?;
        answer["object"]["sha"]
            .as_str()
            .filter(|sha| full_commit_id(sha))
            .map(str::to_owned)
            .with_context(|| format!("GitHub didn't report the head commit of {branch}"))
    }

    /// Builds the batch branch `branch` (#1174): from `base` at `base_head`, with each of
    /// `heads` (pull request numbers and heads, in order) merged in with a merge commit, as
    /// GitHub merges a pull request. A branch of that name left from before goes first.
    pub(crate) async fn build_batch(
        &self,
        slug: &str,
        branch: &str,
        base_head: &str,
        heads: &[(u64, &str)],
    ) -> Result<BatchBuild> {
        if !branch.starts_with(crate::plan::merge_queue::BATCH_BRANCHES) || !safe_branch(branch) {
            bail!("unexpected batch branch name {branch:?}");
        }
        let api = GhApi::new(self.clone());
        self.delete_batch_branch(slug, branch).await?;
        let body = serde_json::json!({ "ref": format!("refs/heads/{branch}"), "sha": base_head });
        api.rest("POST", &format!("repos/{slug}/git/refs"), Some(&body))
            .await
            .context("creating the batch branch")?;
        for (index, (number, head)) in heads.iter().enumerate() {
            let body = serde_json::json!({
                "base": branch,
                "head": head,
                "commit_message": format!("Merge pull request #{number} into {branch}"),
            });
            // 201 with the merge commit, or 204 when the head is in the branch already.
            if let Err(error) = api
                .rest("POST", &format!("repos/{slug}/merges"), Some(&body))
                .await
            {
                if format!("{error:#}")
                    .to_ascii_lowercase()
                    .contains("conflict")
                {
                    return Ok(BatchBuild::Conflict(index));
                }
                return Err(error.context(format!("merging #{number} into the batch branch")));
            }
        }
        Ok(BatchBuild::Built(self.branch_head(slug, branch).await?))
    }

    /// Deletes batch branch `branch` on GitHub, if it is there.
    pub(crate) async fn delete_batch_branch(&self, slug: &str, branch: &str) -> Result<()> {
        if !branch.starts_with(crate::plan::merge_queue::BATCH_BRANCHES) || !safe_branch(branch) {
            bail!("unexpected batch branch name {branch:?}");
        }
        let endpoint = format!("repos/{slug}/git/refs/heads/{branch}");
        match GhApi::new(self.clone())
            .rest("DELETE", &endpoint, None)
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                let said = format!("{error:#}").to_ascii_lowercase();
                if said.contains("reference does not exist") || said.contains("not found") {
                    Ok(())
                } else {
                    Err(error)
                }
            }
        }
    }

    /// What CI says about commit `oid` (a batch branch's head, #1174).
    pub(crate) async fn commit_checks(&self, slug: &str, oid: &str) -> Result<ChecksVerdict> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let reply = GhApi::new(self.clone())
            .graphql(
                "query BatchChecks($owner: String!, $name: String!, $oid: GitObjectID!) {
                    repository(owner: $owner, name: $name) { object(oid: $oid) { ... on Commit {
                        statusCheckRollup { state contexts(first: 100) { nodes {
                            ... on CheckRun { name conclusion }
                            ... on StatusContext { context state }
                        } } }
                    } } }
                }",
                serde_json::json!({ "owner": owner, "name": name, "oid": oid }),
            )
            .await?;
        let data = reviews::confirmed(reply)?;
        let rollup = &data["repository"]["object"]["statusCheckRollup"];
        Ok(match rollup["state"].as_str() {
            None => ChecksVerdict::NotStarted,
            Some("SUCCESS") => ChecksVerdict::Passed,
            Some("FAILURE" | "ERROR") => {
                let failed = rollup["contexts"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|node| {
                        matches!(
                            node["conclusion"].as_str().or(node["state"].as_str()),
                            Some(
                                "FAILURE"
                                    | "ERROR"
                                    | "CANCELLED"
                                    | "TIMED_OUT"
                                    | "ACTION_REQUIRED"
                                    | "STARTUP_FAILURE"
                            )
                        )
                    })
                    .and_then(|node| node["name"].as_str().or(node["context"].as_str()));
                ChecksVerdict::Failed(failed.unwrap_or("a check").to_owned())
            }
            Some(_) => ChecksVerdict::Pending,
        })
    }

    /// The paths of the repository's GitHub Actions workflows on its default branch
    /// (`.github/workflows/*.yml` and `*.yaml`); `None` when it has no workflows folder.
    async fn workflow_listing(&self, slug: &str) -> Result<Option<Vec<String>>> {
        let api = GhApi::new(self.clone());
        let listing = match api
            .rest(
                "GET",
                &format!("repos/{slug}/contents/{WORKFLOWS_DIR}"),
                None,
            )
            .await
        {
            Ok(listing) => listing,
            Err(error)
                if format!("{error:#}")
                    .to_ascii_lowercase()
                    .contains("not found") =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.context("listing the repository's workflows")),
        };
        let mut paths = Vec::new();
        for file in listing.as_array().into_iter().flatten() {
            let (Some(path), Some(name)) = (file["path"].as_str(), file["name"].as_str()) else {
                continue;
            };
            if file["type"].as_str() == Some("file")
                && (name.ends_with(".yml") || name.ends_with(".yaml"))
            {
                paths.push(path.to_owned());
            }
        }
        Ok(Some(paths))
    }

    /// The paths of the repository's GitHub Actions workflows on its default branch: none
    /// when it has no CI workflow (#1153).
    pub(crate) async fn workflow_files(&self, slug: &str) -> Result<Vec<String>> {
        Ok(self.workflow_listing(slug).await?.unwrap_or_default())
    }

    /// The repository's GitHub Actions workflows on its default branch, each path with its
    /// YAML; `None` when it has no workflows folder.
    pub(super) async fn workflow_texts(&self, slug: &str) -> Result<Option<Vec<(String, String)>>> {
        let Some(paths) = self.workflow_listing(slug).await? else {
            return Ok(None);
        };
        let api = GhApi::new(self.clone());
        let mut workflows = Vec::new();
        for path in paths {
            let answer = api
                .rest("GET", &format!("repos/{slug}/contents/{path}"), None)
                .await
                .with_context(|| format!("reading {path}"))?;
            let encoded: String = answer["content"]
                .as_str()
                .unwrap_or_default()
                .split_whitespace()
                .collect();
            let text = data_encoding::BASE64
                .decode(encoded.as_bytes())
                .with_context(|| format!("decoding {path}"))?;
            workflows.push((path, String::from_utf8_lossy(&text).into_owned()));
        }
        Ok(Some(workflows))
    }

    /// Why CI doesn't run on the repository's batch branches (`proofkin/queue/**`, #1174),
    /// and what to add, as its GitHub Actions workflows on the default branch say; `None`
    /// when a workflow runs on pushes to them.
    pub(crate) async fn batch_trigger_missing(&self, slug: &str) -> Result<Option<String>> {
        let Some(workflows) = self.workflow_texts(slug).await? else {
            return Ok(Some(format!(
                "the repository has no GitHub Actions workflows in {WORKFLOWS_DIR} to run CI on \
                 batch branches"
            )));
        };
        Ok(batch_trigger_missing(&workflows))
    }
}

/// What building a batch branch did (see [`GithubCredentials::build_batch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BatchBuild {
    /// The branch's head.
    Built(String),
    /// The pull request at this index conflicts with the base and those merged in before it.
    Conflict(usize),
}

/// A batch branch, to read workflow push filters for (see [`batch_trigger_missing`]).
const BATCH_BRANCH_SAMPLE: &str = "proofkin/queue/1";

/// Why none of the GitHub Actions `workflows` (paths and YAML) runs on pushes to batch
/// branches (`proofkin/queue/**`), and what to add; `None` when one does. It reads each
/// workflow's `on:` as workflows are usually written: a `push` trigger without branch
/// filters, or with `branches` or `branches-ignore` filters (`*`, `**` and `!` as GitHub
/// reads them) that let a batch branch through.
pub(crate) fn batch_trigger_missing(workflows: &[(String, String)]) -> Option<String> {
    const PATTERN: &str = "proofkin/queue/**";
    let mut filtered = None;
    for (path, text) in workflows {
        match push_runs_on(text, BATCH_BRANCH_SAMPLE) {
            Some(true) => return None,
            Some(false) => {
                filtered.get_or_insert(path);
            }
            None => {}
        }
    }
    let ci = workflows
        .iter()
        .find(|(_, text)| text.contains("pull_request"))
        .or(workflows.first());
    Some(match (filtered, ci) {
        (Some(path), _) => format!(
            "CI doesn't run on batch branches: add '{PATTERN}' to the push branches of {path}"
        ),
        (None, Some((path, _))) => format!(
            "CI doesn't run on batch branches: add a push trigger for them to {path} (on: push: \
             branches: ['{PATTERN}'])"
        ),
        (None, None) => {
            "the repository has no GitHub Actions workflows to run CI on batch branches".to_owned()
        }
    })
}

/// Whether a push to `branch` runs the workflow `text`: `None` when it has no push trigger.
fn push_runs_on(text: &str, branch: &str) -> Option<bool> {
    let lines = yaml_lines(text);
    let start = yaml_on(&lines)?;
    let (_, value) = yaml_key(lines[start].1)?;
    if value.starts_with('{') {
        return value.contains("push").then_some(true);
    }
    if !value.is_empty() {
        return yaml_items(value).contains(&"push").then_some(true);
    }
    let events = yaml_children(&lines, start);
    let level = events.first()?.0;
    if events[0].1.starts_with('-') {
        let mut items = events.iter().filter_map(|(_, line)| line.strip_prefix('-'));
        return items
            .any(|item| yaml_unquote(item.trim()) == "push")
            .then_some(true);
    }
    let push = events.iter().position(|(indent, line)| {
        *indent == level && yaml_key(line).is_some_and(|(key, _)| key == "push")
    })?;
    let (_, value) = yaml_key(events[push].1)?;
    if !value.is_empty() && !matches!(value, "~" | "null" | "{}") {
        return Some(true);
    }
    let filters = yaml_children(events, push);
    let list = |name| yaml_list(filters, name);
    Some(match (list("branches"), list("branches-ignore")) {
        (Some(patterns), _) => {
            let mut runs = false;
            for pattern in patterns {
                match pattern.strip_prefix('!') {
                    Some(negated) if branch_filter_matches(negated, branch) => runs = false,
                    None if branch_filter_matches(pattern, branch) => runs = true,
                    _ => {}
                }
            }
            runs
        }
        (None, Some(ignored)) => !ignored.iter().any(|p| branch_filter_matches(p, branch)),
        // Only tag filters: pushes to branches don't run it.
        (None, None) => list("tags").is_none() && list("tags-ignore").is_none(),
    })
}

/// Whether a workflow's branch filter `pattern` matches `branch`: `*` matches anything but
/// `/`, `**` anything, and `?`, `+` and `[...]` work as in a regular expression.
fn branch_filter_matches(pattern: &str, branch: &str) -> bool {
    let mut expression = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                expression.push_str(".*");
            }
            '*' => expression.push_str("[^/]*"),
            '?' | '+' | '[' | ']' | '-' => expression.push(c),
            c => expression.push_str(&regex::escape(&c.to_string())),
        }
    }
    expression.push('$');
    regex::Regex::new(&expression).is_ok_and(|re| re.is_match(branch))
}

/// The lines of workflow `text` that hold something, each without its comment, with its indent
/// and trimmed.
pub(super) fn yaml_lines(text: &str) -> Vec<(usize, &str)> {
    text.lines()
        .map(yaml_without_comment)
        .filter(|line| !line.trim().is_empty())
        .map(|line| (line.len() - line.trim_start().len(), line.trim()))
        .collect()
}

/// Where a workflow's `lines` (see [`yaml_lines`]) have its top-level `on:`, which YAML 1.1
/// readers take a bare `on` of for `true`.
pub(super) fn yaml_on(lines: &[(usize, &str)]) -> Option<usize> {
    lines.iter().position(|(indent, line)| {
        *indent == 0 && yaml_key(line).is_some_and(|(key, _)| matches!(key, "on" | "true"))
    })
}

/// A YAML line without its comment.
fn yaml_without_comment(line: &str) -> &str {
    let mut quote = None;
    let mut after_space = true;
    for (at, c) in line.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '#') if after_space => return line[..at].trim_end(),
            _ => {}
        }
        after_space = c.is_whitespace();
    }
    line.trim_end()
}

/// A YAML mapping line's key and inline value: `push:` gives `("push", "")`.
pub(super) fn yaml_key(line: &str) -> Option<(&str, &str)> {
    if line.starts_with('-') {
        return None;
    }
    let (key, value) = line.split_once(':')?;
    if !(value.is_empty() || value.starts_with(' ')) {
        return None;
    }
    Some((yaml_unquote(key.trim()), value.trim()))
}

pub(super) fn yaml_unquote(text: &str) -> &str {
    text.strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
        .or_else(|| text.strip_prefix('"').and_then(|t| t.strip_suffix('"')))
        .unwrap_or(text)
}

/// The items of a flow sequence (`[push, 'pull_request']`), or a single scalar.
fn yaml_items(value: &str) -> Vec<&str> {
    match value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        Some(inner) => inner
            .split(',')
            .map(|item| yaml_unquote(item.trim()))
            .filter(|item| !item.is_empty())
            .collect(),
        None => vec![yaml_unquote(value)],
    }
}

/// The items of the list `name` among a mapping's `lines`, inline or one per line.
pub(super) fn yaml_list<'a>(lines: &[(usize, &'a str)], name: &str) -> Option<Vec<&'a str>> {
    let level = lines.first()?.0;
    let at = lines.iter().position(|(indent, line)| {
        *indent == level && yaml_key(line).is_some_and(|(key, _)| key == name)
    })?;
    let (_, value) = yaml_key(lines[at].1)?;
    if !value.is_empty() {
        return Some(yaml_items(value));
    }
    let items = yaml_children(lines, at)
        .iter()
        .filter_map(|(_, line)| line.strip_prefix('-'))
        .map(|item| yaml_unquote(item.trim()))
        .collect();
    Some(items)
}

/// The lines under `lines[at]`: indented deeper, or list items at its indent.
pub(super) fn yaml_children<'a, 'b>(
    lines: &'b [(usize, &'a str)],
    at: usize,
) -> &'b [(usize, &'a str)] {
    let indent = lines[at].0;
    let rest = &lines[at + 1..];
    let end = rest
        .iter()
        .position(|(i, line)| *i < indent || (*i == indent && !line.starts_with('-')))
        .unwrap_or(rest.len());
    &rest[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_on_batch_branches_is_read_from_the_workflows_push_filters() {
        const CI: &str = ".github/workflows/ci.yml";
        let ci = |on: &str| vec![(CI.to_owned(), format!("name: CI\n{on}"))];
        let covered = [
            "on: push",
            "on: [push, pull_request]",
            "'on':\n  push:\n  pull_request:",
            "on:\n- pull_request\n- push",
            "true:\n  push: {}",
            "on:\n  push:\n    branches: [main, 'proofkin/queue/**']",
            "on:\n  push:\n    branches:\n    - main\n    - proofkin/queue/*  # batches",
            "on:\n  push:\n    branches:\n      - 'proofkin/**'\n      - '!proofkin/old/**'",
            "on:\n  push:\n    branches-ignore: [main]\n    paths: ['src/**']",
        ];
        for on in covered {
            assert_eq!(batch_trigger_missing(&ci(on)), None, "{on}");
        }
        let filtered = "CI doesn't run on batch branches: add 'proofkin/queue/**' to the push \
                        branches of .github/workflows/ci.yml";
        let no_push = "CI doesn't run on batch branches: add a push trigger for them to \
                       .github/workflows/ci.yml (on: push: branches: ['proofkin/queue/**'])";
        let missing = [
            (
                "on:\n  push:\n    branches: [main]\n  pull_request:",
                filtered,
            ),
            (
                "on:\n  push:\n    branches: ['**', '!proofkin/queue/*']",
                filtered,
            ),
            (
                "on:\n  push:\n    branches-ignore: ['proofkin/**']",
                filtered,
            ),
            ("on:\n  push:\n    tags: ['v*']", filtered),
            (
                "on:\n  pull_request:\n    branches: [main]  # push: not here",
                no_push,
            ),
            ("on: [pull_request, workflow_dispatch]", no_push),
        ];
        for (on, why) in missing {
            assert_eq!(batch_trigger_missing(&ci(on)).as_deref(), Some(why), "{on}");
        }
        // Any one workflow that runs on them is enough.
        let mut both = ci("on: pull_request");
        both.push((
            ".github/workflows/queue.yml".into(),
            "on:\n  push:\n".into(),
        ));
        assert_eq!(batch_trigger_missing(&both), None);
        assert_eq!(
            batch_trigger_missing(&[]).as_deref(),
            Some("the repository has no GitHub Actions workflows to run CI on batch branches")
        );
    }
}
