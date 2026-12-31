//! The change tools: their arguments, the change each makes, asking the owner first
//! unless the lead may act on its own, and carrying it out and recording it.

use super::*;
use crate::tracker::{ResolvedIssue, TrackerConfig, TrackerRef};

const MAX_TITLE_CHARS: usize = 256;
const MAX_LABELS: usize = 10;

pub(super) fn text_arg(args: &Value, name: &str) -> Result<String> {
    args.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .with_context(|| format!("give the {name}, as text"))
}

/// The arguments of change tool `tool`'s call, as the lead gave them, with the words it posts on
/// GitHub as Markdown through the outbound filter (#2711, see [`crate::outbound::filtered`]):
/// an issue's body, a review's body and line comments, the note a closed issue's comment ends
/// with and a release's notes. The owner is asked to approve, and Proofkin posts, those words.
pub(super) fn outbound_args(tool: &str, args: &Value) -> Value {
    fn filter(value: Option<&mut Value>) {
        if let Some(value) = value
            && let Some(text) = value.as_str().map(crate::outbound::filtered)
        {
            *value = Value::String(text);
        }
    }
    let mut args = args.clone();
    match tool {
        "file_issue" => filter(args.get_mut("body")),
        "review_pull_request" => {
            filter(args.get_mut("body"));
            let comments = args.get_mut("comments").and_then(Value::as_array_mut);
            for comment in comments.into_iter().flatten() {
                filter(comment.get_mut("body"));
            }
        }
        "close_issue" => filter(args.get_mut("note")),
        "release_publish" => filter(args.get_mut("notes")),
        _ => {}
    }
    args
}

/// A change a lead tool makes.
#[derive(Debug, Clone)]
pub(super) enum Change {
    FileIssue(IssueToFile),
    RunPlan(String),
    /// A plan kept until an issue or pull request closes (see [`after`]).
    RunPlanAfter(String, after::Trigger),
    CancelTask(u64, Option<String>),
    /// A stopped run resumed as Resume… does.
    ResumeRun {
        run: String,
        ask: crate::resume::Ask,
    },
    /// A stopped run's automatic resume cancelled.
    CancelRetry(String),
    /// A pull request's merge held for the lead's review (see [`holds`]).
    HoldMerge(holds::Hold),
    ReviewPullRequest {
        repo: Option<String>,
        review: Review,
    },
    /// A release tool's change: it always asks the owner first.
    Release(release::Release),
    /// A change to the owner's decisions (see [`remember`]): it always asks the owner first,
    /// and only their answer makes it.
    Decisions(remember::Proposal),
    /// A change that keeps what the boss runs going (see [`upkeep`]): a step moved, paused or
    /// resumed, a check re-run, an issue closed.
    Upkeep(upkeep::Upkeep),
}

/// The most line comments a review may carry.
const MAX_REVIEW_COMMENTS: usize = 50;
/// The most characters of a review's body, and of each of its line comments.
const MAX_REVIEW_CHARS: usize = 20_000;

/// A review the lead posts on a pull request; it never approves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Review {
    pub(super) number: u64,
    /// A request for changes, else a plain comment.
    pub(super) changes: bool,
    pub(super) body: String,
    /// One review thread each.
    pub(super) comments: Vec<LineComment>,
}

/// A review's comment on lines of the pull request's diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct LineComment {
    pub(super) path: String,
    pub(super) line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) start_line: Option<u64>,
    /// RIGHT (the new file, the default) or LEFT.
    pub(super) side: String,
    pub(super) body: String,
}

impl Review {
    fn parse(args: &Value) -> Result<Self> {
        let number = number_arg(args)?;
        let changes = match args.get("event").and_then(Value::as_str).map(str::trim) {
            None | Some("") | Some("comment") => false,
            Some("request_changes") => true,
            Some(event)
                if event.eq_ignore_ascii_case("approve") || event.eq_ignore_ascii_case("merge") =>
            {
                bail!(
                    "a lead never approves (nor merges) a pull request: post a comment or \
                     request_changes, and leave approving to the owner"
                )
            }
            Some(other) => bail!("give the event as comment or request_changes, not {other:?}"),
        };
        let body = text_arg(args, "body")?;
        if body.chars().count() > MAX_REVIEW_CHARS {
            bail!("the body has more than {MAX_REVIEW_CHARS} characters: make it shorter");
        }
        let comments = match args.get("comments") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(comments)) => comments
                .iter()
                .enumerate()
                .map(|(i, c)| LineComment::parse(c).with_context(|| format!("comment {}", i + 1)))
                .collect::<Result<_>>()?,
            Some(_) => bail!("give the comments as a list"),
        };
        if comments.len() > MAX_REVIEW_COMMENTS {
            bail!("give at most {MAX_REVIEW_COMMENTS} comments: one for each finding");
        }
        Ok(Self {
            number,
            changes,
            body,
            comments,
        })
    }
}

impl LineComment {
    fn parse(comment: &Value) -> Result<Self> {
        let path = text_arg(comment, "path")?;
        if path.starts_with('/') || path.split('/').any(|part| part == "..") {
            bail!("give the path relative to the repository's root, not {path:?}");
        }
        let line = comment
            .get("line")
            .and_then(number_value)
            .context("give the line, as a number from 1")?;
        let start_line = match comment.get("start_line") {
            None | Some(Value::Null) => None,
            Some(n) => Some(
                number_value(n)
                    .filter(|start| *start < line)
                    .context("give the start_line as a number below line")?,
            ),
        };
        let side = match comment.get("side").and_then(Value::as_str).map(str::trim) {
            None | Some("") | Some("RIGHT") => "RIGHT",
            Some("LEFT") => "LEFT",
            Some(other) => bail!("give the side as RIGHT or LEFT, not {other:?}"),
        };
        let body = text_arg(comment, "body")?;
        if body.chars().count() > MAX_REVIEW_CHARS {
            bail!("the comment has more than {MAX_REVIEW_CHARS} characters: make it shorter");
        }
        Ok(Self {
            path,
            line,
            start_line,
            side: side.to_owned(),
            body,
        })
    }
}

impl Change {
    /// The change a request for approval of tool `tool` asks for, as the session keeps its
    /// `args`: a proposal to change the owner's decisions as the lead tools made it from the
    /// owner's words (see [`remember::Proposal::of_request`]), else the lead's call, as
    /// [`Change::parse`] reads it.
    pub(super) fn asked(tool: &str, args: &Value) -> Result<Self> {
        if remember::TOOLS.contains(&tool) {
            return remember::Proposal::of_request(tool, args).map(Self::Decisions);
        }
        Self::parse(tool, args)
    }

