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
    /// GitHub merges a pull request. A branch of that name left from before goes first. Each
    /// write asks `may_write` first.
    pub(crate) async fn build_batch(
        &self,
        slug: &str,
        branch: &str,
        base_head: &str,
        heads: &[(u64, &str)],
        may_write: &crate::pulls::MayWrite<'_>,
    ) -> Result<BatchBuild> {
        if !branch.starts_with(crate::plan::merge_queue::BATCH_BRANCHES) || !safe_branch(branch) {
            bail!("unexpected batch branch name {branch:?}");
        }
        let api = GhApi::new(self.clone());
        may_write()?;
        self.delete_batch_branch(slug, branch).await?;
        may_write()?;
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
            may_write()?;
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

    /// The workflows in this repository's `.github/workflows`, each path with its YAML.
    fn own_workflows() -> Vec<(String, String)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(WORKFLOWS_DIR);
        let mut workflows: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".yml") || name.ends_with(".yaml"))
            .map(|name| {
                let text = std::fs::read_to_string(dir.join(&name)).unwrap();
                (format!("{WORKFLOWS_DIR}/{name}"), text)
            })
            .collect();
        workflows.sort();
        workflows
    }

    /// The YAML of this repository's workflow `name`.
    fn own_workflow(name: &str) -> String {
        let path = format!("{WORKFLOWS_DIR}/{name}");
        let found = own_workflows().into_iter().find(|(p, _)| *p == path);
        found.unwrap_or_else(|| panic!("no {path}")).1
    }

    /// Where key `name` is among a mapping's `lines`, at the level of the first.
    fn key_at(lines: &[(usize, &str)], name: &str) -> Option<usize> {
        lines.iter().position(|(indent, line)| {
            *indent == lines[0].0 && yaml_key(line).is_some_and(|(key, _)| key == name)
        })
    }

    /// The value of key `name` among a mapping's `lines`, inline or folded as GitHub reads it.
    fn key_value(lines: &[(usize, &str)], name: &str) -> Option<String> {
        let at = key_at(lines, name)?;
        let (_, value) = yaml_key(lines[at].1)?;
        Some(if value.starts_with('>') || value.starts_with('|') {
            let folded: Vec<&str> = yaml_children(lines, at).iter().map(|(_, l)| *l).collect();
            folded.join(" ")
        } else {
            value.to_owned()
        })
    }

    /// The lines of job `job` among a workflow's `lines`.
    fn job_body<'a, 'b>(lines: &'b [(usize, &'a str)], job: &str) -> &'b [(usize, &'a str)] {
        let jobs = lines
            .iter()
            .position(|(indent, line)| *indent == 0 && *line == "jobs:")
            .expect("a jobs section");
        let jobs = yaml_children(lines, jobs);
        let at = key_at(jobs, job).unwrap_or_else(|| panic!("no job {job}"));
        yaml_children(jobs, at)
    }

    /// The expression of job `job`'s `if:` in workflow `text`, inline or folded.
    fn job_if(text: &str, job: &str) -> String {
        let lines = yaml_lines(text);
        let expression =
            key_value(job_body(&lines, job), "if").unwrap_or_else(|| panic!("no if: in job {job}"));
        unwrap_expression(&expression).to_owned()
    }

    /// The `concurrency` group (a template) and `cancel-in-progress` expression of workflow
    /// `text`, or of its job `job`.
    fn concurrency(text: &str, job: Option<&str>) -> (String, String) {
        let lines = yaml_lines(text);
        let scope = match job {
            Some(job) => job_body(&lines, job),
            None => &lines,
        };
        let at = key_at(scope, "concurrency").unwrap_or_else(|| panic!("no concurrency"));
        let block = yaml_children(scope, at);
        let group = key_value(block, "group").expect("a concurrency group");
        let cancel = key_value(block, "cancel-in-progress").expect("cancel-in-progress");
        (group, unwrap_expression(&cancel).to_owned())
    }

    fn unwrap_expression(text: &str) -> &str {
        text.trim()
            .strip_prefix("${{")
            .and_then(|t| t.strip_suffix("}}"))
            .map_or(text.trim(), str::trim)
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Value {
        Null,
        Bool(bool),
        Text(String),
        List(Vec<Value>),
    }

    impl Value {
        fn truthy(&self) -> bool {
            match self {
                Value::Null => false,
                Value::Bool(b) => *b,
                Value::Text(t) => !t.is_empty(),
                Value::List(_) => true,
            }
        }
    }

    impl std::fmt::Display for Value {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Value::Null => Ok(()),
                Value::Bool(b) => write!(f, "{b}"),
                Value::Text(t) => f.write_str(t),
                Value::List(_) => f.write_str("Array"),
            }
        }
    }

    #[derive(Debug, PartialEq)]
    enum Token {
        Open,
        Close,
        Comma,
        Not,
        And,
        Or,
        Eq,
        Ne,
        Text(String),
        Name(String),
        Call(String),
    }

    /// Evaluates a GitHub Actions expression of `!`, `&&`, `||`, `==`, `!=`, parentheses,
    /// quoted strings, context names (`needs.*.result` too), calls without arguments
    /// (`failure()`), `startsWith(a, b)` and `contains(list, item)`, as GitHub would with
    /// `values`: `&&` and `||` give one of their operands. A name or call not in `values` fails
    /// the test.
    fn value_of(expression: &str, values: &std::collections::HashMap<String, Value>) -> Value {
        let mut tokens = Vec::new();
        let mut chars = expression.chars().peekable();
        while let Some(c) = chars.next() {
            tokens.push(match c {
                c if c.is_whitespace() => continue,
                '(' => Token::Open,
                ')' => Token::Close,
                ',' => Token::Comma,
                '!' if chars.next_if_eq(&'=').is_some() => Token::Ne,
                '!' => Token::Not,
                '=' if chars.next_if_eq(&'=').is_some() => Token::Eq,
                '&' if chars.next_if_eq(&'&').is_some() => Token::And,
                '|' if chars.next_if_eq(&'|').is_some() => Token::Or,
                '\'' => Token::Text(chars.by_ref().take_while(|&c| c != '\'').collect()),
                c if c.is_ascii_alphanumeric() || c == '_' => {
                    let mut name = c.to_string();
                    while let Some(c) =
                        chars.next_if(|c| c.is_ascii_alphanumeric() || "_-.*".contains(*c))
                    {
                        name.push(c);
                    }
                    if chars.next_if_eq(&'(').is_none() {
                        Token::Name(name)
                    } else if chars.next_if_eq(&')').is_some() {
                        name.push_str("()");
                        Token::Name(name)
                    } else {
                        Token::Call(name)
                    }
                }
                c => panic!("unexpected {c:?} in {expression}"),
            });
        }
        struct Parser<'a> {
            tokens: Vec<Token>,
            at: usize,
            values: &'a std::collections::HashMap<String, Value>,
        }
        impl Parser<'_> {
            fn eat(&mut self, token: &Token) -> bool {
                let found = self.tokens.get(self.at) == Some(token);
                self.at += usize::from(found);
                found
            }
            fn or(&mut self) -> Value {
                let mut value = self.and();
                while self.eat(&Token::Or) {
                    let right = self.and();
                    if !value.truthy() {
                        value = right;
                    }
                }
                value
            }
            fn and(&mut self) -> Value {
                let mut value = self.not();
                while self.eat(&Token::And) {
                    let right = self.not();
                    if value.truthy() {
                        value = right;
                    }
                }
                value
            }
            fn not(&mut self) -> Value {
                if self.eat(&Token::Not) {
                    return Value::Bool(!self.not().truthy());
                }
                let left = self.primary();
                if self.eat(&Token::Eq) {
                    return Value::Bool(left == self.primary());
                }
                if self.eat(&Token::Ne) {
                    return Value::Bool(left != self.primary());
                }
                left
            }
            fn primary(&mut self) -> Value {
                let token = self.tokens.get(self.at).expect("an operand");
                self.at += 1;
                match token {
                    Token::Open => {
                        let value = self.or();
                        assert!(self.eat(&Token::Close), "a closing parenthesis");
                        value
                    }
                    Token::Text(text) => Value::Text(text.clone()),
                    Token::Call(name) => {
                        let name = name.clone();
                        let mut args = vec![self.or()];
                        while self.eat(&Token::Comma) {
                            args.push(self.or());
                        }
                        assert!(self.eat(&Token::Close), "the end of {name}(...)");
                        match (name.as_str(), args.as_slice()) {
                            ("startsWith", [text, start]) => Value::Bool(
                                text.to_string()
                                    .to_lowercase()
                                    .starts_with(&start.to_string().to_lowercase()),
                            ),
                            ("contains", [Value::List(items), item]) => {
                                Value::Bool(items.iter().any(|each| {
                                    each.to_string().eq_ignore_ascii_case(&item.to_string())
                                }))
                            }
                            _ => panic!("unexpected call {name}{args:?}"),
                        }
                    }
                    Token::Name(name) => self
                        .values
                        .get(name.as_str())
                        .unwrap_or_else(|| panic!("no value for {name}"))
                        .clone(),
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        let mut parser = Parser {
            tokens,
            at: 0,
            values,
        };
        let value = parser.or();
        assert_eq!(parser.at, parser.tokens.len(), "all of {expression}");
        value
    }

    /// Whether `expression` (see [`value_of`]) is true with `values`.
    fn evaluate(expression: &str, values: &std::collections::HashMap<String, Value>) -> bool {
        value_of(expression, values).truthy()
    }

    /// `template` with each `${{ expression }}` in it replaced by its value with `values`.
    fn render(template: &str, values: &std::collections::HashMap<String, Value>) -> String {
        let mut rendered = String::new();
        let mut rest = template;
        while let Some(start) = rest.find("${{") {
            rendered.push_str(&rest[..start]);
            let end = start + rest[start..].find("}}").expect("the end of an expression");
            rendered.push_str(&value_of(&rest[start + 3..end], values).to_string());
            rest = &rest[end + 2..];
        }
        rendered.push_str(rest);
        rendered
    }

    /// What a run's expressions see: an `event` on `git_ref`, after its jobs ended with
    /// `outcome` (`success`, `failure`, or `cancelled` as GitHub ends a job at its time limit,
    /// with the run not cancelled), and `changes` (which runs only on pull requests) ended with
    /// `changes` and said `image`, and that the version isn't all that changed.
    fn run_values(
        event: &str,
        git_ref: &str,
        outcome: &str,
        changes: &str,
        image: &str,
    ) -> std::collections::HashMap<String, Value> {
        let text = |t: &str| Value::Text(t.to_owned());
        let mut values: std::collections::HashMap<String, Value> = [
            ("github.event_name", text(event)),
            ("github.ref", text(git_ref)),
            ("success()", Value::Bool(outcome == "success")),
            ("failure()", Value::Bool(outcome == "failure")),
            ("cancelled()", Value::Bool(false)),
            ("always()", Value::Bool(true)),
            ("needs.changes.result", text(changes)),
            ("needs.changes.outputs.image", text(image)),
            ("needs.changes.outputs.version-bump", text("")),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
        for job in ["test", "image", "ux", "test-windows"] {
            values.insert(format!("needs.{job}.result"), text(outcome));
        }
        values.insert(
            "needs.*.result".to_owned(),
            Value::List(vec![text(outcome)]),
        );
        values
    }

    #[test]
    fn this_repositorys_ci_runs_on_batch_branches_and_acts_for_main_only_on_main() {
        let workflows = own_workflows();
        assert_eq!(batch_trigger_missing(&workflows), None);
        let text = |name: &str| {
            let path = format!("{WORKFLOWS_DIR}/{name}");
            let found = workflows.iter().find(|(p, _)| *p == path);
            found.unwrap_or_else(|| panic!("no {path}")).1.clone()
        };
        let batch = "refs/heads/proofkin/queue/1";
        let main = "refs/heads/main";
        for name in ["ci.yml", "windows.yml", "ux.yml"] {
            let workflow = text(name);
            for branch in ["main", "proofkin/queue/1", "proofkin/queue/12"] {
                assert_eq!(
                    push_runs_on(&workflow, branch),
                    Some(true),
                    "{name} {branch}"
                );
            }
            // The failure issue's jobs act only for main, whatever the batch's jobs did.
            let mut jobs = vec!["report-failure", "close-failure-issue"];
            if name == "ci.yml" {
                jobs.push("image");
            }
            for job in jobs {
                let condition = job_if(&workflow, job);
                for outcome in ["success", "failure", "cancelled"] {
                    let on_batch = run_values("push", batch, outcome, "skipped", "");
                    assert!(
                        !evaluate(&condition, &on_batch),
                        "{name} {job} runs on a batch push ({outcome}): {condition}"
                    );
                    let on_main = run_values("push", main, outcome, "skipped", "");
                    // A job cancelled at its time limit is looked into too (#3120).
                    let expected = match job {
                        "report-failure" => outcome != "success",
                        "close-failure-issue" => outcome == "success",
                        _ => true,
                    };
                    assert_eq!(
                        evaluate(&condition, &on_main),
                        expected,
                        "{name} {job} on main ({outcome}): {condition}"
                    );
                }
            }
            // The build caches are saved from main only.
            let saves: Vec<&str> = yaml_lines(&workflow)
                .into_iter()
                .filter_map(|(_, line)| yaml_key(line).filter(|(key, _)| *key == "save-if"))
                .map(|(_, value)| unwrap_expression(value))
                .collect();
            assert!(!saves.is_empty(), "{name} saves a cache");
            for save in saves {
                let on = |git_ref| run_values("push", git_ref, "success", "skipped", "");
                assert!(
                    !evaluate(save, &on(batch)),
                    "{name} saves on a batch: {save}"
                );
                assert!(evaluate(save, &on(main)), "{name} saves on main: {save}");
            }
        }
        // Pull requests still build the image when they change what it's built from.
        let image = job_if(&text("ci.yml"), "image");
        let pull = |result, changed| {
            let values = run_values(
                "pull_request",
                "refs/pull/7/merge",
                "success",
                result,
                changed,
            );
            evaluate(&image, &values)
        };
        assert!(pull("success", "true"));
        assert!(!pull("success", "false"));
        assert!(pull("failure", ""));
    }

    /// What a run's concurrency group and cancel-in-progress see: an `event` on `git_ref` at
    /// commit `sha`, for pull request `pull` if any.
    fn concurrency_values(
        event: &str,
        git_ref: &str,
        sha: &str,
        pull: Option<&str>,
    ) -> std::collections::HashMap<String, Value> {
        let text = |t: &str| Value::Text(t.to_owned());
        let mut values = run_values(event, git_ref, "success", "skipped", "");
        let name = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        for (key, value) in [
            ("github.sha", text(sha)),
            ("github.ref_name", text(name)),
            ("github.run_id", text(&format!("run-{sha}"))),
            ("github.event.label.name", Value::Null),
            (
                "github.event.action",
                pull.map_or(Value::Null, |_| text("synchronize")),
            ),
            (
                "github.event.pull_request.number",
                pull.map_or(Value::Null, text),
            ),
            ("matrix.part", text("1")),
        ] {
            values.insert(key.to_owned(), value);
        }
        values
    }

    /// Issue #2780: the boss builds a batch branch with a push for its start and one for each
    /// pull request it merges in, so each push to it cancels the run for the one before, and
    /// CI, Windows and UX finish once, on the batch's head. Main's runs share no group with a
    /// batch's, though a batch starts at main's head, and each commit on main finishes; a
    /// pull request's push still cancels only its own run on the commit before.
    #[test]
    fn a_push_to_a_batch_branch_cancels_the_run_for_the_one_before_and_main_keeps_every_run() {
        let batch = "refs/heads/proofkin/queue/1";
        let main = "refs/heads/main";
        let windows_jobs = [
            "fmt-clippy",
            "test-windows-times",
            "test-windows-build",
            "test-windows-part",
            "wait-for-test-windows",
            "test-windows",
        ];
        let mut scopes: Vec<(&str, Option<&str>)> = vec![("ci.yml", None), ("ux.yml", None)];
        scopes.extend(windows_jobs.map(|job| ("windows.yml", Some(job))));
        for (name, job) in scopes {
            let (group, cancel) = concurrency(&own_workflow(name), job);
            let what = format!("{name} {job:?}: {group} / {cancel}");
            let run = |event, git_ref, sha, pull| {
                let values = concurrency_values(event, git_ref, sha, pull);
                (render(&group, &values), evaluate(&cancel, &values))
            };
            let push = |git_ref, sha| run("push", git_ref, sha, None);

            let start = push(batch, "a1");
            let merged = push(batch, "b2");
            assert_eq!(start.0, merged.0, "{what}");
            assert!(merged.1, "{what}");
            assert_ne!(
                push("refs/heads/proofkin/queue/2", "b2").0,
                merged.0,
                "{what}"
            );

            let on_main = push(main, "a1");
            let next_on_main = push(main, "b2");
            assert_ne!(on_main.0, start.0, "{what}");
            assert_ne!(on_main.0, next_on_main.0, "{what}");
            assert!(!next_on_main.1, "{what}");

            let pull = |number, sha| run("pull_request", "refs/pull/7/merge", sha, Some(number));
            let (first, next) = (pull("7", "c3"), pull("7", "d4"));
            assert_eq!(first.0, next.0, "{what}");
            assert!(next.1, "{what}");
            assert_ne!(pull("8", "d4").0, next.0, "{what}");
            assert_ne!(next.0, merged.0, "{what}");
        }
    }
}
