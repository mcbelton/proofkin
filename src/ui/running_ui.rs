use super::*;

/// Reads the private link and checks that its token still opens this agent's UI.
pub async fn running_link(profile: &Profile) -> Result<Option<String>> {
    let path = profile.ui_link_path();
    let saved = match tokio::fs::read_to_string(&path).await {
        Ok(saved) => saved,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let Some((port, token)) = saved
        .trim()
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split_once("/#t="))
    else {
        return Ok(None);
    };
    let Ok(port) = port.parse::<u16>() else {
        return Ok(None);
    };
    if port == 0 || !is_capability(token) {
        return Ok(None);
    }
    // Keep the token on the same loopback address, even with proxies configured.
    let host = format!("127.0.0.1:{port}");
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(2))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let live = client
        .get(format!("http://{host}/api/state"))
        .header(header::HOST, host.as_str())
        .bearer_auth(token)
        .send()
        .await
        .is_ok_and(|response| response.status() == StatusCode::OK);
    Ok(live.then(|| format!("http://{host}/#t={token}")))
}

/// Checks that the web UI on this computer's `port` answers, as a container's health check
/// does: `GET /api/sign-in` at `127.0.0.1`, which needs no token and changes nothing, must
/// say the address takes the agent's link.
pub async fn check_health(port: u16) -> Result<()> {
    check_health_at((std::net::Ipv4Addr::LOCALHOST, port).into()).await
}

/// [`check_health`] of a web UI that listens at `at`, an address of this computer. It knows
/// itself as `127.0.0.1`, whichever that is.
pub(super) async fn check_health_at(at: std::net::SocketAddr) -> Result<()> {
    let host = format!("127.0.0.1:{}", at.port());
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(5))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let response = client
        .get(format!("http://{at}/api/sign-in"))
        .header(header::HOST, host)
        .send()
        .await
        .map_err(|e| anyhow!("the web UI doesn't answer at {at}: {e}"))?;
    let status = response.status();
    let body: Value = serde_json::from_slice(&response.bytes().await?).unwrap_or_default();
    if status != StatusCode::OK || body["github"] != json!(false) {
        bail!("the web UI at {at} answered {status} instead of how this computer signs in");
    }
    Ok(())
}

/// A stopped run must be resumed by its profile's existing agent, if it has a UI.
pub async fn retry_pull_in_running_ui(profile: &Profile, pr: &str) -> Result<Option<String>> {
    let Some(link) = running_link(profile).await? else {
        return Ok(None);
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(30))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let reply = client
        .post(format!("{base}/api/pr/retry"))
        .bearer_auth(token)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_string(&json!({"pr": pr}))?)
        .send()
        .await?;
    let status = reply.status();
    let result: Value = serde_json::from_slice(&reply.bytes().await?)
        .context("reading the web UI's pull request retry response")?;
    if !status.is_success() {
        anyhow::bail!(
            "{}",
            result["error"]
                .as_str()
                .unwrap_or("could not retry the pull request")
        );
    }
    Ok(Some(
        result["message"]
            .as_str()
            .context("missing retry response")?
            .to_owned(),
    ))
}

/// Pauses (or with `resume`, resumes) plan `plan`, or its step `step`, in the profile's
/// running web UI (#1035): what it says, or `None` if no web UI is running.
pub async fn pause_plan_in_running_ui(
    profile: &Profile,
    plan: u64,
    step: Option<&str>,
    resume: bool,
) -> Result<Option<String>> {
    let Some(link) = running_link(profile).await? else {
        return Ok(None);
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(30))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let action = if resume { "resume" } else { "pause" };
    let path = match step {
        Some(step) => format!(
            "/api/plans/{plan}/steps/{}/{action}",
            urlencoding_path(step)
        ),
        None => format!("/api/plans/{plan}/{action}"),
    };
    let reply = client
        .post(format!("{base}{path}"))
        .bearer_auth(token)
        .header("X-Proofkin-From", "cli")
        .send()
        .await?;
    let status = reply.status();
    let result: Value = serde_json::from_slice(&reply.bytes().await?)
        .with_context(|| format!("reading the web UI's answer to {action}"))?;
    if !status.is_success() {
        anyhow::bail!(
            "{}",
            result["error"].as_str().unwrap_or("the web UI refused")
        );
    }
    Ok(Some(
        result["message"]
            .as_str()
            .context("missing answer")?
            .to_owned(),
    ))
}

