//! GitHub's GraphQL API as tracking uses it, through the GitHub CLI (`gh api`), and the REST
//! calls made with the same account.

use super::*;

/// GitHub's GraphQL API (the GitHub CLI; a fake in tests).
#[async_trait]
pub trait Api: Send + Sync {
    /// The response's `data` and `errors` (GraphQL answers what it can: both may come).
    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply>;
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub data: Value,
    pub errors: Vec<GqlError>,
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
        }
    }

    pub(super) fn ok(self) -> Result<Value> {
        match self.errors.first() {
            Some(e) => Err(anyhow!("{}", e.message)),
            None => Ok(self.data),
        }
    }

    /// The first error of the field with alias `alias`, else the first error.
    pub(super) fn error_for(&self, alias: &str) -> String {
        self.errors
            .iter()
            .find(|e| e.path.iter().any(|p| p.as_str() == Some(alias)))
            .or(self.errors.first())
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "GitHub didn't say why".to_owned())
    }

    pub(super) fn lacks_scope(&self) -> bool {
        self.errors.iter().any(|e| {
            e.kind.as_deref() == Some("INSUFFICIENT_SCOPES") || e.message.contains("scope")
        })
    }
}

/// [`Api`] through the GitHub CLI with an account's token.
pub struct GhApi {
    creds: GithubCredentials,
}

impl GhApi {
    pub fn new(creds: GithubCredentials) -> Self {
        Self { creds }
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
}

/// How long to wait before asking GitHub `query` again after attempt `attempt` (0 for
/// the first) failed with `error`, or none to give up: a query is asked up to twice
/// more when GitHub answers with a server error (502, 503 or 504). A mutation never is,
/// as GitHub may have carried it out.
fn retry_pause(query: &str, error: &str, attempt: u32) -> Option<Duration> {
    let transient = ["HTTP 502", "HTTP 503", "HTTP 504"]
        .iter()
        .any(|code| error.contains(code));
    (transient && attempt < 2 && !query.trim_start().starts_with("mutation"))
        .then(|| Duration::from_secs(u64::from(attempt) + 1))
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
        let out = self
            .call_without_body(
                &[
                    "--header",
                    "Accept: application/octet-stream",
                    endpoint,
                    "--hostname",
                    &self.creds.host,
                ],
                wait,
            )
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
        let mut cmd = self.creds.gh_command();
        cmd.arg("api")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        tokio::time::timeout(wait, cmd.output())
            .await
            .map_err(|_| anyhow!("GitHub didn't answer within {}s", wait.as_secs()))?
            .context("running the GitHub CLI (gh)")
    }

    async fn call(&self, query: &str, variables: &Value) -> Result<Reply> {
        let body = serde_json::to_vec(&json!({ "query": query, "variables": variables }))?;
        let out = self.call_with_body(&["graphql"], &body).await?;
        let reply: Value = serde_json::from_slice(&out.stdout).map_err(|_| {
            anyhow!(
                "the GitHub CLI failed: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            )
        })?;
        Ok(Reply::from_value(reply))
    }

    /// Calls `gh api` with `body` as its input. GitHub's answer comes with its headers, so
    /// the token's rate limit is noted (see [`crate::github::rate_limit`]); the output keeps
    /// only the answer's body.
    async fn call_with_body(&self, args: &[&str], body: &[u8]) -> Result<std::process::Output> {
        let mut cmd = self.creds.gh_command();
        cmd.arg("api")
            .args(args)
            .args(["--hostname", &self.creds.host, "--input", "-", "--include"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().context("running the GitHub CLI (gh)")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(body)
                .await
                .context("sending the request to the GitHub CLI")?;
        }
        let out = tokio::time::timeout(CALL_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| anyhow!("GitHub didn't answer within {}s", CALL_TIMEOUT.as_secs()))?
            .context("running the GitHub CLI (gh)")?;
        Ok(self.without_headers(out))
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
}
