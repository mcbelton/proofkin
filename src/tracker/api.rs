//! GitHub's GraphQL API as tracking uses it, through the GitHub CLI (`gh api`), and the REST
//! calls made with the same account.

use super::*;
use crate::github::{RAW_API, secondary_rate_limit};
use crate::repo_account::Cli;

/// GitHub's GraphQL API (the GitHub CLI; a fake in tests).
#[async_trait]
pub trait Api: Send + Sync {
    /// The response's `data` and `errors` (GraphQL answers what it can: both may come).
    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply>;

    /// What spaces the requests that create content with the account it calls GitHub with,
    /// shared by every tracker with that account (see [`Pacer`]); none: they aren't spaced.
    fn pacer(&self) -> Option<Arc<Pacer>> {
        None
    }

    /// The issues the runs tracked through it work on now (see [`super::Working`]): those of
    /// every run in this process.
    fn working(&self) -> &WorkingIssues {
        &super::WORKING
    }

    /// The account it calls GitHub with, to ask once for what several trackers of one account
    /// need; none: it isn't known to be the account of any other API.
    fn account(&self) -> Option<&GithubCredentials> {
        None
    }

    /// The API with the account the issues of `repo`, another repository on the same host, are
    /// reached with, when that is another account than this one's. An error when none is
    /// connected to it: this one's account never stands in for it.
    async fn of_repo(&self, _repo: &str) -> Result<Option<Arc<dyn Api>>> {
        Ok(None)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub data: Value,
    pub errors: Vec<GqlError>,
    /// How long GitHub asked to wait before the next request (its `Retry-After`), when it
    /// said.
    pub retry_after: Option<Duration>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GqlError {
    #[serde(default)]
    pub message: String,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub path: Vec<Value>,
}

/// GitHub refused a request, or a field of one, for one of its secondary rate limits: what
/// it said, and how long it asked to wait before the next request (its `Retry-After`) when
/// it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimited {
    pub said: String,
    pub retry_after: Option<Duration>,
}

impl std::fmt::Display for RateLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let said = self.said.trim().trim_end_matches('.');
        write!(f, "{said} (a secondary rate limit")?;
        if let Some(wait) = self.retry_after {
            let wait = crate::pulls::duration_words(wait);
            write!(f, "; GitHub asked to wait {wait}")?;
        }
        f.write_str(")")
    }
}

impl std::error::Error for RateLimited {}

impl Reply {
    pub fn from_value(v: Value) -> Reply {
        let mut errors: Vec<GqlError> = v
            .get("errors")
            .cloned()
            .and_then(|e| serde_json::from_value(e).ok())
            .unwrap_or_default();
        // An enterprise policy's refusal (SAML single sign-on, an IP allow list, the
        // enterprise boundary) says what to do instead of GitHub's words (#1205).
        for error in &mut errors {
            error.message = crate::github_policy::in_words(&error.message);
        }
        // An HTTP error (bad credentials, rate limit) has a message instead.
        if errors.is_empty()
            && v.get("data").is_none()
            && let Some(message) = v.get("message").and_then(Value::as_str)
        {
            errors.push(GqlError {
                message: crate::github_policy::in_words(message),
                ..GqlError::default()
            });
        }
        Reply {
            data: v.get("data").cloned().unwrap_or(Value::Null),
            errors,
            retry_after: None,
        }
    }

    pub(super) fn ok(self) -> Result<Value> {
        match self.errors.first() {
            Some(e) => Err(anyhow!("{}", e.message)),
            None => Ok(self.data),
        }
    }