const SCHEDULE_CHECK: &str = "/api/schedule-check";
const APPROVAL_CONNECTIONS: &str = "/api/approval-messages/connections";
const APPROVAL_ASK: &str = "/api/approval-messages/ask";
const APPROVAL_CONFIRM: &str = "/api/approval-messages/ask/confirm";

/// Check a CLI schedule against the running agent's peers and their offers when possible.
/// Without a UI, or with one from before this check, check against the saved profile; no
/// peer's offers are known then.
pub async fn check_schedule_plan(
    profile: &Profile,
    schedule: &crate::schedule::Schedule,
) -> Result<ScheduleMessages> {
    let answer = ask_running_ui_json(
        profile,
        reqwest::Method::POST,
        SCHEDULE_CHECK,
        &json!({ "text": schedule.plan, "when": schedule.when }),
        // As long as the web UI waits for a plan check, which may fetch repositories.
        Duration::from_secs(10 * 60),
    )
    .await?;
    match answer {
        Some(answer) => {
            let mut messages: ScheduleMessages =
                serde_json::from_value(answer).context("reading the schedule check")?;
            if messages.person_waits.is_none() {
                let waits = schedules::person_waits_offline(profile, &schedule.plan)?;
                messages.person_waits = Some(waits);
            }
            Ok(messages)
        }
        None => schedules::check_offline(profile, &schedule.plan).await,
    }
}

/// Prefer the agent's own calculation of local slots and their UTC offsets.
pub async fn schedule_listing(profile: &Profile) -> Result<ScheduleListing> {
    let answer = ask_running_ui_json(
        profile,
        reqwest::Method::GET,
        "/api/schedules",
        &Value::Null,
        Duration::from_secs(30),
    )
    .await?;
    match answer {
        Some(answer) if answer.get("time_zone").is_some() => {
            serde_json::from_value(answer).context("reading the agent's schedules")
        }
        // No UI or a release from before the agent reported its zone.
        _ => ScheduleListing::local(profile),
    }
}

/// Sends `body` to `path` (an `/api/ideas` route, #1047) of the profile's running web UI with
/// `method`: what it says, or `None` if no web UI is running.
pub async fn idea_in_running_ui(
    profile: &Profile,
    method: reqwest::Method,
    path: &str,
    body: &Value,
) -> Result<Option<String>> {
    ask_running_ui(profile, method, path, body).await
}

/// Sends `body` to `path` of the profile's running web UI with `method`: the `message` it
/// answers, its error, or `None` if no web UI is running.
async fn ask_running_ui(
    profile: &Profile,
    method: reqwest::Method,
    path: &str,
    body: &Value,
) -> Result<Option<String>> {
    let timeout = Duration::from_secs(30);
    let Some(result) = ask_running_ui_json(profile, method, path, body, timeout).await? else {
        return Ok(None);
    };
    Ok(Some(
        result["message"]
            .as_str()
            .context("missing answer")?
            .to_owned(),
    ))
}

/// Asks the profile's running web UI to ask the owner's own peer `peer` what Connect a
/// repository asks it (#2191, see [`crate::repo_connect::member`]): its answer, the web UI's
/// error, or `None` if no web UI is running.
pub async fn repo_connect_member_in_running_ui(
    profile: &Profile,
    peer: &str,
    ask: &crate::repo_connect::member::MemberAsk,
) -> Result<Option<crate::repo_connect::member::MemberAnswer>> {
    let body = json!({ "peer": peer, "ask": ask });
    // A peer may take ten minutes to clone a repository.
    let timeout = Duration::from_secs(660);
    let path = "/api/repo-connect/member";
    let Some(result) =
        ask_running_ui_json(profile, reqwest::Method::POST, path, &body, timeout).await?
    else {
        return Ok(None);
    };
    let answer = result.get("answer").cloned().context("missing answer")?;
    Ok(Some(
        serde_json::from_value(answer).context("reading the web UI's answer")?,
    ))
}