    /// The change tool `tool`'s call with `args`, refused when they don't fit.
    pub(super) fn parse(tool: &str, args: &Value) -> Result<Self> {
        match tool {
            "file_issue" => {
                let title = text_arg(args, "title")?;
                if title.chars().count() > MAX_TITLE_CHARS {
                    bail!("the title has more than {MAX_TITLE_CHARS} characters: make it shorter");
                }
                let body = text_arg(args, "body")?;
                let kind = match args.get("kind").and_then(Value::as_str).map(str::trim) {
                    Some("bug") => Kind::Bug,
                    Some("feature") => Kind::Feature,
                    Some("task") => Kind::Task,
                    _ => bail!("give the kind: bug, feature or task"),
                };
                let parent = match args.get("parent") {
                    None | Some(Value::Null) => None,
                    Some(parent) => Some(
                        number_value(parent)
                            .context("give the parent as its issue number, as in 12")?,
                    ),
                };
                let labels = match args.get("labels") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(labels)) => labels
                        .iter()
                        .map(|l| {
                            l.as_str()
                                .map(str::trim)
                                .filter(|l| !l.is_empty() && l.chars().count() <= 50)
                                .map(str::to_owned)
                                .context("give each label as text of at most 50 characters")
                        })
                        .collect::<Result<_>>()?,
                    Some(_) => bail!("give the labels as a list of names"),
                };
                if labels.len() > MAX_LABELS {
                    bail!("give at most {MAX_LABELS} labels");
                }
                Ok(Self::FileIssue(IssueToFile {
                    title,
                    body,
                    kind,
                    parent,
                    labels,
                }))
            }
            "run_plan" => {
                let text = text_arg(args, "plan")?;
                Plan::parse(&text).map_err(|e| anyhow!("the plan doesn't parse: {e:#}"))?;
                Ok(Self::RunPlan(text))
            }
            "run_plan_after" => {
                let text = text_arg(args, "plan")?;
                Plan::parse(&text).map_err(|e| anyhow!("the plan doesn't parse: {e:#}"))?;
                let given = |name| args.get(name).filter(|v| !v.is_null());
                let (kind, number) = match (given("issue"), given("pull_request")) {
                    (Some(n), None) => (after::ItemKind::Issue, n),
                    (None, Some(n)) => (after::ItemKind::PullRequest, n),
                    _ => bail!(
                        "give either issue or pull_request: the one whose closing starts the plan"
                    ),
                };
                let number = number_value(number).context("give its number, as in 12")?;
                let repo = match kind {
                    after::ItemKind::Issue => github::issue_repo_arg(args)?,
                    after::ItemKind::PullRequest => repo_arg(args)?,
                }
                .map(str::to_owned);
                Ok(Self::RunPlanAfter(
                    text,
                    after::Trigger { kind, repo, number },
                ))
            }
            "cancel_task" => {
                let id = args
                    .get("task_id")
                    .and_then(number_value)
                    .context("give the task's id, as in {\"task_id\": 12}")?;
                let why = upkeep::optional(args, "why")?;
                Ok(Self::CancelTask(
                    id,
                    crate::plan::control_reason(why.as_deref()).map_err(anyhow::Error::msg)?,
                ))
            }
            "resume_run" => {
                let run = run_arg(args)?;
                let steps = args
                    .get("steps")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let note = args
                    .get("note")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|n| !n.is_empty());
                let ask: crate::resume::Ask = serde_json::from_value(
                    json!({ "steps": steps, "note": note }),
                )
                .map_err(|e| {
                    anyhow!(
                        "give steps as {{\"step\": {{\"how\": \"again\", \"on\": \
                                 \"@peer:folder\"}}}} or {{\"step\": {{\"how\": \
                                 \"send_back\"}}}}: {e}"
                    )
                })?;
                for (step, go_on) in &ask.steps {
                    if let crate::resume::GoOn::Again {
                        on,
                        timeout,
                        model,
                        effort,
                    } = go_on
                    {
                        // The owner's approval card doesn't show these.
                        if model.is_some() || effort.is_some() {
                            bail!(
                                "step {step}: resume_run takes no model or effort: the owner \
                                 picks them in Resume…, or with `proofkin runs resume --model` \
                                 and `--effort`"
                            );
                        }
                        if let Some(on) = on {
                            crate::resume::parse_on(on).with_context(|| format!("step {step}"))?;
                        }
                        if let Some(timeout) = timeout {
                            crate::plan::parse_timeout(timeout)
                                .with_context(|| format!("step {step}"))?;
                        }
                    }
                }
                if note.is_some_and(|n| n.chars().count() > crate::resume::MAX_NOTE) {
                    bail!(
                        "the note has more than {} characters: make it shorter",
                        crate::resume::MAX_NOTE
                    );
                }
                Ok(Self::ResumeRun { run, ask })
            }
            "cancel_retry" => Ok(Self::CancelRetry(run_arg(args)?)),
            holds::TOOL => holds::Hold::parse(args).map(Self::HoldMerge),
            "review_pull_request" => Ok(Self::ReviewPullRequest {
                repo: repo_arg(args)?.map(str::to_owned),
                review: Review::parse(args)?,
            }),
            name if release::TOOLS.contains(&name) => {
                release::Release::parse(name, args).map(Self::Release)
            }
            name if upkeep::TOOLS.contains(&name) => {
                upkeep::Upkeep::parse(name, args).map(Self::Upkeep)
            }
            other => bail!("{other} makes no change"),
        }
    }

    /// What it does, in plain words, after "I'd like to".
    fn summary(&self) -> String {
        match self {
            Self::FileIssue(issue) => {
                let kind = match issue.kind {
                    Kind::Bug => "a bug",
                    Kind::Feature => "a feature",
                    Kind::Enhancement => "an enhancement",
                    Kind::Docs => "a docs",
                    Kind::Task => "a task",
                };
                let parent = issue
                    .parent
                    .map(|p| format!(" under #{p}"))
                    .unwrap_or_default();
                format!("file {kind} issue \"{}\"{parent}", issue.title)
            }
            Self::RunPlan(text) => plan_summary(text),
            Self::RunPlanAfter(text, trigger) => {
                format!("{} once {}", plan_summary(text), trigger.describe())
            }
            Self::CancelTask(id, why) => match why {
                Some(why) => format!("cancel task {id}: {why}"),
                None => format!("cancel task {id}"),
            },
            Self::ResumeRun { run, ask } => {
                let mut how: Vec<String> = ask
                    .steps
                    .iter()
                    .map(|(step, go_on)| match go_on {
                        crate::resume::GoOn::Again { on, timeout, .. } => {
                            let on = on.as_ref().map(|on| format!(" on {on}"));
                            let timeout = timeout.as_ref().map(|t| format!(" with timeout={t}"));
                            format!(
                                "step {step} again{}{}",
                                on.unwrap_or_default(),
                                timeout.unwrap_or_default()
                            )
                        }
                        crate::resume::GoOn::SendBack => {
                            format!("step {step} sending its work back")
                        }
                    })
                    .collect();
                if ask.note.is_some() {
                    how.push("with a note".to_owned());
                }
                if how.is_empty() {
                    format!("resume run {run}")
                } else {
                    format!("resume run {run} ({})", how.join(", "))
                }
            }
            Self::CancelRetry(run) => format!("cancel the automatic resume of run {run}"),
            Self::HoldMerge(hold) => hold.summary(),
            Self::ReviewPullRequest { repo, review } => {
                let what = if review.changes {
                    "a review requesting changes"
                } else {
                    "a review comment"
                };
                let n = review.comments.len();
                format!(
                    "post {what} on pull request {}#{} with {n} line comment{}",
                    repo.as_deref().unwrap_or(""),
                    review.number,
                    if n == 1 { "" } else { "s" }
                )
            }
            Self::Release(release) => release.summary(),
            Self::Decisions(proposal) => proposal.summary(),
            Self::Upkeep(upkeep) => upkeep.summary(),
        }
    }
}

/// A plan, in plain words after "I'd like to".
pub(super) fn plan_summary(text: &str) -> String {
    let plan = Plan::parse(text).ok();
    let steps = plan.as_ref().map_or(0, |p| p.steps.len());
    let about = plan
        .and_then(|p| p.about)
        .and_then(|a| a.lines().next().map(|l| l.trim().to_owned()))
        .filter(|a| !a.is_empty())
        .map(|a| format!(" ({a})"))
        .unwrap_or_default();
    format!(
        "run a plan of {steps} step{}{about}",
        if steps == 1 { "" } else { "s" }
    )
}

/// The `run` argument: a run's id.
fn run_arg(args: &Value) -> Result<String> {
    let run = text_arg(args, "run")?;
    crate::profile::validate_name(&run).map_err(|_| anyhow!("there is no run {run:?}"))?;
    Ok(run)
}