    /// Why GitHub answered no data for the field with alias `alias`: the secondary rate
    /// limit it refused the field for (see [`Reply::rate_limited`]), else the first error of
    /// the field, else the first error.
    pub(super) fn error_for(&self, alias: &str) -> String {
        if let Some(limited) = self.rate_limited(alias) {
            return limited.to_string();
        }
        self.errors
            .iter()
            .find(|e| e.names(alias))
            .or(self.errors.first())
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "GitHub didn't say why".to_owned())
    }

    /// Whether GitHub answered the field with alias `alias` with an error of its own (one whose
    /// path names it), rather than errors for the whole request or none.
    pub(super) fn own_error(&self, alias: &str) -> bool {
        self.errors.iter().any(|e| e.names(alias))
    }

    /// Whether GitHub says there is nothing the field with alias `alias` asks for, rather than
    /// failing to answer it, or not finding what holds it (its repository).
    pub(super) fn not_found(&self, alias: &str) -> bool {
        self.errors.iter().any(|e| {
            e.kind.as_deref() == Some("NOT_FOUND")
                && e.path.last().and_then(Value::as_str) == Some(alias)
        })
    }

    /// The secondary rate limit GitHub refused the field with alias `alias` for, and how
    /// long it asked to wait: the field's error says so, or it has no error and no data
    /// while another error (another field's, or the request's) says so. In a batch GitHub
    /// may leave the fields after one it refused as "submitted too quickly" without either.
    /// None when GitHub answered the field, or refused it for something else.
    pub(super) fn rate_limited(&self, alias: &str) -> Option<RateLimited> {
        let error = match self.errors.iter().find(|e| e.names(alias)) {
            Some(own) => own,
            None if self.data.get(alias).is_some_and(|data| !data.is_null()) => return None,
            None => self.errors.iter().find(|e| e.rate_limit())?,
        };
        error.rate_limit().then(|| RateLimited {
            said: error.message.clone(),
            retry_after: self.retry_after,
        })
    }

    pub(super) fn lacks_scope(&self) -> bool {
        self.errors.iter().any(|e| {
            e.kind.as_deref() == Some("INSUFFICIENT_SCOPES") || e.message.contains("scope")
        })
    }
}

impl GqlError {
    /// Whether it is an error of the field with alias `alias` (its path names it).
    fn names(&self, alias: &str) -> bool {
        self.path.iter().any(|p| p.as_str() == Some(alias))
    }

    /// Whether it says GitHub refused for one of its secondary rate limits.
    fn rate_limit(&self) -> bool {
        secondary_rate_limit(&self.message)
    }
}

/// [`Api`] through the GitHub CLI with an account's token.
pub struct GhApi {
    creds: GithubCredentials,
    /// The CLI to run instead of the one [`crate::github::gh_program`] finds.
    cli: Option<Cli>,
    /// The accounts of its host's other repositories (see [`Api::of_repo`]).
    others: Option<Box<OtherAccounts>>,
}

/// The accounts `profile` reaches repositories with, by repository in lowercase once asked
/// for: none for one reached with the account that asks.
struct OtherAccounts {
    profile: Profile,
    known: tokio::sync::Mutex<HashMap<String, Option<Arc<GhApi>>>>,
}

impl GhApi {
    pub fn new(creds: GithubCredentials) -> Self {
        Self {
            creds,
            cli: None,
            others: None,
        }
    }

    /// It, reaching the issues of other repositories on its host with the account `profile` has
    /// for each (see [`super::mapping::issues_credentials`]).
    pub(super) fn with_accounts_of(mut self, profile: &Profile) -> Self {
        self.others = Some(Box::new(OtherAccounts {
            profile: profile.clone(),
            known: tokio::sync::Mutex::default(),
        }));
        self
    }

    /// [`Self::new`] through `cli`, the GitHub CLI its token came from.
    pub(crate) fn with_cli(creds: GithubCredentials, cli: Cli) -> Self {
        Self {
            creds,
            cli: Some(cli),
            others: None,
        }
    }

    /// [`GithubCredentials::with_gh`] with this account's GitHub CLI.
    async fn with_gh<Fut>(
        &self,
        mut run: impl FnMut(tokio::process::Command) -> Fut,
    ) -> Result<std::process::Output>
    where
        Fut: Future<Output = Result<std::process::Output>>,
    {
        let command = |token: &str| {
            let Some(cli) = &self.cli else {
                return self.creds.gh_command(token);
            };
            let mut cmd = cli.command(&[]);
            cmd.env("GH_TOKEN", token)
                .env("GH_ENTERPRISE_TOKEN", token)
                .env("GH_HOST", &self.creds.host);
            cmd
        };
        self.creds
            .call(crate::github::token_refused, |token| run(command(&token)))
            .await
    }
}