/// Asks the boss to take over pull request `pull` of linked repository `name`, which Dependabot
/// or Renovate opened, in the profile's running web UI (#2529): drafting its plan may take
/// minutes. What it says, its error, or `None` if no web UI is running.
pub async fn deps_take_in_running_ui(
    profile: &Profile,
    name: &str,
    pull: u64,
) -> Result<Option<String>> {
    let path = format!("/api/repos/{}/deps/take", urlencoding_path(name));
    let body = json!({ "pull": pull });
    let timeout = Duration::from_secs(20 * 60);
    let Some(result) =
        ask_running_ui_json(profile, reqwest::Method::POST, &path, &body, timeout).await?
    else {
        return Ok(None);
    };
    Ok(Some(
        result["message"]
            .as_str()
            .context("missing answer")?
            .to_owned(),
    ))
}

/// Sends `body` to `path` of the profile's running web UI with `method`, waiting at most
/// `timeout`: what it answers, its error, or `None` if no web UI is running, or the one running
/// is of a release without [`SCHEDULE_CHECK`], [`APPROVAL_CONNECTIONS`] or [`APPROVAL_ASK`].
async fn ask_running_ui_json(
    profile: &Profile,
    method: reqwest::Method,
    path: &str,
    body: &Value,
    timeout: Duration,
) -> Result<Option<Value>> {
    let Some(reply) = reply_of_running_ui(profile, method, path, body, timeout).await? else {
        return Ok(None);
    };
    let status = reply.status();
    let newer = [SCHEDULE_CHECK, APPROVAL_CONNECTIONS, APPROVAL_ASK].contains(&path);
    if newer && status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let result: Value =
        serde_json::from_slice(&reply.bytes().await?).context("reading the web UI's answer")?;
    if !status.is_success() {
        anyhow::bail!(
            "{}",
            result["error"].as_str().unwrap_or("the web UI refused")
        );
    }
    Ok(Some(result))
}

/// Sends `body` to `path` of the profile's running web UI, as [`ask_running_ui_json`] does: its
/// reply, whatever that is, or `None` if no web UI is running.
async fn reply_of_running_ui(
    profile: &Profile,
    method: reqwest::Method,
    path: &str,
    body: &Value,
    timeout: Duration,
) -> Result<Option<reqwest::Response>> {
    let Some(link) = running_link(profile).await? else {
        return Ok(None);
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    let client = crate::workiq::client::http_client_builder(timeout)?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let read = method == reqwest::Method::GET;
    let request = client
        .request(method, format!("{base}{path}"))
        .bearer_auth(token)
        .header("X-Proofkin-From", "cli");
    let request = if read {
        request
    } else {
        request
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_string(body)?)
    };
    Ok(Some(request.send().await?))
}

/// The message that would ask for the approval of the pull requests `links` name, as the
/// profile's running web UI would post it (#4783), or `None` if none is running, or the one
/// running is of a release that can't ask. Nothing is sent.
pub(crate) async fn approval_ask_in_running_ui(
    profile: &Profile,
    links: &[String],
) -> Result<Option<crate::approval_messages::ask::Preview>> {
    // It reads each pull request on its host, and the channel.
    let timeout = Duration::from_secs(5 * 60);
    let body = json!({ "links": links });
    ask_running_ui_json(profile, reqwest::Method::POST, APPROVAL_ASK, &body, timeout)
        .await?
        .map(serde_json::from_value)
        .transpose()
        .context("reading the message from the web UI")
}