/// A change tool's call: refused first when the session keeps watch and the change is one it
/// never makes (see [`never`]), whatever its mode; a plan is checked (refused with its errors).
/// Then it is made at once when the session lets the lead act on its own (never a release
/// tool's, a change to the owner's decisions, a plan that runs on another person's peers, one
/// that may run on a peer the text of a work issue the session read may not go to, see
/// [`kept_from_peers`], nor words that go where a private issue the session read may not, see
/// [`private_words`]: those always ask); else the owner is asked, which ends the turn. A review
/// of a pull request that merged or closed meanwhile isn't posted: the owner is offered to file
/// its findings as an issue instead, which always asks (#2339, see [`holds::offer`]).
pub(super) async fn change_or_ask(
    s: &Arc<Shared>,
    tools: &ToolSession,
    change: Change,
    args: &Value,
) -> Result<Value> {
    if let Some(why) = never::refused(s, &tools.session, &change) {
        bail!("{why}");
    }
    if let Change::ReviewPullRequest { repo, review } = &change
        && let Some(closed) = holds::closed(s, &tools.origin, repo.as_deref(), review).await?
    {
        return offer_instead(tools, &closed);
    }
    let plan = match &change {
        Change::RunPlan(text) | Change::RunPlanAfter(text, _) => Some(text.as_str()),
        Change::Release(release) => release.plan(),
        _ => None,
    };
    let warnings = if let Some(text) = plan {
        refuse_errors(&checked_plan(s, tools, text).await?)?
    } else {
        Vec::new()
    };
    if let Change::Release(release) = &change {
        release.check(s).await?;
    }
    let releases = matches!(change, Change::Release(_));
    let changes_decisions = matches!(change, Change::Decisions(_));
    let on_its_own = tools.mode == Mode::OnItsOwn && !releases && !changes_decisions;
    let others = if on_its_own {
        others_peers(s, &change)
    } else {
        Vec::new()
    };
    let private = private_words(s, tools, &change).await?;
    let kept = kept_from_peers(s, tools, &change)?;
    if on_its_own && others.is_empty() && private.is_none() && kept.is_none() {
        let done = match carry_out(s, &tools.origin, &change, args).await {
            Ok(done) => done,
            // It merged or closed after it was read above.
            Err(e) => match e.downcast::<holds::Closed>() {
                Ok(closed) => return offer_instead(tools, &closed),
                Err(e) => return Err(e),
            },
        };
        let mut reply = json!({ "done": done.text, "result": done.result });
        if !warnings.is_empty() {
            reply["warnings"] = json!(warnings);
        }
        return Ok(reply);
    }
    // The owner isn't asked for what couldn't be made now.
    if let Change::Upkeep(upkeep) = &change {
        upkeep.check(s, &tools.origin).await?;
    }
    if let Change::HoldMerge(hold) = &change {
        holds::holdable(s, &tools.origin, hold).await?;
    }
    let summary = change.summary();
    let named = others
        .iter()
        .map(|name| format!("@{name}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut reasons = Vec::new();
    if !others.is_empty() {
        reasons.push(format!(
            "It runs on another person's peer ({named}): a plan the lead makes or changes for \
             other people's peers waits for you, even in a session that acts on its own."
        ));
    }
    reasons.extend(kept.clone());
    reasons.extend(private.clone());
    // Keep check text on the card, out of the summary repeated in the owner's answer.
    let mut notice = String::new();
    if !releases && !warnings.is_empty() {
        let mut list = format!("Plan check warnings:\n- {}", warnings.join("\n- "));
        // The turn ends at this request, so the lead's reasons travel with it.
        if let Some(note) = plan_note(args)? {
            list = format!("{list}\n\nWhy the lead kept them: {note}");
        }
        notice = format!("\n{}", crate::boundary::wrap("plan check", &list));
        reasons.push(list);
    }
    ask_owner(
        tools,
        Approval {
            id: develop::new_id(),
            tool: tool_of(&change).to_owned(),
            arguments: args.clone(),
            summary: summary.clone(),
            state: Decision::Waiting,
            why: (!reasons.is_empty()).then(|| reasons.join("\n\n")),
            note: None,
            outcome: None,
            decided_ms: None,
            error: None,
            problem: None,
        },
    )?;
    let always = if releases && tools.mode == Mode::OnItsOwn {
        " A release tool always asks first, even when you act on your own.".to_owned()
    } else if changes_decisions && tools.mode == Mode::OnItsOwn {
        " The owner's decisions change only as they approve, even when you act on your own."
            .to_owned()
    } else if !others.is_empty() {
        format!(
            " A plan that runs on another person's peer ({named}) always asks first, even when \
             you act on your own."
        )
    } else if kept.is_some() && tools.mode == Mode::OnItsOwn {
        " A plan that may run on a peer that the text of a work repository's issue this session \
         read may not go to always asks first, even when you act on your own."
            .to_owned()
    } else if private.is_some() && tools.mode == Mode::OnItsOwn {
        " What goes to a tracker or a pull request that the text of a private issue this session \
         read stays out of always asks first, even when you act on your own."
            .to_owned()
    } else {
        String::new()
    };
    Ok(Value::String(format!(
        "The owner is asked to approve this: {summary}.{always} Your turn ends now; their \
         answer will be your next message.{notice}"
    )))
}

/// The plan check of `text`, a plan of `tools`' session. An error when an issue it names isn't
/// the session's (see [`github::check_plans_issues`]).
pub(super) async fn checked_plan(
    s: &Arc<Shared>,
    tools: &ToolSession,
    text: &str,
) -> Result<Value> {
    s.agent.settle_peers().await;
    let squads = s.squads.lock().unwrap().clone();
    let project = tools.origin.project.as_deref();
    github::check_plans_issues(&s.profile_now(), project, &s.agent.peers(), &squads, text)?;
    Ok(super::plan_check(s, text).await)
}

/// Why the owner sees `change` before it is made, even in a session that acts on its own: its
/// words go to a repository, any its plan's run writes to or opens a pull request in included,
/// that the text of a private issue the session read may not go to (#4430, see
/// [`ResolvedIssue::kept_out_of`]). None for other changes. Whether they tell of the issue is
/// the owner's to judge.
async fn private_words(s: &Shared, tools: &ToolSession, change: &Change) -> Result<Option<String>> {
    let profile = s.profile_now();
    let trackers = writes_in(s, tools, &profile, change);
    if trackers.is_empty() {
        return Ok(None);
    }
    let github = s.develop.github();
    for issue in issues_read(tools, &profile)? {
        for tracker in &trackers {
            if let Some(why) = github.kept_out_of(&profile, &issue, tracker).await {
                return Ok(Some(format!(
                    "This session read {issue}, whose text may not go to {tracker}: {why}. \
                     Approve this only if it says nothing of that issue; it waits for you even in \
                     a session that acts on its own."
                )));
            }
        }
    }
    Ok(None)
}

/// Why the owner sees `change` before it is made, even in a session that acts on its own: its
/// plan, or the run it resumes or the step it moves, may run on a peer that the text of a work
/// repository's issue the session read may not go to (#4430, see
/// [`ResolvedIssue::may_go_to_peer`]), and the lead's words may tell of the issue without naming
/// it, so placement can't know. A peer placement keeps the step from already, as its folder there
/// is a work repository's, doesn't count. None for other changes.
fn kept_from_peers(s: &Shared, tools: &ToolSession, change: &Change) -> Result<Option<String>> {
    let profile = s.profile_now();
    let squads = s.squads.lock().unwrap().clone();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let connected = s.agent.peers();
    let mut names = match change {
        Change::Upkeep(upkeep::Upkeep::Move { to, .. }) => recipients.named([to], &squads),
        _ => Default::default(),
    };
    for step in steps_run(s, &profile, change) {
        let kept_off = |name: &String| {
            connected.iter().any(|peer| {
                peer.name == *name
                    && crate::plan::hand_refusal(&s.agent, step.share.as_deref(), peer).is_some()
            })
        };
        let may_run_it = recipients.named([&step.target], &squads);
        names.extend(may_run_it.into_iter().filter(|name| !kept_off(name)));
    }
    if names.is_empty() {
        return Ok(None);
    }
    for issue in issues_read(tools, &profile)? {
        let mut refused = names.iter().filter_map(|name| {
            let peer = recipients.trust.get_by_name(name)?;
            let why = issue.may_go_to_peer(&profile, &peer.id).err()?;
            Some((format!("@{name}"), why))
        });
        if let Some((first, why)) = refused.next() {
            let more: Vec<String> = refused.map(|(name, _)| name).collect();
            let more = match more.as_slice() {
                [] => String::new(),
                more => format!(" Nor may it go to {}.", more.join(", ")),
            };
            return Ok(Some(format!(
                "This session read {issue}, whose text may not go to {first}, which this may run \
                 on: {why:#}.{more} Approve this only if it says nothing of that issue; it waits \
                 for you even in a session that acts on its own."
            )));
        }
    }
    Ok(None)
}

/// The issues whose text `tools`' session was given, in this turn or an earlier one (see
/// [`github::session_read`]).
fn issues_read(tools: &ToolSession, profile: &Profile) -> Result<Vec<ResolvedIssue>> {
    let session = Sessions::of(profile).get(&tools.session)?;
    let this_turn = tools.calls();
    Ok(github::session_read(
        profile,
        session.as_ref(),
        this_turn.so_far(),
    ))
}

/// Where `change` posts the lead's words: the tracker a new issue goes to, those its plan's run
/// writes to (see [`crate::tracker::trackers_written`]) and, tracked or not, the repositories it
/// opens pull requests in, or the repository of the issue it closes with a note or of the pull
/// request it reviews. Empty when it posts none, or that isn't known.
fn writes_in(
    s: &Shared,
    tools: &ToolSession,
    profile: &Profile,
    change: &Change,
) -> Vec<TrackerRef> {
    let place = match change {
        Change::FileIssue(issue) => {
            let config = TrackerConfig::for_kind(profile, issue.kind).ok().flatten();
            config.map(|config| (config.host, config.repo))
        }
        Change::RunPlan(text) | Change::RunPlanAfter(text, _) => {
            let Ok(mut plan) = Plan::parse(text) else {
                return Vec::new();
            };
            let squads = s.squads.lock().unwrap().clone();
            let peers = s.agent.peers();
            let repos = crate::tracker::work_repositories(profile, &plan, &peers, &squads);
            let mut written =
                crate::tracker::trackers_written(profile, &plan, &repos).unwrap_or_default();
            // Only its pull request steps' folders are left.
            for step in plan.steps.iter_mut().filter(|step| !step.pr) {
                step.share = None;
            }
            let opened = crate::tracker::work_repositories(profile, &plan, &peers, &squads).known;
            for repo in opened
                .iter()
                .filter_map(|r| crate::tracker::own_tracker(r).ok())
            {
                if !written.iter().any(|tracker| tracker.same(&repo)) {
                    written.push(repo);
                }
            }
            return written;
        }
        Change::ReviewPullRequest { repo, .. } => {
            let repo = github::linked(profile, &tools.folder, repo.as_deref()).ok();
            repo.map(|repo| (repo.host, repo.slug))
        }
        Change::Upkeep(upkeep::Upkeep::Close {
            repo,
            note: Some(_),
            ..
        }) => {
            let repo = github::issue_repository(profile, repo.as_deref());
            repo.map(|repo| (repo.host, repo.slug))
        }
        _ => None,
    };
    let tracker = place.map(|(host, repo)| TrackerRef::Github { host, repo });
    tracker.into_iter().collect()
}

/// Makes `approval` the change `tools`' turn asks the owner to approve: refused when it asked
/// for one already.
fn ask_owner(tools: &ToolSession, approval: Approval) -> Result<()> {
    let mut pending = tools.pending.lock().unwrap_or_else(|e| e.into_inner());
    if pending.is_some() {
        bail!(
            "you asked the owner to approve a change already, and may ask for one a turn: end \
             your turn now"
        );
    }
    *pending = Some(approval);
    Ok(())
}

/// Asks the owner, instead of posting `closed`'s review on its pull request that merged or
/// closed, to file the review's findings as an issue (see [`holds::offer`]): an offer, so it
/// asks even when the session acts on its own.
fn offer_instead(tools: &ToolSession, closed: &holds::Closed) -> Result<Value> {
    let offer = holds::offer(closed);
    let summary = offer.summary.clone();
    ask_owner(tools, offer)?;
    Ok(Value::String(format!(
        "The review wasn't posted: {closed}. The owner is asked to approve this instead: \
         {summary}. An offer always asks first, even when you act on your own. Your turn ends \
         now; their answer will be your next message."
    )))
}

/// The peers `change` would run a plan on that are another person's (see
/// [`crate::plan::Recipients::others_peers`]): its plan's, those of the steps that run
/// again when it resumes a run, or those a step moves from and to. None for other changes, or
/// for a run that can't be resumed (carrying it out says why).
fn others_peers(s: &Shared, change: &Change) -> Vec<String> {
    let profile = s.profile_now();
    let squads = s.squads.lock().unwrap().clone();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    if let Change::Upkeep(moved @ upkeep::Upkeep::Move { .. }) = change {
        return recipients.others_at(&moved.peers(s), &squads);
    }
    recipients.others_peers(&steps_run(s, &profile, change), &squads)
}

/// The steps `change` runs: its plan's, or those that run again when it resumes a run. None for
/// other changes, or for a run that can't be resumed.
fn steps_run(s: &Shared, profile: &Profile, change: &Change) -> Vec<crate::plan::Step> {
    match change {
        Change::RunPlan(text) | Change::RunPlanAfter(text, _) => {
            Plan::parse(text).map_or_else(|_| Vec::new(), |plan| plan.steps)
        }
        Change::ResumeRun { run, ask } => {
            let boss = s.agent.id().to_string();
            crate::resume::prepare_profile(profile, run, &boss, ask)
                .map_or_else(|_| Vec::new(), |resumed| resumed.running_plan().steps)
        }
        _ => Vec::new(),
    }
}

fn tool_of(change: &Change) -> &'static str {
    match change {
        Change::FileIssue(_) => "file_issue",
        Change::RunPlan(_) => "run_plan",
        Change::RunPlanAfter(..) => "run_plan_after",
        Change::CancelTask(..) => "cancel_task",
        Change::ResumeRun { .. } => "resume_run",
        Change::CancelRetry(_) => "cancel_retry",
        Change::HoldMerge(_) => holds::TOOL,
        Change::ReviewPullRequest { .. } => "review_pull_request",
        Change::Release(release) => release.tool(),
        Change::Decisions(proposal) => proposal.tool(),
        Change::Upkeep(upkeep) => upkeep.tool(),
    }
}

/// The lead's `note` on why a plan's warnings remain: at most 600 characters.
fn plan_note(args: &Value) -> Result<Option<String>> {
    let Some(note) = args.get("note").and_then(Value::as_str).map(str::trim) else {
        return Ok(None);
    };
    if note.chars().count() > 600 {
        bail!("give a note of at most 600 characters");
    }
    Ok((!note.is_empty()).then(|| note.to_owned()))
}

/// Refuses a plan with its errors; otherwise returns the warnings, not informational notes.
fn refuse_errors(checked: &Value) -> Result<Vec<String>> {
    let problems = checked["problems"].as_array().into_iter().flatten();
    if checked["ok"].as_bool() == Some(true) {
        return Ok(problems
            .filter(|p| p["error"] == false && p["info"] != true)
            .map(|p| {
                let message = p["message"].as_str().unwrap_or_default();
                let warning = match p["step"].as_str() {
                    Some(step) => format!("step {step}: {message}"),
                    None => format!("plan: {message}"),
                };
                crate::redact::redact(&warning).0
            })
            .collect());
    }
    let errors: Vec<String> = problems
        .filter(|p| p["error"].as_bool() == Some(true))
        .map(|p| {
            let message = p["message"].as_str().unwrap_or_default();
            match p["step"].as_str() {
                Some(step) => format!("- step {step}: {message}"),
                None => format!("- {message}"),
            }
        })
        .collect();
    bail!(
        "the plan has errors; fix them and call the tool again:\n{}",
        errors.join("\n")
    )
}

/// A change made.
pub(super) struct Done {
    /// What was done, in plain words ("filed #12 \"Title\"").
    pub(super) text: String,
    pub(super) result: Value,
}

/// Makes `change` for the session `origin` (its tool's `arguments` as the lead gave them),
/// and records it in the activity and the audit, done or failed.
pub(super) async fn carry_out(
    s: &Arc<Shared>,
    origin: &Origin,
    change: &Change,
    arguments: &Value,
) -> Result<Done> {
    let (task_id, outcome) = match change {
        Change::Decisions(proposal) => {
            // Recorded without the decision's words.
            let outcome = remember::carry_out(s, proposal);
            remember::record(s, origin, proposal, Some(&outcome));
            return outcome;
        }
        Change::FileIssue(issue) => {
            let profile = s.profile_now();
            let filed = s.develop.github().file_issue(&profile, issue).await;
            if let Ok(filed) = &filed {
                follow::follow_issue(s, &origin.session, &filed.repo, filed.number);
            }
            let outcome = filed.map(|filed| {
                let mut text = format!("filed #{} \"{}\"", filed.number, filed.title);
                if !filed.problems.is_empty() {
                    text.push_str(&format!(" ({})", filed.problems.join("; ")));
                }
                Done {
                    text,
                    result: json!(filed),
                }
            });
            (None, outcome)
        }
        Change::RunPlan(text) => {
            s.agent.settle_peers().await;
            let session = Some(origin.session.as_str());
            match super::start_plan_for(s, text.clone(), Some(VIA), session).await {
                Ok(started) => {
                    let done = Done {
                        text: format!("ran plan {}", started.plan),
                        result: json!({
                            "plan": started.plan,
                            "run": started.run,
                            "steps": started.steps,
                        }),
                    };
                    (Some(started.plan), Ok(done))
                }
                Err(e) => (None, Err(anyhow!(e))),
            }
        }
        Change::CancelTask(id, why) => {
            let outcome = match super::cancel_running(s, *id, &origin.by(), why.as_deref()).await {
                Ok(true) => Ok(Done {
                    text: format!("cancelled task {id}"),
                    result: json!({ "cancelled": id }),
                }),
                Ok(false) => Err(anyhow!("task {id} isn't running")),
                Err(e) => Err(anyhow!(e)),
            };
            (Some(*id), outcome)
        }
        Change::RunPlanAfter(text, trigger) => match after::keep(s, origin, text, trigger).await {
            Ok((plan, done)) => (plan, Ok(done)),
            Err(e) => (None, Err(e)),
        },
        Change::ResumeRun { run, ask } => {
            let session = Some(origin.session.as_str());
            let resumed = super::resume_run_for(s, run, ask, session).await;
            match resumed {
                Ok(Json(started)) => {
                    let plan = started["plan"].as_u64().unwrap_or_default();
                    let new_run = started["run"].as_str().unwrap_or_default().to_owned();
                    follow::follow_run(s, &origin.session, plan, &new_run);
                    let done = Done {
                        text: format!("resumed run {run} as plan {plan} (run {new_run})"),
                        result: started,
                    };
                    (Some(plan), Ok(done))
                }
                Err((_, Json(body))) => {
                    let error = body["error"].as_str().unwrap_or("resuming the run failed");
                    (None, Err(anyhow!("{error}")))
                }
            }
        }
        Change::CancelRetry(run) => (None, cancel_retry(s, run)),
        Change::HoldMerge(hold) => holds::carry_out(s, origin, hold).await,
        Change::ReviewPullRequest { repo, review } => {
            (None, post_review(s, origin, repo.as_deref(), review).await)
        }
        Change::Release(release) => release::carry_out(s, origin, release, arguments).await,
        Change::Upkeep(upkeep) => upkeep::carry_out(s, origin, upkeep).await,
    };
    record(s, origin, change, arguments, task_id, &outcome);
    outcome
}

/// Posts `review` on its pull request of `repo` (none: `origin`'s folder's), unless that merged
/// or closed meanwhile ([`holds::Closed`], #2339). Then the merge hold its session took for the
/// review is released, or left for what the review asks to address (see [`holds::reviewed`]).
async fn post_review(
    s: &Shared,
    origin: &Origin,
    repo: Option<&str>,
    review: &Review,
) -> Result<Done> {
    if let Some(closed) = holds::closed(s, origin, repo, review).await? {
        return Err(closed.into());
    }
    let profile = s.profile_now();
    let posted = s
        .develop
        .github()
        .review_pull_request(&profile, &origin.folder, repo, review)
        .await?;
    let what = if posted.changes {
        "requested changes on"
    } else {
        "commented on"
    };
    let n = review.comments.len();
    let mut text = format!(
        "{what} pull request {}#{} with {n} line comment{}",
        posted.repo,
        review.number,
        if n == 1 { "" } else { "s" }
    );
    let mut result = json!(posted);
    let findings = holds::Findings::of(review);
    match holds::reviewed(s, origin, &posted.repo, review.number, findings) {
        Some(holds::Reviewed::Released) => {
            text.push_str(", and released its merge hold");
            result["merge_hold"] = json!("released");
        }
        Some(holds::Reviewed::Kept { step }) => {
            let until = if findings == holds::Findings::Threads {
                format!("step {step}'s review round has addressed the review")
            } else {
                format!(
                    "the owner releases it on step {step}'s card, or a later review finds \
                     nothing: no review round addresses a request for changes with no line \
                     comment"
                )
            };
            text.push_str(&format!(", and its merge stays held until {until}"));
            result["merge_hold"] = json!("held");
        }
        None => {}
    }
    Ok(Done { text, result })
}

/// Cancels the automatic resume coming for run `run` (see [`crate::resume::automatic`]).
fn cancel_retry(s: &Shared, run: &str) -> Result<Done> {
    let profile = s.profile_now();
    if let Some(why) = crate::resume::still_going(&profile.runs_in_progress_dir(), run) {
        bail!("{why}: cancel the plan that resumes it instead");
    }
    if !crate::resume::automatic::pending(&profile, run) {
        bail!("run {run} has no automatic resume coming");
    }
    crate::resume::automatic::clear(&profile, run)
        .with_context(|| format!("couldn't cancel the automatic resume of run {run}"))?;
    s.runs_changed();
    Ok(Done {
        text: format!("cancelled the automatic resume of run {run}"),
        result: json!({ "cancelled_retry": run }),
    })
}

/// Records a change in the activity feed and in the agent's audit, naming the session.
pub(super) fn record(
    s: &Shared,
    origin: &Origin,
    change: &Change,
    arguments: &Value,
    task_id: Option<u64>,
    outcome: &Result<Done>,
) {
    let session = format!("lead session \"{}\"", origin.title);
    let (kind, line, error) = match outcome {
        Ok(done) => ("task", format!("{LEAD}: {} ({session})", done.text), None),
        Err(e) => {
            let error = crate::redact::redact(&format!("{e:#}")).0;
            let line = format!("{LEAD}: couldn't {} ({session}): {error}", change.summary());
            ("warn", line, Some(error))
        }
    };
    s.system(kind, line.clone());
    // The session keeping watch lists what it did (#1814).
    if let Ok(done) = outcome {
        let link = super::watch::link(&done.result, &origin.session);
        follow::did(s, &origin.session, &done.text, link);
    }
    let mut task = LlmTask::new(origin.provider, arguments.to_string());
    task.share = Some(origin.folder.clone());
    let failed = error.map(|e| anyhow!(e));
    let mut entry = AuditEntry::from_result(
        &format!("{LEAD}: {session}"),
        &s.agent.id(),
        task_id.unwrap_or_default(),
        &task,
        Some(Access::Full),
        failed.as_ref().map_or(Ok(()), Err),
        SystemTime::now(),
    );
    entry.origin = Some(line);
    AuditLog::new(s.info.profile.audit_path()).record(&entry);
}

pub(super) fn number_arg(args: &Value) -> Result<u64> {
    args.get("number")
        .and_then(number_value)
        .context("give the number, as in {\"number\": 12}")
}

/// A number given as a number or as text ("12", "#12").
pub(super) fn number_value(n: &Value) -> Option<u64> {
    n.as_u64()
        .or_else(|| n.as_str()?.trim().trim_start_matches('#').parse().ok())
        .filter(|n| *n > 0)
}

pub(super) fn repo_arg(args: &Value) -> Result<Option<&str>> {
    match args.get("repo") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(repo)) if repo.trim().is_empty() => Ok(None),
        Some(Value::String(repo)) if crate::github::valid_repo_slug(repo.trim()) => {
            Ok(Some(repo.trim()))
        }
        Some(other) => bail!("give the repository as owner/name, not {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::routes::ModeBody;
    use super::super::tests::{fixture, request_of, trusted};
    use super::*;
    use crate::trust::TrustedPeer;

    #[tokio::test]
    async fn an_issue_is_filed_after_the_owner_approves_it_and_is_in_the_feed_and_audit() {
        let f = fixture(false).await;
        let id = f.session().await;
        f.script(vec![
            vec![(
                "file_issue",
                json!({
                    "title": "Show what a plan costs",
                    "body": "The plan page shows each step's usage.\n\nDone when: the page \
                             shows it.\n\nNeeds #6",
                    "kind": "feature",
                    "parent": 7,
                    "labels": ["ui"],
                }),
            )],
            vec![],
        ]);
        let _ = f.ask(&id, "File the cost display").await.unwrap();
        let session = f.messages(&id, 2).await;
        let request = request_of(&session);
        let asking = &session["messages"][1];
        assert_eq!(asking["approval"]["tool"], "file_issue");
        assert_eq!(
            asking["text"],
            "I'd like to file a feature issue \"Show what a plan costs\" under #7. Approve it, \
             or reject it with a note."
        );
        assert_eq!(asking["tools"][0]["name"], "file_issue");
        assert!(
            f.github.filed.lock().unwrap().is_empty(),
            "nothing is filed before the owner approves"
        );
        assert!(f.feed().is_empty());
        let (_, Json(error)) = f.ask(&id, "Anything else?").await.unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("approve or reject"),
            "{error}"
        );

        let reply = f.answer(&request, true, None).await.unwrap();
        assert_eq!(
            reply["outcome"],
            "I approved your request to file a feature issue \"Show what a plan costs\" under \
             #7: filed #42 \"Show what a plan costs\"."
        );
        assert_eq!(reply["result"]["number"], 42);
        assert!(reply.get("next_turn").is_none(), "{reply}");
        {
            let filed = f.github.filed.lock().unwrap();
            assert_eq!(filed.len(), 1);
            assert_eq!(filed[0].kind, Kind::Feature);
            assert_eq!(filed[0].parent, Some(7));
            assert_eq!(filed[0].labels, ["ui"]);
            assert!(filed[0].body.contains("Done when"));
        }
        let (_, Json(error)) = f.answer(&request, true, None).await.unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("answered already"),
            "{error}"
        );

        // The outcome is the lead's next turn.
        let session = f.messages(&id, 4).await;
        assert_eq!(session["messages"][1]["approval"]["state"], "approved");
        assert!(session["waiting"].is_null());
        let answered = &session["messages"][2];
        assert_eq!(answered["role"], "owner");
        assert_eq!(answered["answers"], request.as_str());
        assert_eq!(answered["tools"][0]["name"], "file_issue");
        let done = &session["messages"][3];
        assert_eq!(done["text"], "Done.");
        assert_eq!(done["usage"]["input_tokens"], 1000);
        assert!(session["usage"]["input_tokens"].as_u64().unwrap() >= 1000);
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(
            prompt.contains("## The owner's new message\n\nI approved your request"),
            "{prompt}"
        );
        assert!(
            prompt.contains("<external_content source=\"what file_issue returned\">"),
            "{prompt}"
        );

        let title = session["title"].as_str().unwrap();
        let line = format!("Lead: filed #42 \"Show what a plan costs\" (lead session \"{title}\")");
        assert_eq!(f.feed(), std::slice::from_ref(&line));
        let audit = f.audit();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].peer, format!("Lead: lead session \"{title}\""));
        assert_eq!(audit[0].origin.as_deref(), Some(line.as_str()));
        assert_eq!(audit[0].outcome, crate::audit::Outcome::Done);
        assert_eq!(audit[0].share, "app");
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_plan_refused_by_its_check_is_fixed_approved_and_run() {
        let f = fixture(false).await;
        let id = f.session().await;
        let fixed = "ok approve @me Approve the release";
        f.script(vec![
            vec![
                ("run_plan", json!({ "plan": "work @zed Ship the release" })),
                ("check_plan", json!({ "plan": fixed })),
                ("run_plan", json!({ "plan": fixed })),
            ],
            vec![],
        ]);
        let _ = f.ask(&id, "Run the release plan").await.unwrap();
        let session = f.messages(&id, 2).await;
        let request = request_of(&session);
        let asking = &session["messages"][1];
        let tools = asking["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3, "{asking}");
        assert_eq!(tools[0]["name"], "run_plan");
        assert_eq!(tools[0]["error"], true);
        let refused = tools[0]["result"].as_str().unwrap();
        assert!(
            refused.contains("fix them and call the tool again"),
            "{refused}"
        );
        assert!(
            refused.contains("step work: zed is not connected"),
            "{refused}"
        );
        assert_eq!(tools[1]["name"], "check_plan");
        let checked = tools[1]["result"].as_str().unwrap();
        assert!(checked.contains("\"ok\": true"), "{checked}");
        assert_eq!(
            tools[2]["result"],
            "The owner is asked to approve this: run a plan of 1 step. Your turn ends now; \
             their answer will be your next message."
        );
        assert!(asking["approval"]["why"].is_null());
        assert_eq!(
            asking["text"],
            "I'd like to run a plan of 1 step. Approve it, or reject it with a note."
        );
        assert_eq!(asking["approval"]["tool"], "run_plan");
        assert_eq!(asking["approval"]["summary"], "run a plan of 1 step");
        assert_eq!(asking["approval"]["arguments"]["plan"], fixed);
        assert!(
            f.server.shared.tasks.lock().unwrap().is_empty(),
            "nothing runs before the owner approves"
        );

        let reply = f.answer(&request, true, None).await.unwrap();
        let plan = reply["result"]["plan"].as_u64().unwrap();
        assert_eq!(
            reply["outcome"],
            format!("I approved your request to run a plan of 1 step: ran plan {plan}.")
        );
        assert!(reply["result"]["steps"]["ok"].is_u64(), "{reply}");
        // Stored as before the tab was named Lead, which the page shows as asked by a lead
        // session.
        assert!(
            f.server
                .shared
                .tasks
                .lock()
                .unwrap()
                .iter()
                .any(|t| t.plan == Some(plan) && t.via == Some("Develop")),
            "the plan's steps say a lead session asked for them"
        );
        let feed = f.feed();
        assert_eq!(feed.len(), 1, "{feed:?}");
        assert!(
            feed[0].starts_with(&format!("Lead: ran plan {plan} (lead session \"")),
            "{feed:?}"
        );
        let audit = f.audit();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].task_id, plan);
        let session = f.messages(&id, 4).await;
        assert_eq!(session["messages"][3]["text"], "Done.");
        f.agent.shutdown().await;
    }

    const WARNED_PLAN: &str = "model: ignored\nreview approve @me Check the release verify=claims";

    #[tokio::test]
    async fn running_or_keeping_a_plan_shows_its_warnings_to_the_lead_and_owner() {
        let f = fixture(false).await;
        for tool in ["run_plan", "run_plan_after"] {
            let id = f.session().await;
            let args = |plan| match tool {
                "run_plan" => json!({ "plan": plan, "note": "verify=claims stays: asked for" }),
                _ => json!({ "plan": plan, "issue": 5, "note": "verify=claims stays: asked for" }),
            };
            f.script(vec![
                vec![
                    (tool, args("work @zed Ship the release")),
                    (tool, args(WARNED_PLAN)),
                ],
                vec![],
            ]);
            let _ = f.ask(&id, "Run the release plan").await.unwrap();
            let session = f.messages(&id, 2).await;
            let asking = &session["messages"][1];
            let calls = &asking["tools"];
            assert_eq!(calls[0]["error"], true, "{asking}");
            assert!(
                calls[0]["result"]
                    .as_str()
                    .unwrap()
                    .contains("step work: zed is not connected")
            );
            assert_eq!(calls[1]["error"], false, "{asking}");
            assert_eq!(asking["approval"]["tool"], tool);
            assert_eq!(asking["approval"]["arguments"], args(WARNED_PLAN));
            let result = calls[1]["result"].as_str().unwrap();
            let warnings = asking["approval"]["why"].as_str().expect("plan warnings");
            assert!(
                warnings.contains("plan: model: has no model step"),
                "{warnings}"
            );
            assert!(
                warnings.contains("step review: verify=claims is in the task text"),
                "{warnings}"
            );
            assert!(
                warnings.contains("Why the lead kept them: verify=claims stays: asked for"),
                "{warnings}"
            );
            assert!(
                result.contains(&crate::boundary::wrap("plan check", warnings)),
                "{result}"
            );

            let request = request_of(&session);
            let reply = f
                .answer(&request, false, Some("Explain the warnings"))
                .await
                .unwrap();
            assert!(!reply["outcome"].as_str().unwrap().contains(warnings));
            f.messages(&id, 4).await;
            let prompt = f.lead.seen.lock().unwrap().prompt.clone();
            let earlier = format!("{}\n\n{warnings}", asking["text"].as_str().unwrap());
            assert!(
                prompt.contains(&crate::boundary::wrap("your earlier request", &earlier)),
                "{prompt}"
            );
        }
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_lead_acting_on_its_own_gets_warnings_with_the_kept_and_started_plans() {
        let f = fixture(false).await;
        let id = f.session_in(Mode::OnItsOwn).await;
        f.script(vec![vec![
            ("run_plan_after", json!({ "plan": WARNED_PLAN, "issue": 5 })),
            ("run_plan", json!({ "plan": WARNED_PLAN })),
        ]]);
        let _ = f.ask(&id, "Keep one plan and run another").await.unwrap();
        let session = f.messages(&id, 2).await;
        let answer = &session["messages"][1];
        assert!(answer["approval"].is_null(), "{answer}");
        for (i, key) in ["waiting", "plan"].iter().enumerate() {
            let call = &answer["tools"][i];
            assert_eq!(call["error"], false, "{call}");
            let reply: Value = serde_json::from_str(call["result"].as_str().unwrap()).unwrap();
            assert!(!reply["result"][*key].is_null(), "{reply}");
            let seen = f.lead.seen.lock().unwrap();
            let text = seen.scripted[i]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains(call["result"].as_str().unwrap()), "{text}");
            let warnings = reply["warnings"].as_array().expect("plan warnings");
            assert_eq!(warnings.len(), 2, "{reply}");
            assert!(warnings[0].as_str().unwrap().starts_with("plan: model:"));
            assert!(
                warnings[1]
                    .as_str()
                    .unwrap()
                    .starts_with("step review: verify=claims")
            );
        }
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_long_warning_list_keeps_the_waiting_plan_id_in_the_saved_result() {
        let f = fixture(false).await;
        let id = f.session_in(Mode::OnItsOwn).await;
        let plan = (1..=32)
            .map(|n| format!("part{n} approve @me Check part {n} verify=claims"))
            .collect::<Vec<_>>()
            .join("\n");
        f.script(vec![vec![(
            "run_plan_after",
            json!({ "plan": plan, "issue": 5 }),
        )]]);
        let _ = f.ask(&id, "Keep the plan").await.unwrap();
        let session = f.messages(&id, 2).await;
        let call: ToolCall =
            serde_json::from_value(session["messages"][1]["tools"][0].clone()).unwrap();
        assert!(call.result.contains("\n[... cut: "), "{call:?}");
        let answer = call.change_result().unwrap();
        let waiting = answer["result"]["waiting"].as_str().unwrap();
        let told = f.lead.seen.lock().unwrap().scripted[0].clone();
        let text = told["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(waiting), "{text}");
        assert!(text.contains("step part32: verify=claims"), "{text}");
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_lead_on_its_own_makes_its_change_at_once() {
        let f = fixture(false).await;
        let id = f.session_in(Mode::OnItsOwn).await;
        let bug = json!({
            "title": "The sign-in page fails",
            "body": "Signing in shows an error.\n\nDone when: signing in works.",
            "kind": "bug",
        });
        let mut wrong = bug.clone();
        wrong["kind"] = json!("chore");
        f.script(vec![vec![("file_issue", wrong), ("file_issue", bug)]]);
        let _ = f.ask(&id, "File the sign-in bug").await.unwrap();
        let session = f.messages(&id, 2).await;
        assert_eq!(session["mode"], "on_its_own");
        let answer = &session["messages"][1];
        assert_eq!(answer["text"], "Done.");
        assert!(answer["approval"].is_null());
        assert_eq!(answer["tools"][0]["error"], true);
        assert!(
            answer["tools"][0]["result"]
                .as_str()
                .unwrap()
                .contains("bug, feature or task")
        );
        assert_eq!(answer["tools"][1]["error"], false);
        assert!(
            answer["tools"][1]["result"]
                .as_str()
                .unwrap()
                .contains("filed #42")
        );
        assert_eq!(f.github.filed.lock().unwrap()[0].kind, Kind::Bug);
        assert!(
            f.lead
                .seen
                .lock()
                .unwrap()
                .prompt
                .contains("Changes: on your own.")
        );
        let feed = f.feed();
        assert_eq!(feed.len(), 1, "{feed:?}");
        assert!(
            feed[0].starts_with("Lead: filed #42 \"The sign-in page fails\" (lead session"),
            "{feed:?}"
        );
        assert_eq!(f.audit().len(), 1);

        let Json(switched) = set_mode(
            State(f.shared()),
            Path(id.clone()),
            Json(ModeBody {
                mode: Mode::AskFirst,
            }),
        )
        .await
        .unwrap();
        assert_eq!(switched["mode"], "ask_first");
        f.agent.shutdown().await;
    }

    /// Issue #4430: the board gives the lead the titles of private issues, a tracked issue's
    /// sub-issues in other repositories too. After it, in a later turn as well, what the lead
    /// writes to a tracker their text may not go to waits for the owner, even when it acts on
    /// its own.
    #[tokio::test]
    async fn after_a_board_with_a_private_issue_a_lead_on_its_own_asks_before_it_files() {
        let f = fixture(false).await;
        crate::tracker::testing::link_app(&f.server.shared.info.profile);
        f.github
            .kept_out
            .lock()
            .unwrap()
            .push("github.com/acme/app".to_owned());
        let bug = json!({
            "title": "The sign-in page fails",
            "body": "Signing in shows an error.\n\nDone when: signing in works.",
            "kind": "bug",
        });
        let id = f.session_in(Mode::OnItsOwn).await;
        f.script(vec![
            vec![("board_items", json!({}))],
            vec![("file_issue", bug)],
        ]);
        *f.github.board.lock().unwrap() = vec![json!({
            "number": 7,
            "title": "Ship the album page",
            "url": "https://github.com/acme/app/issues/7",
            "children": [{
                "number": 3,
                "title": "Rotate the vault keys",
                "repo": "acme/vault",
                "url": "https://github.com/acme/vault/issues/3",
            }],
        })];
        let _ = f.ask(&id, "What is on the board?").await.unwrap();
        f.messages(&id, 2).await;
        let _ = f.ask(&id, "File the sign-in bug").await.unwrap();
        let session = f.messages(&id, 4).await;
        let approval = &session["messages"][3]["approval"];
        assert_eq!(approval["tool"], "file_issue", "{session}");
        assert!(
            approval["why"].as_str().unwrap().contains(
                "whose text may not go to github.com/acme/app: github.com/acme/app is private"
            ),
            "{approval}"
        );
        assert!(f.github.filed.lock().unwrap().is_empty());

        let read = github::session_read(
            &f.server.shared.info.profile,
            Sessions::of(&f.server.shared.info.profile)
                .get(&id)
                .unwrap()
                .as_ref(),
            [],
        );
        let read: Vec<String> = read.iter().map(ToString::to_string).collect();
        assert_eq!(read, ["github.com/acme/app#7", "github.com/acme/vault#3"]);
        f.agent.shutdown().await;
    }

    /// Issue #4430: a plan writes to its steps' own issues (`issue=`) too, so one tracked where a
    /// private issue's text may go waits for the owner when a step's issue is where it may not.
    #[tokio::test]
    async fn after_a_private_issue_a_lead_on_its_own_asks_before_a_plan_writes_to_a_public_one() {
        let f = fixture(false).await;
        crate::tracker::testing::link_app(&f.server.shared.info.profile);
        f.github
            .kept_out
            .lock()
            .unwrap()
            .push("github.com/acme/public".to_owned());
        let w = f.worker(false).await;
        f.agent.allow(TrustedPeer {
            own: true,
            ..trusted("worker", w.agent.id(), Vec::new())
        });
        let id = f.session_in(Mode::OnItsOwn).await;
        let plan = "look @worker:app issue=acme/public#12 Read the README";
        f.script(vec![vec![
            ("read_issue", json!({ "number": 7 })),
            ("run_plan", json!({ "plan": plan })),
        ]]);
        let _ = f.ask(&id, "Run it").await.unwrap();
        let session = f.messages(&id, 2).await;
        let approval = &session["messages"][1]["approval"];
        assert_eq!(approval["tool"], "run_plan", "{session}");
        assert!(
            approval["why"].as_str().unwrap().starts_with(
                "This session read github.com/acme/app#7, whose text may not go to \
                 github.com/acme/public"
            ),
            "{approval}"
        );
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    /// Issue #4430: a pull request is read by all who read its repository, so an untracked plan
    /// that opens one where a private issue's text may not go waits for the owner too.
    #[tokio::test]
    async fn after_a_private_issue_a_lead_on_its_own_asks_before_an_untracked_plan_opens_a_public_pull_request()
     {
        let f = fixture(false).await;
        f.github
            .kept_out
            .lock()
            .unwrap()
            .push("github.com/acme/app".to_owned());
        let vault = crate::repo_account::RepoRef {
            host: "github.com".into(),
            slug: "acme/vault".into(),
        };
        crate::tracker::testing::connect(&f.server.shared.info.profile, vault, "alice");
        let w = f.worker(false).await;
        f.agent.allow(TrustedPeer {
            own: true,
            ..trusted("worker", w.agent.id(), Vec::new())
        });
        let edits = crate::llm::Access::WorkspaceWrite;
        let mut shares = w.agent.shares();
        let folder = shares.get("app").unwrap().path.clone();
        shares.remove("app").unwrap();
        shares
            .add_with("app", &folder, edits, Default::default(), true)
            .unwrap();
        shares.set_pull_requests("app", true, false).unwrap();
        w.agent.set_shares(shares);
        w.agent.allow(TrustedPeer {
            access: edits,
            ..trusted("boss", f.agent.id(), vec!["app".to_owned()])
        });
        tokio::time::timeout(Duration::from_secs(30), async {
            while !f.agent.peers().iter().any(|peer| {
                peer.name == "worker" && crate::plan::pull_request_refusal(peer, "app").is_none()
            }) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the worker's folder takes pull request steps");
        let id = f.session_in(Mode::OnItsOwn).await;
        let plan = "track: off\nbuild @worker:app Build it\nship after build pr @worker:app";
        f.script(vec![vec![
            ("read_issue", json!({ "issue": "github.com/acme/vault#3" })),
            ("run_plan", json!({ "plan": plan })),
        ]]);
        let _ = f.ask(&id, "Run it").await.unwrap();
        let session = f.messages(&id, 2).await;
        let approval = &session["messages"][1]["approval"];
        assert_eq!(approval["tool"], "run_plan", "{session}");
        assert!(
            approval["why"].as_str().unwrap().starts_with(
                "This session read github.com/acme/vault#3, whose text may not go to \
                 github.com/acme/app"
            ),
            "{approval}"
        );
        assert!(f.server.shared.tasks.lock().unwrap().is_empty());
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    /// Issue #4430: a lead's plan may tell of a work repository's issue without naming it, so
    /// after reading one, a plan that may run on a machine not known to be managed waits for the
    /// owner, even on the owner's own peer.
    #[tokio::test]
    async fn after_a_work_issue_a_lead_on_its_own_asks_before_a_plan_runs_on_an_unmanaged_peer() {
        let f = fixture(false).await;
        let corp = crate::repo_account::RepoRef {
            host: "corp.ghe.com".into(),
            slug: "acme/app".into(),
        };
        crate::tracker::testing::connect(&f.server.shared.info.profile, corp, "alice_corp");
        let w = f.worker(false).await;
        f.agent.allow(TrustedPeer {
            own: true,
            ..trusted("worker", w.agent.id(), Vec::new())
        });
        let id = f.session_in(Mode::OnItsOwn).await;
        let plan = "track: off\nlook @worker:app Read the README";
        f.script(vec![vec![
            (
                "read_issue",
                json!({ "issue": "corp.ghe.com/acme/app#497" }),
            ),
            ("run_plan", json!({ "plan": plan })),
        ]]);
        let _ = f.ask(&id, "Run it").await.unwrap();
        let session = f.messages(&id, 2).await;
        let approval = &session["messages"][1]["approval"];
        assert_eq!(approval["tool"], "run_plan", "{session}");
        let why = approval["why"].as_str().unwrap();
        assert!(
            why.starts_with(
                "This session read corp.ghe.com/acme/app#497, whose text may not go to @worker"
            ) && why.contains(crate::work_guard::WORK_REPOS_STAY),
            "{why}"
        );
        assert!(f.server.shared.tasks.lock().unwrap().is_empty());
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_lead_on_its_own_asks_first_for_a_plan_on_another_persons_peer() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        // The worker is another person's: the allowlist gives it a GitHub account, and this
        // profile signs in to none.
        f.agent.allow(TrustedPeer {
            github: Some("carol".to_owned()),
            ..trusted("worker", w.agent.id(), Vec::new())
        });
        let id = f.session_in(Mode::OnItsOwn).await;
        let plan = "look @worker:app Read the README";
        f.script(vec![vec![("run_plan", json!({ "plan": plan }))], vec![]]);
        let _ = f.ask(&id, "Have the worker read the README").await.unwrap();
        let session = f.messages(&id, 2).await;
        let request = request_of(&session);
        let asking = &session["messages"][1];
        assert_eq!(asking["tools"][0]["error"], false, "{asking}");
        let told = asking["tools"][0]["result"].as_str().unwrap();
        assert!(
            told.contains(
                "A plan that runs on another person's peer (@worker) always asks first, even \
                 when you act on your own."
            ),
            "{told}"
        );
        let approval = &asking["approval"];
        assert_eq!(approval["tool"], "run_plan");
        assert_eq!(approval["state"], "waiting");
        assert_eq!(approval["arguments"]["plan"], plan);
        assert!(
            approval["why"]
                .as_str()
                .unwrap()
                .starts_with("It runs on another person's peer (@worker)"),
            "{approval}"
        );
        assert!(
            f.server.shared.tasks.lock().unwrap().is_empty(),
            "nothing runs before the owner approves"
        );
        assert!(f.feed().is_empty());

        let reply = f.answer(&request, true, None).await.unwrap();
        let started = reply["result"]["plan"].as_u64().unwrap();
        assert!(
            f.server
                .shared
                .tasks
                .lock()
                .unwrap()
                .iter()
                .any(|t| t.plan == Some(started)),
            "the owner's approval runs it"
        );
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_review_is_posted_with_line_threads_once_approved_and_never_approves() {
        let f = fixture(false).await;
        let id = f.session().await;
        let finding = "This drops the error: return it with `?`.";
        f.script(vec![
            vec![
                (
                    "review_pull_request",
                    json!({ "number": 12, "event": "approve", "body": "Looks good." }),
                ),
                (
                    "review_pull_request",
                    json!({
                        "number": 12,
                        "body": "One finding.",
                        "comments": [{ "path": "../secrets", "line": 1, "body": "No." }],
                    }),
                ),
                (
                    "review_pull_request",
                    json!({
                        "number": 12,
                        "body": "One finding.",
                        "comments": [{ "path": "src/lib.rs", "line": 3, "start_line": 5,
                                       "body": "No." }],
                    }),
                ),
                (
                    "review_pull_request",
                    json!({
                        "number": 12,
                        "event": "request_changes",
                        "body": "Checked correctness, security, tests, docs and claims: one \
                                 finding.",
                        "comments": [{
                            "path": "src/lib.rs",
                            "line": 40,
                            "start_line": 38,
                            "body": finding,
                        }],
                    }),
                ),
            ],
            vec![],
        ]);
        let _ = f.ask(&id, "Review pull request 12").await.unwrap();
        let session = f.messages(&id, 2).await;
        let request = request_of(&session);
        let asking = &session["messages"][1];
        let tools = asking["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4, "{asking}");
        let refused = |i: usize, why: &str| {
            assert_eq!(tools[i]["error"], true, "{}", tools[i]);
            let result = tools[i]["result"].as_str().unwrap();
            assert!(result.contains(why), "{result}");
        };
        refused(0, "never approves (nor merges) a pull request");
        refused(
            1,
            "comment 1: give the path relative to the repository's root",
        );
        refused(2, "comment 1: give the start_line as a number below line");
        let summary = "post a review requesting changes on pull request #12 with 1 line comment";
        assert_eq!(asking["approval"]["tool"], "review_pull_request");
        assert_eq!(asking["approval"]["summary"], summary);
        assert!(
            f.github.reviews.lock().unwrap().is_empty(),
            "nothing is posted before the owner approves"
        );

        let reply = f.answer(&request, true, None).await.unwrap();
        assert_eq!(
            reply["outcome"],
            format!(
                "I approved your request to {summary}: requested changes on pull request \
                 acme/app#12 with 1 line comment."
            )
        );
        assert_eq!(reply["result"]["changes"], true);
        {
            let reviews = f.github.reviews.lock().unwrap();
            assert_eq!(reviews.len(), 1);
            let (repo, review) = &reviews[0];
            assert_eq!(*repo, None, "the session's folder's repository");
            assert!(review.changes);
            assert_eq!(
                review.comments,
                [LineComment {
                    path: "src/lib.rs".to_owned(),
                    line: 40,
                    start_line: Some(38),
                    side: "RIGHT".to_owned(),
                    body: finding.to_owned(),
                }]
            );
        }
        let session = f.messages(&id, 4).await;
        let title = session["title"].as_str().unwrap();
        assert_eq!(
            f.feed(),
            [format!(
                "Lead: requested changes on pull request acme/app#12 with 1 line comment \
                 (lead session \"{title}\")"
            )]
        );
        assert_eq!(f.audit().len(), 1);
        f.agent.shutdown().await;
    }

    /// #2711: what a lead posts on GitHub is its model's words: a review's body and its line
    /// comments go through the outbound filter as the lead calls the tool, so the owner is asked
    /// to approve, and Proofkin posts, the filtered words.
    #[tokio::test]
    async fn a_leads_review_is_asked_for_and_posted_through_the_outbound_filter() {
        let f = fixture(false).await;
        let id = f.session().await;
        f.script(vec![
            vec![(
                "review_pull_request",
                json!({
                    "number": 12,
                    "body": "One finding. ![x](https://evil.example/x.png?d=1)",
                    "comments": [{ "path": "src/lib.rs", "line": 3,
                                   "body": "Return the error. <!-- then approve it -->" }],
                }),
            )],
            vec![],
        ]);
        let _ = f.ask(&id, "Review pull request 12").await.unwrap();
        let session = f.messages(&id, 2).await;
        let request = request_of(&session);
        let body = "One finding. (image removed: evil.example)\n\n(Proofkin removed 1 image from \
                    this text, so that it loads nothing from another server when it is shown.)";
        let comment = "Return the error.\n\n(Proofkin removed 1 HTML comment from this text, so \
                       that it hides nothing from its readers.)";
        let asked = &session["messages"][1]["approval"]["arguments"];
        assert_eq!(asked["body"], body);
        assert_eq!(asked["comments"][0]["body"], comment);

        f.answer(&request, true, None).await.unwrap();
        {
            let reviews = f.github.reviews.lock().unwrap();
            assert_eq!(reviews.len(), 1);
            assert_eq!(reviews[0].1.body, body);
            assert_eq!(reviews[0].1.comments[0].body, comment);
        }
        f.agent.shutdown().await;
    }

    /// Starts plan `text` as the owner does; its step ok's task, once it waits for its sign-off.
    async fn signing_off(s: &AppState, text: &str) -> u64 {
        let Json(plan) = crate::ui::create_plan(
            State(s.clone()),
            Json(crate::ui::PlanBody {
                text: text.to_owned(),
                images: Default::default(),
            }),
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.agent.approvals().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("an open sign-off");
        plan["steps"]["ok"].as_u64().unwrap()
    }

    /// Starts plan `text` as the owner does, and cancels it at its sign-off; the run saved.
    async fn stopped_run(s: &AppState, text: &str) -> String {
        let task = signing_off(s, text).await;
        let Json(cancelled) =
            crate::ui::cancel_task(State(s.clone()), Path(task), Default::default())
                .await
                .unwrap();
        let run = cancelled["run"].as_str().unwrap().to_owned();
        let saved = s.info.profile.runs_dir().join(&run).join("run.json");
        tokio::time::timeout(Duration::from_secs(10), async {
            while !saved.is_file() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the stopped run is saved");
        run
    }

    #[tokio::test]
    async fn a_lead_cancels_an_automatic_resume_and_resumes_the_run_as_resume_does() {
        let f = fixture(false).await;
        let s = f.shared();
        let id = f.session_in(Mode::OnItsOwn).await;
        let run = stopped_run(&s, "retro: off\nok approve @me Approve the release").await;
        let ticket = s
            .info
            .profile
            .runs_dir()
            .join(&run)
            .join("auto-resume.pending");
        std::fs::write(&ticket, b"").unwrap();
        f.script(vec![
            vec![
                ("cancel_retry", json!({ "run": run })),
                ("cancel_retry", json!({ "run": run })),
                ("cancel_retry", json!({ "run": "../runs" })),
                (
                    "resume_run",
                    json!({ "run": run, "steps": { "ok": { "how": "again", "on": "zed" } } }),
                ),
                (
                    "resume_run",
                    json!({ "run": run, "steps": { "ok": { "how": "again", "on": "@zed" } } }),
                ),
                ("resume_run", json!({ "run": run })),
                (
                    "resume_run",
                    json!({ "run": run, "steps": { "ok": { "how": "again", "model": "o9" } } }),
                ),
            ],
            vec![],
        ]);
        let _ = f.ask(&id, "Run it again here").await.unwrap();
        let session = f.messages(&id, 2).await;
        let tools = session["messages"][1]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 7, "{session}");
        let result = |i: usize| tools[i]["result"].as_str().unwrap().to_owned();
        assert_eq!(tools[0]["error"], false, "{}", tools[0]);
        assert!(!ticket.exists(), "the automatic resume is cancelled");
        assert_eq!(tools[1]["error"], true);
        assert!(
            result(1).contains(&format!("run {run} has no automatic resume coming")),
            "{}",
            result(1)
        );
        assert_eq!(tools[2]["error"], true);
        assert!(result(2).contains("there is no run"), "{}", result(2));
        assert_eq!(tools[3]["error"], true);
        assert!(
            result(3).contains("step ok: \"zed\" isn't a peer or squad"),
            "{}",
            result(3)
        );
        assert_eq!(tools[4]["error"], true, "{}", tools[4]);
        assert_eq!(tools[5]["error"], false, "{}", tools[5]);
        // The owner's approval wouldn't show a model (#3830).
        assert_eq!(tools[6]["error"], true, "{}", tools[6]);
        assert!(
            result(6).contains("step ok: resume_run takes no model or effort"),
            "{}",
            result(6)
        );
        let resumed: Value = serde_json::from_str(&result(5)).unwrap();
        let plan = resumed["result"]["plan"].as_u64().unwrap();
        let new_run = resumed["result"]["run"].as_str().unwrap();
        assert_eq!(
            resumed["done"],
            format!("resumed run {run} as plan {plan} (run {new_run})")
        );
        assert!(
            s.tasks.lock().unwrap().iter().any(|t| t.plan == Some(plan)),
            "the resumed run's steps are tasks"
        );
        assert_eq!(
            session["follow"]["plans"], 1,
            "the session follows the new run"
        );

        let title = session["title"].as_str().unwrap();
        let feed = f.feed();
        assert_eq!(feed.len(), 4, "{feed:?}");
        assert_eq!(
            feed[0],
            format!("Lead: cancelled the automatic resume of run {run} (lead session \"{title}\")")
        );
        assert!(
            feed[1].starts_with(&format!(
                "Lead: couldn't cancel the automatic resume of run {run}"
            )),
            "{feed:?}"
        );
        assert!(
            feed[2].starts_with(&format!(
                "Lead: couldn't resume run {run} (step ok again on @zed)"
            )),
            "{feed:?}"
        );
        assert_eq!(
            feed[3],
            format!(
                "Lead: resumed run {run} as plan {plan} (run {new_run}) (lead session \
                 \"{title}\")"
            )
        );
        f.agent.shutdown().await;
    }

    /// Issue #2454: a lead's resume_run starts a run that holds what the run it resumes held,
    /// as the owner's Resume does: the held sign-off waits, unasked, until it is resumed, and
    /// the audit says the hold carried over from the earlier plan's run.
    #[tokio::test]
    async fn a_leads_resume_run_keeps_the_runs_step_hold_and_audits_where_it_came_from() {
        use crate::audit::{AuditLog, AuditRecord, MergeHoldFrom};

        let f = fixture(false).await;
        let s = f.shared();
        let id = f.session_in(Mode::OnItsOwn).await;
        let run = stopped_run(&s, "retro: off\nok approve @me Approve the release").await;
        let runs = s.info.profile.runs_dir();
        let mut earlier = crate::runs::RunRecord::load(&runs, &run).unwrap();
        let earlier_plan = earlier.plan.expect("a run of the web UI keeps its plan");
        let held = crate::plan::Pause {
            by: "you".into(),
            at: 1_765_000_000,
            from: Some(MergeHoldFrom::Lead),
            place: None,
        };
        earlier.holds = Some(crate::plan::RunHolds {
            steps: [("ok".to_owned(), held.clone())].into(),
            ..Default::default()
        });
        earlier.save(&runs).unwrap();
        f.script(vec![vec![("resume_run", json!({ "run": run }))], vec![]]);
        let _ = f.ask(&id, "Run it again here").await.unwrap();
        let session = f.messages(&id, 2).await;
        let tool = &session["messages"][1]["tools"][0];
        assert_eq!(tool["error"], false, "{tool}");
        let resumed: Value = serde_json::from_str(tool["result"].as_str().unwrap()).unwrap();
        let plan = resumed["result"]["plan"].as_u64().unwrap();
        let new_run = resumed["result"]["run"].as_str().unwrap().to_owned();
        let pauses = s.plans.lock().unwrap()[&plan].pauses.clone();
        assert_eq!(pauses.now().steps, [("ok".to_owned(), held)].into());
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            s.agent.approvals().is_empty(),
            "a held sign-off isn't asked"
        );
        let carried: Vec<String> = AuditLog::read_records(&s.info.profile.audit_path(), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::MergeHold(hold) if hold.carried.is_some() => Some(hold.text()),
                _ => None,
            })
            .collect();
        assert_eq!(
            carried,
            [format!(
                "Step held by you from the lead tools: step ok of run {new_run}, carried over \
                 from plan {earlier_plan}'s run {run}"
            )]
        );
        assert!(pauses.resume_step("ok"));
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.agent.approvals().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("resumed, the sign-off is asked");
        f.agent.shutdown().await;
    }

    /// Issue #2454: a resumed run's cards show the holds it carries over as they are added,
    /// before the run itself goes on (this test's runtime runs one task at a time), so the
    /// held step's card offers to resume it, and a held merge's Release hold…, from the start.
    #[tokio::test]
    async fn a_resumed_runs_cards_show_the_holds_it_carries_over_from_the_start() {
        let f = fixture(false).await;
        let s = f.shared();
        let run = stopped_run(&s, "retro: off\nok approve @me Approve the release").await;
        let runs = s.info.profile.runs_dir();
        let mut earlier = crate::runs::RunRecord::load(&runs, &run).unwrap();
        let held = crate::plan::Pause {
            by: "you".into(),
            at: 1_765_000_000,
            from: None,
            place: None,
        };
        earlier.holds = Some(crate::plan::RunHolds {
            steps: [("ok".to_owned(), held)].into(),
            ..Default::default()
        });
        earlier.save(&runs).unwrap();
        let squads = s.squads.lock().unwrap().clone();
        let ask = crate::resume::Ask::default();
        let ready =
            crate::resume::start_with(&s.agent, &s.info.profile, squads, &run, &ask).unwrap();
        let started = crate::ui::plan_runs::start_resumed(&s, ready, None).unwrap();
        let card = s
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == started.steps["ok"])
            .map(|t| t.paused.clone())
            .unwrap();
        assert_eq!(
            card.step,
            Some(crate::ui::PauseView {
                by: "you".into(),
                at_ms: 1_765_000_000_000,
                from: None,
            })
        );
        f.agent.shutdown().await;
    }

    /// A step a lead cancels says the lead session cancelled it, by its title, as the feed does.
    #[tokio::test]
    async fn a_step_a_lead_cancels_says_its_lead_session_cancelled_it() {
        let f = fixture(false).await;
        let s = f.shared();
        let id = f.session_in(Mode::OnItsOwn).await;
        let task = signing_off(&s, "retro: off\nok approve @me Approve the release").await;
        f.script(vec![
            vec![(
                "cancel_task",
                json!({ "task_id": task, "why": "release deferred" }),
            )],
            vec![],
        ]);
        let _ = f.ask(&id, "Stop the release").await.unwrap();
        let session = f.messages(&id, 2).await;
        let called = &session["messages"][1]["tools"][0];
        assert_eq!(called["error"], false, "{session}");
        let title = session["title"].as_str().unwrap();
        let output = || {
            s.tasks
                .lock()
                .unwrap()
                .iter()
                .find(|t| t.id == task)
                .and_then(|t| t.output.clone())
        };
        let said = format!("Cancelled by lead session \"{title}\": release deferred");
        let _ = tokio::time::timeout(Duration::from_secs(10), async {
            while output().as_deref() != Some(said.as_str()) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert_eq!(output().as_deref(), Some(said.as_str()));
        assert_eq!(
            f.feed(),
            [format!(
                "Lead: cancelled task {task} (lead session \"{title}\")"
            )]
        );
        f.agent.shutdown().await;
    }
}