#[async_trait]
impl Api for GhApi {
    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
        let mut attempt = 0;
        loop {
            match self.call(query, &variables).await {
                Err(e) => match retry_pause(query, &format!("{e:#}"), attempt) {
                    Some(pause) => {
                        attempt += 1;
                        tokio::time::sleep(pause).await;
                    }
                    None => return Err(e),
                },
                reply => return reply,
            }
        }
    }

    fn pacer(&self) -> Option<Arc<Pacer>> {
        Some(pace::for_account(&self.creds.host, &self.creds.user))
    }

    fn account(&self) -> Option<&GithubCredentials> {
        Some(&self.creds)
    }

    async fn of_repo(&self, repo: &str) -> Result<Option<Arc<dyn Api>>> {
        let Some(others) = &self.others else {
            return Ok(None);
        };
        let (profile, host) = (&others.profile, &self.creds.host);
        let mut known = others.known.lock().await;
        let key = repo.to_ascii_lowercase();
        if !known.contains_key(&key) {
            let cli = self.cli.clone().unwrap_or_else(Cli::gh);
            let creds = super::mapping::issues_credentials(profile, host, repo, &cli)
                .await
                .with_context(|| format!("reading the account of {host}/{repo}"))?;
            // A repository's own token names no account: two of them may be two accounts'.
            let same = creds.user.eq_ignore_ascii_case(&self.creds.user)
                && creds.token == self.creds.token;
            let api = (!same).then(|| {
                Arc::new(Self {
                    creds,
                    cli: self.cli.clone(),
                    others: None,
                })
            });
            known.insert(key.clone(), api);
        }
        Ok(known[&key].clone().map(|api| api as Arc<dyn Api>))
    }
}

/// How long to wait before asking GitHub `query` again after attempt `attempt` (0 for
/// the first) failed with `error`, or none to give up: a query is asked up to twice
/// more when GitHub answers with a server error (502, 503 or 504). A mutation never is,
/// as GitHub may have carried it out. A secondary rate limit is no server error: it fails
/// at once with [`RateLimited`], saying how long GitHub asked to wait.
fn retry_pause(query: &str, error: &str, attempt: u32) -> Option<Duration> {
    let transient = matches!(
        crate::github::Transient::of(error),
        Some(crate::github::Transient::Server(_))
    );
    (transient && attempt < 2 && !query.trim_start().starts_with("mutation"))
        .then(|| Duration::from_secs(u64::from(attempt) + 1))
}

/// How long GitHub asked to wait before the next request: the `Retry-After` header (in
/// seconds) of the answer `gh api --include` printed in `out`, if it has one.
fn retry_after_header(out: &[u8]) -> Option<Duration> {
    let text = String::from_utf8_lossy(out);
    let mut lines = text.lines();
    if !lines.next()?.starts_with("HTTP/") {
        return None;
    }
    lines
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.split_once(':'))
        // gh may color the header's name.
        .find(|(name, _)| name.to_ascii_lowercase().contains("retry-after"))
        .and_then(|(_, seconds)| seconds.trim().parse().ok())
        .map(Duration::from_secs)
}

/// GitHub's answer to a GraphQL request: the `body` the GitHub CLI printed, what it said on
/// `stderr`, and how long GitHub asked to wait before the next request (`retry_after`). A
/// request GitHub refused for a secondary rate limit, carrying out none of it (a 403 or 429
/// about one, or errors saying so and no data), fails with [`RateLimited`]. A reply with
/// data keeps the wait for the fields GitHub refused for one (see [`Reply::rate_limited`]).
fn graphql_reply(body: &[u8], stderr: &[u8], retry_after: Option<Duration>) -> Result<Reply> {
    let stderr = String::from_utf8_lossy(stderr);
    let stderr = stderr.trim();
    let limited = |said: &str| RateLimited {
        said: said.to_owned(),
        retry_after,
    };
    let Ok(answer) = serde_json::from_slice::<Value>(body) else {
        if secondary_rate_limit(stderr) {
            return Err(limited(stderr.trim_start_matches("gh: ")).into());
        }
        // An answer that isn't JSON (an empty one too), or the CLI failing to read JSON itself,
        // may read whole the next time (#3351).
        if crate::github::unparsable_json(stderr) {
            return Err(crate::github::unreadable(stderr));
        }
        if stderr.is_empty() {
            return Err(crate::github::unreadable(&String::from_utf8_lossy(body)));
        }
        bail!(
            "the GitHub CLI failed: {}",
            crate::github_policy::in_words(stderr)
        );
    };
    let reply = Reply {
        retry_after,
        ..Reply::from_value(answer)
    };
    if reply.data.is_null()
        && let Some(error) = reply.errors.iter().find(|e| e.rate_limit())
    {
        return Err(limited(&error.message).into());
    }
    Ok(reply)
}