/// Has the profile's running web UI post exactly the message that
/// [`approval_ask_in_running_ui`] showed with `id`. An error means that it wasn't asked to, or
/// says itself what came of it: once it was asked and doesn't say, the message may have been
/// sent.
pub(crate) async fn approval_confirm_in_running_ui(
    profile: &Profile,
    id: &str,
) -> Result<crate::approval_messages::ask::Confirmed> {
    use crate::approval_messages::command::{confirmed_of, unanswered};

    // It looks at each pull request again, and may wait for another message to go first.
    let timeout = Duration::from_secs(10 * 60);
    let body = json!({ "id": id });
    let method = reqwest::Method::POST;
    let asked = reply_of_running_ui(profile, method, APPROVAL_CONFIRM, &body, timeout).await;
    let reply = match asked {
        Ok(Some(reply)) => reply,
        Ok(None) => bail!(
            "nothing was sent: Proofkin's web UI stopped since it showed you the message. Ask \
             again to see it as it is now"
        ),
        Err(error) => {
            let sending = error.downcast_ref::<reqwest::Error>();
            if sending.is_some_and(|e| !e.is_connect() && !e.is_builder()) {
                return Ok(unanswered("Proofkin's web UI didn't answer"));
            }
            return Err(error.context("nothing was sent"));
        }
    };
    let status = reply.status();
    let answer = reply.bytes().await.ok();
    let answer: Value = answer
        .and_then(|answer| serde_json::from_slice(&answer).ok())
        .unwrap_or_default();
    if status.is_client_error() {
        let why = answer["error"].as_str();
        bail!("{}", why.unwrap_or("nothing was sent: the web UI refused"));
    }
    Ok(match confirmed_of(answer) {
        Ok(confirmed) if status.is_success() => confirmed,
        _ => unanswered("Proofkin's web UI didn't say how it ended"),
    })
}

/// The folders the profile's running web UI knows to be connected to repositories, its connected
/// peers' too, or `None` if none is running, or the one running is of a release that doesn't
/// say.
pub async fn approval_connections_in_running_ui(
    profile: &Profile,
) -> Result<Option<crate::approval_messages::settings::Connections>> {
    let (path, timeout) = (APPROVAL_CONNECTIONS, Duration::from_secs(30));
    ask_running_ui_json(profile, reqwest::Method::GET, path, &Value::Null, timeout)
        .await?
        .map(serde_json::from_value)
        .transpose()
        .context("reading the web UI's connected folders")
}

/// Use the running boss's view of the plans already working on board items.
pub async fn backlog_status_in_running_ui(
    profile: &Profile,
    repo: &str,
) -> Result<Option<crate::backlog::Status>> {
    let path = format!("/api/tracker/backlog?repo={}", urlencoding_path(repo));
    let timeout = Duration::from_secs(120);
    ask_running_ui_json(profile, reqwest::Method::GET, &path, &Value::Null, timeout)
        .await?
        .map(serde_json::from_value)
        .transpose()
        .context("reading the web UI's backlog status")
}

/// Check the CLI's exact plan text with the boss's connected peers, without submitting it.
pub async fn backlog_plan_in_running_ui(
    profile: &Profile,
    text: &str,
) -> Result<Option<crate::backlog::ReadyPlan>> {
    let timeout = Duration::from_secs(120);
    let body = json!({ "text": text });
    ask_running_ui_json(
        profile,
        reqwest::Method::POST,
        "/api/plans/check",
        &body,
        timeout,
    )
    .await?
    .map(|answer| crate::backlog::ReadyPlan::from_plan_check(text.to_owned(), answer))
    .transpose()
}

/// Holds (or with `release`, releases) the merge of pull request `pr` (its number or URL)
/// in the profile's running web UI (#1125): what it says, or `None` if none is running.
pub async fn hold_pull_in_running_ui(
    profile: &Profile,
    pr: &str,
    release: bool,
) -> Result<Option<String>> {
    let action = if release { "release" } else { "hold" };
    let path = format!("/api/pr/{action}");
    let body = json!({ "pr": pr, "from": crate::audit::MergeHoldFrom::CommandLine });
    ask_running_ui(profile, reqwest::Method::POST, &path, &body).await
}

/// Asks the boss to try again the merge of pull request `pr` (its number or URL) it left to
/// its owner, of head `head` (#2623), in the profile's running web UI (#1132): what it says, or
/// `None` if none is running. Without `head`, it is refused, naming the head now.
pub async fn merge_pull_in_running_ui(
    profile: &Profile,
    pr: &str,
    head: Option<&str>,
) -> Result<Option<String>> {
    let body = match head {
        Some(head) => json!({ "pr": pr, "head": head }),
        None => json!({ "pr": pr }),
    };
    ask_running_ui(profile, reqwest::Method::POST, "/api/pr/merge", &body).await
}

/// What pull request `pr` (its number or URL) still needs approved, and by whom, as its
/// step in the profile's running web UI last read it (#1126), or `None` if none is running.
pub async fn approvals_in_running_ui(profile: &Profile, pr: &str) -> Result<Option<String>> {
    let body = json!({ "pr": pr });
    ask_running_ui(profile, reqwest::Method::POST, "/api/pr/approvals", &body).await
}

/// Holds every merge (or with `frozen` false, releases them) in the profile's running web
/// UI (#1125): what it says, or `None` if none is running.
pub async fn freeze_merges_in_running_ui(
    profile: &Profile,
    frozen: bool,
) -> Result<Option<String>> {
    let body = json!({ "frozen": frozen, "from": crate::audit::MergeHoldFrom::CommandLine });
    let path = "/api/plans/merge-freeze";
    ask_running_ui(profile, reqwest::Method::PUT, path, &body).await
}

/// Moves step `step` of plan `plan` to `to` (`@peer` or `#squad`) in the profile's running
/// web UI (#1050; a running step stops on its peer first, #1309): what it says, or `None` if
/// no web UI is running.
pub async fn move_step_in_running_ui(
    profile: &Profile,
    plan: u64,
    step: &str,
    to: &str,
) -> Result<Option<String>> {
    let path = format!("/api/plans/{plan}/steps/{}/move", urlencoding_path(step));
    ask_running_ui(profile, reqwest::Method::POST, &path, &json!({ "to": to })).await
}

/// `text` as one URL path segment.
fn urlencoding_path(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;

    /// A web UI of `profile`'s that answers a confirm with `answer`, or hangs up on `None`.
    async fn answering(profile: &Profile, answer: Option<(u16, &'static str)>) -> JoinHandle<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let link = format!("http://127.0.0.1:{port}/#t={}", "a".repeat(32));
        std::fs::write(profile.ui_link_path(), link).unwrap();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") && !request.ends_with(b"}") {
                    if stream.read_buf(&mut request).await.unwrap() == 0 {
                        break;
                    }
                }
                let confirms = request.starts_with(b"POST ");
                let reply = if confirms { answer } else { Some((200, "{}")) };
                let Some((status, body)) = reply else {
                    continue;
                };
                let length = body.len();
                let reply = format!(
                    "HTTP/1.1 {status} x\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n\
                     {body}"
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
                stream.shutdown().await.ok();
            }
        })
    }

    /// #4783: once the web UI was asked to send a message, an answer that is lost or doesn't say
    /// how it ended never reads as "not sent", while a refusal, and a web UI that is gone, do.
    #[tokio::test]
    async fn a_confirmed_message_whose_answer_is_lost_may_have_been_sent() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "ada").unwrap();
        profile.save().unwrap();
        for answer in [
            None,
            Some((500, r#"{"error": "a task failed"}"#)),
            Some((200, "{\"state\": ")),
            Some((200, r#"{"state": "new", "text": "From a newer release"}"#)),
        ] {
            let page = answering(&profile, answer).await;
            let ended = approval_confirm_in_running_ui(&profile, "id").await;
            let ended = ended.unwrap();
            assert!(!ended.sent(), "{answer:?}");
            let ended = ended.to_json();
            assert_eq!(ended["state"], "may-have-been-sent", "{answer:?}: {ended}");
            page.abort();
        }

        let sent = r#"{"state": "sent", "text": "Sent"}"#;
        let page = answering(&profile, Some((200, sent))).await;
        let ended = approval_confirm_in_running_ui(&profile, "id").await;
        assert!(ended.unwrap().sent());
        page.abort();

        let refusal = r#"{"error": "nothing was sent: ask again"}"#;
        let page = answering(&profile, Some((400, refusal))).await;
        let refused = approval_confirm_in_running_ui(&profile, "id").await;
        let refused = refused.unwrap_err().to_string();
        assert_eq!(refused, "nothing was sent: ask again");
        page.abort();

        std::fs::remove_file(profile.ui_link_path()).unwrap();
        let gone = approval_confirm_in_running_ui(&profile, "id").await;
        let gone = gone.unwrap_err().to_string();
        assert!(gone.contains("nothing was sent"), "{gone}");
    }
}