impl GhApi {
    /// Posts a REST mutation with the same account as GraphQL and without retrying it.
    pub(crate) async fn post(&self, endpoint: &str, body: Value) -> Result<()> {
        let body = serde_json::to_vec(&body)?;
        let out = self
            .call_with_body(&["--method", "POST", endpoint], &body)
            .await?;
        if !out.status.success() {
            bail!(
                "the GitHub CLI failed: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        Ok(())
    }

    /// Calls REST `endpoint` with `method` (and a JSON `body`) with the same account as
    /// GraphQL and without retrying it, and returns GitHub's JSON answer (null when it has
    /// none). An HTTP error fails with GitHub's message.
    pub(crate) async fn rest(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let mut args = vec!["--method", method, endpoint];
        let out = match body {
            Some(body) => {
                let body = serde_json::to_vec(body)?;
                self.call_with_body(&args, &body).await?
            }
            None => {
                args.extend(["--hostname", self.creds.host.as_str(), "--include"]);
                let out = self.call_without_body(&args, CALL_TIMEOUT).await?;
                self.without_headers(out)
            }
        };
        let answer: Option<Value> = serde_json::from_slice(&out.stdout).ok();
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let message = answer.as_ref().and_then(|a| a["message"].as_str());
            if let Some(refusal) = crate::github_policy::Refusal::of(&format!(
                "{}\n{stderr}",
                message.unwrap_or_default()
            )) {
                bail!("{method} {endpoint}: {refusal}");
            }
            let message = message
                .map(|m| format!("{m} ({})", stderr.trim().trim_start_matches("gh: ")))
                .unwrap_or_else(|| format!("the GitHub CLI failed: {}", stderr.trim()));
            bail!("{method} {endpoint}: {message}");
        }
        Ok(answer.unwrap_or(Value::Null))
    }

    /// Downloads the bytes REST `endpoint` answers with (a release asset's), taking up to
    /// `wait`.
    pub(crate) async fn download(&self, endpoint: &str, wait: Duration) -> Result<Vec<u8>> {
        let args = [
            "--header",
            "Accept: application/octet-stream",
            endpoint,
            "--hostname",
            &self.creds.host,
        ];
        let out = RAW_API
            .read(&args, |args| async move {
                self.call_without_body(&args, wait).await
            })
            .await?;
        if !out.status.success() {
            bail!(
                "downloading {endpoint}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }

    async fn call_without_body(
        &self,
        args: &[&str],
        wait: Duration,
    ) -> Result<std::process::Output> {
        self.with_gh(|mut cmd| {
            cmd.arg("api").args(args);
            async move {
                tokio::time::timeout(wait, cmd.output())
                    .await
                    .map_err(|_| anyhow!("GitHub didn't answer within {}s", wait.as_secs()))?
                    .context("running the GitHub CLI (gh)")
            }
        })
        .await
    }

    async fn call(&self, query: &str, variables: &Value) -> Result<Reply> {
        self.graphql_if(query, variables, &|| Ok(())).await
    }

    /// Asks GitHub `query` once, unless `may` refuses it: asked with each token this tries, once
    /// it has the token and right before it sends the request.
    pub(crate) async fn graphql_if(
        &self,
        query: &str,
        variables: &Value,
        may: &(dyn Fn() -> Result<()> + Send + Sync),
    ) -> Result<Reply> {
        let body = serde_json::to_vec(&json!({ "query": query, "variables": variables }))?;
        let out = self.run_with_body_if(&["graphql"], &body, may).await?;
        let retry_after = retry_after_header(&out.stdout);
        let out = self.without_headers(out);
        graphql_reply(&out.stdout, &out.stderr, retry_after)
    }

    /// Calls `gh api` with `body` as its input. GitHub's answer comes with its headers, so
    /// the token's rate limit is noted (see [`crate::github::rate_limit`]); the output keeps
    /// only the answer's body.
    async fn call_with_body(&self, args: &[&str], body: &[u8]) -> Result<std::process::Output> {
        let out = self.run_with_body(args, body).await?;
        Ok(self.without_headers(out))
    }

    /// Calls `gh api` with `body` as its input; the output starts with the status line and
    /// headers of GitHub's answer (`--include`).
    async fn run_with_body(&self, args: &[&str], body: &[u8]) -> Result<std::process::Output> {
        self.run_with_body_if(args, body, &|| Ok(())).await
    }

    /// [`Self::run_with_body`], unless `may` refuses it (see [`Self::graphql_if`]).
    async fn run_with_body_if(
        &self,
        args: &[&str],
        body: &[u8],
        may: &(dyn Fn() -> Result<()> + Send + Sync),
    ) -> Result<std::process::Output> {
        self.with_gh(|mut cmd| {
            let allowed = may();
            cmd.arg("api")
                .args(args)
                .args(["--hostname", &self.creds.host, "--input", "-", "--include"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            async move {
                allowed?;
                let mut child = cmd.spawn().context("running the GitHub CLI (gh)")?;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin
                        .write_all(body)
                        .await
                        .context("sending the request to the GitHub CLI")?;
                }
                tokio::time::timeout(CALL_TIMEOUT, child.wait_with_output())
                    .await
                    .map_err(|_| {
                        anyhow!("GitHub didn't answer within {}s", CALL_TIMEOUT.as_secs())
                    })?
                    .context("running the GitHub CLI (gh)")
            }
        })
        .await
    }

    /// Notes the token's rate limit from the headers `gh api --include` printed (see
    /// [`crate::github::rate_limit`]), keeping only the answer's body in `out`.
    fn without_headers(&self, mut out: std::process::Output) -> std::process::Output {
        let (limit, answer) = crate::github::rate_limit::split(&out.stdout);
        let headers = out.stdout.len() - answer.len();
        if let Some(limit) = limit {
            crate::github::rate_limit::note(&self.creds.host, &self.creds.user, limit);
        }
        out.stdout.drain(..headers);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_asked_again_after_a_server_error_but_mutations_never() {
        let error = "the GitHub CLI failed: gh: HTTP 502";
        let query = "query BoardItems($ids: [ID!]!) { nodes(ids: $ids) { id } }";
        assert_eq!(retry_pause(query, error, 0), Some(Duration::from_secs(1)));
        assert_eq!(
            retry_pause(query, "gh: HTTP 504", 1),
            Some(Duration::from_secs(2))
        );
        assert_eq!(retry_pause(query, error, 2), None, "twice more at most");
        assert_eq!(
            retry_pause("mutation BoardAdd($m0: X!) { m0: x }", error, 0),
            None,
            "GitHub may have carried it out"
        );
        assert_eq!(retry_pause(query, "gh: HTTP 401", 0), None);
    }

    /// An error of the field with alias `alias`, as GitHub refuses a mutation.
    fn refused(alias: &str, said: &str) -> GqlError {
        GqlError {
            message: said.to_owned(),
            kind: Some("UNPROCESSABLE".to_owned()),
            path: vec![json!(alias)],
        }
    }

    /// GitHub refuses a field (one createIssue of a batch) for a secondary rate limit, in
    /// any of its words: the field is rate-limited, with how long GitHub asked to wait when
    /// it said, and its error says so. A field refused for something else is as it was.
    #[test]
    fn a_field_github_refused_for_a_secondary_rate_limit_is_rate_limited_with_its_wait() {
        let minute = Some(Duration::from_secs(60));
        for said in [
            "was submitted too quickly",
            "You have exceeded a secondary rate limit",
            "You have triggered an abuse detection mechanism",
        ] {
            let reply = Reply {
                data: json!({ "m0": { "issue": { "id": "I1" } }, "m1": null }),
                errors: vec![refused("m1", said)],
                retry_after: minute,
            };
            let limited = RateLimited {
                said: said.to_owned(),
                retry_after: minute,
            };
            assert_eq!(reply.rate_limited("m1"), Some(limited));
            assert_eq!(
                reply.error_for("m1"),
                format!("{said} (a secondary rate limit; GitHub asked to wait 1 minute)")
            );
            assert_eq!(reply.rate_limited("m0"), None, "GitHub made it");
        }
        let quickly = Reply {
            data: json!({ "m0": null }),
            errors: vec![refused("m0", "was submitted too quickly")],
            retry_after: None,
        };
        assert_eq!(
            quickly.error_for("m0"),
            "was submitted too quickly (a secondary rate limit)"
        );
        let full = "Parent cannot have more than 100 sub-issues";
        let other = Reply {
            data: json!({ "m0": null }),
            errors: vec![refused("m0", full)],
            retry_after: minute,
        };
        assert_eq!(other.rate_limited("m0"), None);
        assert_eq!(other.error_for("m0"), full);
    }

    /// In a batch GitHub may answer the fields after one it refused as submitted too quickly
    /// with no data and no error: they are rate-limited too, as are the fields beside the
    /// request's own rate limit. A field without data and no rate limit beside it still says
    /// GitHub didn't say why.
    #[test]
    fn null_fields_beside_a_rate_limit_are_rate_limited_and_alone_say_github_didnt_say_why() {
        let batch = Reply {
            data: json!({ "m0": { "issue": { "id": "I1" } }, "m1": null, "m2": null, "m3": null }),
            errors: vec![refused("m1", "was submitted too quickly")],
            retry_after: Some(Duration::from_secs(30)),
        };
        let said = "was submitted too quickly (a secondary rate limit; GitHub asked to wait \
                    30 seconds)";
        for alias in ["m1", "m2", "m3"] {
            assert_eq!(batch.error_for(alias), said, "{alias}");
        }
        assert_eq!(batch.rate_limited("m0"), None, "GitHub made it");
        let request = Reply {
            data: json!({ "m0": null, "m1": null }),
            errors: vec![GqlError {
                message: "You have exceeded a secondary rate limit.".into(),
                ..GqlError::default()
            }],
            retry_after: None,
        };
        let limited = RateLimited {
            said: "You have exceeded a secondary rate limit.".into(),
            retry_after: None,
        };
        for alias in ["m0", "m1"] {
            assert_eq!(request.rate_limited(alias), Some(limited.clone()));
        }
        let alone = Reply {
            data: json!({ "m0": { "issue": { "id": "I1" } }, "m1": null }),
            ..Reply::default()
        };
        assert_eq!(alone.rate_limited("m1"), None);
        assert_eq!(alone.error_for("m1"), "GitHub didn't say why");
    }

    /// Only GitHub's own word that the field's issue doesn't exist makes it gone for good: not
    /// a field it failed to answer, nor a repository the account can't see for now.
    #[test]
    fn a_field_is_not_found_only_when_github_says_so_of_the_field_itself() {
        let not_found = |kind: &str, path: Value| {
            let errors = json!([{ "type": kind, "path": path, "message": "Could not resolve" }]);
            let data = json!({ "repository": null });
            Reply::from_value(json!({ "data": data, "errors": errors })).not_found("n2")
        };
        assert!(not_found("NOT_FOUND", json!(["repository", "n2"])));
        assert!(!not_found("NOT_FOUND", json!(["repository"])));
        assert!(!not_found("NOT_FOUND", json!(["repository", "n3"])));
        assert!(!not_found("FORBIDDEN", json!(["repository", "n2"])));
    }

    /// What the GitHub CLI prints of GitHub's answers: a request GitHub refused as a whole
    /// for a secondary rate limit (a 403 or 429 about one) fails as one, keeping the
    /// Retry-After GitHub gave, and isn't asked again, query or mutation. A batch GitHub
    /// carried out in part keeps its data, and the wait for the fields it refused. Other
    /// answers are as they were.
    #[test]
    fn a_request_github_refused_for_a_secondary_rate_limit_fails_as_one_with_its_wait() {
        let said = "You have exceeded a secondary rate limit.";
        let head = b"HTTP/2.0 403 Forbidden\r\n\
            Content-Type: application/json; charset=utf-8\r\n\
            \x1b[1;34mRetry-After\x1b[m: 60\r\n\
            \r\n";
        let body = json!({ "message": said, "documentation_url": "https://docs.github.com" });
        let mut out = head.to_vec();
        out.extend(serde_json::to_vec(&body).unwrap());
        let wait = retry_after_header(&out);
        assert_eq!(wait, Some(Duration::from_secs(60)));
        let (_, body) = crate::github::rate_limit::split(&out);
        let stderr = format!("gh: {said} (HTTP 403)\n");
        let error = graphql_reply(body, stderr.as_bytes(), wait).unwrap_err();
        let limited = RateLimited {
            said: said.to_owned(),
            retry_after: wait,
        };
        assert_eq!(error.downcast_ref::<RateLimited>(), Some(&limited));
        let words = format!("{error:#}");
        assert_eq!(
            words,
            "You have exceeded a secondary rate limit (a secondary rate limit; GitHub asked to \
             wait 1 minute)"
        );
        for request in [
            "query Viewer { viewer { id } }",
            "mutation M($m0: X!) { m0: x }",
        ] {
            assert_eq!(retry_pause(request, &words, 0), None, "{request}");
        }
        // A 429 in GitHub's older words, without a Retry-After.
        let body = json!({ "message": "You have triggered an abuse detection mechanism." });
        let body = serde_json::to_vec(&body).unwrap();
        let error = graphql_reply(&body, b"gh: (HTTP 429)", None).unwrap_err();
        let limited = error.downcast_ref::<RateLimited>().expect("rate-limited");
        assert_eq!(limited.retry_after, None);
        // A batch GitHub carried out in part keeps what it made.
        let body = json!({
            "data": { "m0": { "issue": { "id": "I1" } }, "m1": null },
            "errors": [{
                "type": "UNPROCESSABLE",
                "path": ["m1"],
                "message": "was submitted too quickly",
            }],
        });
        let body = serde_json::to_vec(&body).unwrap();
        let wait = Some(Duration::from_secs(30));
        let reply = graphql_reply(&body, b"gh: was submitted too quickly", wait).unwrap();
        assert_eq!(reply.data["m0"]["issue"]["id"], "I1");
        assert_eq!(reply.rate_limited("m1").and_then(|l| l.retry_after), wait);
        // Other refusals, and server errors, are as they were.
        let refusal = "Resource not accessible by integration";
        let body = serde_json::to_vec(&json!({ "message": refusal })).unwrap();
        let stderr = format!("gh: {refusal} (HTTP 403)");
        let reply = graphql_reply(&body, stderr.as_bytes(), None).unwrap();
        assert_eq!(reply.error_for("m0"), refusal);
        let error = graphql_reply(b"<html>Bad gateway</html>", b"gh: HTTP 502\n", None);
        let error = error.unwrap_err();
        assert_eq!(format!("{error:#}"), "the GitHub CLI failed: gh: HTTP 502");
        assert!(error.downcast_ref::<RateLimited>().is_none());
        // A half-written answer, or an empty one, is one gh's answer couldn't read, which
        // passes (#3351).
        for body in [&b"{\"data\":{\"repository\":"[..], b"", b" \n"] {
            let error = graphql_reply(body, b"", None).unwrap_err();
            let words = format!("{error:#}");
            assert!(words.starts_with(crate::github::UNREADABLE), "{words}");
            let unreadable = Some(crate::github::Transient::Unreadable);
            assert_eq!(crate::github::Transient::of(&words), unreadable);
        }
    }
}
