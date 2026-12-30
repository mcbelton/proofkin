//! What a run tracked in Azure Boards writes there: its work item's and its Tasks' titles and
//! descriptions, and the comments in their discussions. Azure Boards keeps them as HTML: what
//! Proofkin writes is escaped, with its own `**bold**` and `` `code` `` words as on GitHub, and
//! redacted as everything posted on GitHub is (see [`scrub`]). And what the plan drafter reads
//! there of a work item, as plain text (see [`for_draft`]).

use super::*;

/// Appends `c` to `html`, escaped.
fn push_escaped(html: &mut String, c: char) {
    match c {
        '&' => html.push_str("&amp;"),
        '<' => html.push_str("&lt;"),
        '>' => html.push_str("&gt;"),
        '"' => html.push_str("&quot;"),
        '\'' => html.push_str("&#39;"),
        c => html.push(c),
    }
}

/// `text` as HTML text, escaped.
pub(super) fn escape(text: &str) -> String {
    let mut html = String::with_capacity(text.len());
    for c in text.chars() {
        push_escaped(&mut html, c);
    }
    html
}

/// Words as HTML: escaped, `**bold**` and `` `code` `` as on GitHub, and their line breaks
/// kept. Every tag it opens, it closes.
pub(super) fn words(text: &str) -> String {
    let mut html = String::with_capacity(text.len());
    let (mut bold, mut code) = (false, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => {
                html.push_str(if code { "</code>" } else { "<code>" });
                code = !code;
            }
            '*' if !code && chars.peek() == Some(&'*') => {
                chars.next();
                html.push_str(if bold { "</b>" } else { "<b>" });
                bold = !bold;
            }
            '\n' => html.push_str("<br>"),
            c => push_escaped(&mut html, c),
        }
    }
    if code {
        html.push_str("</code>");
    }
    if bold {
        html.push_str("</b>");
    }
    html
}

/// `text` as a paragraph of [`words`].
fn para(text: &str) -> String {
    format!("<p>{}</p>", words(text))
}

/// `text`, as written, in a block of its own.
fn block(text: &str) -> String {
    format!("<pre>{}</pre>", escape(text.trim_end()))
}

/// A link to `url`, reading `text`.
fn link(url: &str, text: &str) -> String {
    format!("<a href=\"{}\">{}</a>", escape(url), escape(text))
}

/// A run's work item's description: whose run it is, the plan's description (`about:`), what
/// it must prove and its steps, as the run's GitHub issue says them (see [`run_body`]).
pub(super) fn run_description(
    plan: &Plan,
    run_id: &str,
    agent: &str,
    plan_id: Option<u64>,
    hide: bool,
) -> String {
    let html = para(&format!(
        "**{agent}**'s {}, tracked by Proofkin: each step is a Task under this work item, and \
         its state follows the step.",
        run_name(plan_id, run_id)
    ));
    html + &run_parts(plan, hide)
}

/// What a work item the plan names (`track: ado:…#N`) says when its run starts: which run works
/// on it, that it keeps its state, then what the run's own work item's description would say
/// (see [`run_description`]).
pub(super) fn works_on(
    plan: &Plan,
    run_id: &str,
    agent: &str,
    plan_id: Option<u64>,
    hide: bool,
) -> String {
    let html = para(&format!(
        "▶️ **{agent}**'s {} works on this work item, tracked by Proofkin: each step is a Task \
         under it, whose state follows the step. This work item keeps its state.",
        run_name(plan_id, run_id)
    ));
    html + &run_parts(plan, hide)
}

/// The plan's description (`about:`), what it must prove and its steps.
fn run_parts(plan: &Plan, hide: bool) -> String {
    let mut html = String::new();
    if let Some(about) = &plan.about {
        html += &para("**About**");
        html += &format!("<p>{}</p>", words(safe(about, MAX_TEXT).trim_end()));
    }
    if !plan.claims.is_empty() {
        html += &para("**What it must prove**");
        html += "<ul>";
        for claim in &plan.claims {
            let text = safe(&claim.text, 500).replace(['\r', '\n'], " ");
            html += &format!("<li>{}</li>", words(&format!("`{}`: {text}", claim.id)));
        }
        html += "</ul>";
    }
    html += &para("**Steps**");
    html += "<ul>";
    for step in &plan.steps {
        let after = if step.after.is_empty() {
            String::new()
        } else {
            format!(" (after {})", step.after.join(", "))
        };
        let title = safe(&step_title(step, hide), 200).replace('`', "'");
        html += &format!(
            "<li>{}</li>",
            words(&format!(
                "`{}`{after} `{}`: {title}",
                step.id,
                runs_on(step, None)
            ))
        );
    }
    html += "</ul>";
    html
}

/// Who does `step`, in a sentence (`target`: where it runs, as its plan says it).
fn doer(step: &Step, target: &str) -> String {
    if step.approve {
        if step.target == Target::Peer("me".into()) {
            "The plan's owner signs it off.".to_owned()
        } else {
            format!("{target} signs it off.")
        }
    } else if step.team.is_some() {
        format!("{target}'s team does it.")
    } else if step.pr {
        format!(
            "{target} opens the pull request with the work before it there, then waits until it \
             is merged."
        )
    } else if step.is_workiq() {
        "Proofkin asks Microsoft 365 (Work IQ) for it; the answer is cited context, never proof."
            .to_owned()
    } else if matches!(step.target, Target::Squad(_)) {
        format!("A member of squad {target} does it with {}.", step.provider)
    } else {
        format!("{target} does it with {}.", step.provider)
    }
}

/// A step's Task's description: whose step it is, who does it, its instructions (unless they
/// stay off: `hide`) and what it checks, as the step's GitHub issue says them (see
/// [`step_body`]).
pub(super) fn task_description(
    step: &Step,
    run_id: &str,
    agent: &str,
    plan_id: Option<u64>,
    hide: bool,
) -> String {
    let target = format!(
        "`{}{}`",
        step.target,
        step.share
            .as_deref()
            .map(|folder| format!(":{folder}"))
            .unwrap_or_default()
    );
    let mut html = para(&format!(
        "Step `{}` of **{agent}**'s {}. {}",
        step.id,
        run_name(plan_id, run_id),
        doer(step, &target)
    ));
    html += &if hide {
        para(&format!(
            "Its instructions are kept off Azure Boards: **{agent}**'s run record has them."
        ))
    } else {
        block(&safe(step.own_text(), MAX_TEXT))
    };
    let list = |items: &[String]| {
        items
            .iter()
            .map(|item| format!("`{item}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut facts = Vec::new();
    if !step.checks.is_empty() {
        facts.push(format!(
            "Checks: {}{}",
            list(&step.checks),
            step.task_attempts()
                .filter(|a| *a > 1)
                .map(|a| format!(" (up to {a} attempts)"))
                .unwrap_or_default()
        ));
    }
    if !step.claims.is_empty() {
        facts.push(format!("Proves: {}", list(&step.claims)));
    }
    if !step.after.is_empty() {
        facts.push(format!("After: {}", list(&step.after)));
    }
    if let Some((first, others)) = step.apply.split_first() {
        facts.push(if others.is_empty() {
            format!("Starts from the work of `{first}`")
        } else {
            format!(
                "Starts from the work of `{first}`, with that of {} merged onto it",
                others
                    .iter()
                    .map(|o| format!("`{o}`"))
                    .collect::<Vec<_>>()
                    .join(" and ")
            )
        });
    }
    if let Some(secs) = step.timeout {
        facts.push(format!("Time limit: {}", crate::plan::timeout_text(secs)));
    }
    if !facts.is_empty() {
        html += "<ul>";
        for fact in facts {
            html += &format!("<li>{}</li>", words(&fact));
        }
        html += "</ul>";
    }
    html + &para("Proofkin keeps this Task's state in step with the run.")
}

/// What a Task's discussion says when `who` starts its step `step` of run `run` (as
/// [`run_name`] says it).
pub(super) fn started(step: &Step, who: &str, run: &str) -> String {
    para(&format!(
        "▶️ **{}** works on step `{}` of {run}.",
        safe(who, 100),
        step.id
    ))
}

/// What a done step's Task says, as its GitHub sub-issue does (see [`done_comment`]): who did
/// it, its evidence, whether its work waits for a pull request (`waits`) or the Task is closed
/// (in state `closed`), and its result, which stays off Azure Boards when it may hold
/// Microsoft 365 content (`kept_by`: the agent whose run record has it).
pub(super) struct Done<'a> {
    pub(super) step: &'a Step,
    pub(super) who: &'a str,
    pub(super) output: &'a str,
    pub(super) evidence: Option<&'a Evidence>,
    pub(super) verified: bool,
    pub(super) run: &'a str,
    pub(super) run_id: &'a str,
    pub(super) model: Option<&'a str>,
    pub(super) note: Option<&'a str>,
    pub(super) kept_by: Option<&'a str>,
    pub(super) waits: bool,
    pub(super) closed: &'a str,
}

impl Done<'_> {
    pub(super) fn html(&self) -> String {
        let step = self.step;
        let who = safe(self.who, 100);
        let run = self.run;
        if step.approve {
            let mut html = para(&format!(
                "✅ **{who}** signed off step `{}` of {run}. This Task is {}.",
                step.id, self.closed
            ));
            let note = self.output.trim();
            if !note.is_empty() {
                html += &block(&safe(note, MAX_RESULT));
            }
            return html;
        }
        let mut html = para(&format!(
            "✅ **{who}** did step `{}` of {run}{}.",
            step.id,
            with_model(self.model)
        ));
        if let Some(note) = self.note {
            html += &para(&format!("Note: {}.", safe(note, 500)));
        }
        if let Some(e) = self.evidence {
            html += &para(&evidence_line(e, self.verified, true));
        }
        let commit = self
            .evidence
            .and_then(|e| e.git.as_ref().map(|git| (e, git)))
            .filter(|(_, git)| git.commit.is_some());
        let pull = step.pr.then(|| pull_result(self.output)).flatten();
        html += &match (pull, commit) {
            (Some((number, url, merged)), _) => {
                let pull = link(&url, &format!("Pull request #{number}"));
                let said = if merged {
                    format!(
                        "merged: this Task is {}, as are the Tasks of the work it carried.",
                        self.closed
                    )
                } else {
                    "was closed without being merged: this Task stays open.".to_owned()
                };
                format!("<p>{pull} {}</p>", words(&said))
            }
            (None, Some((e, git))) if self.waits => para(&format!(
                "Its commit `{}` ({} file{}) is on branch `{}` in **{who}**'s folder `{}`: this \
                 Task is closed once a pull request with it merges.",
                git.commit
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .take(12)
                    .collect::<String>(),
                git.files.len(),
                plural(git.files.len()),
                git.branch,
                e.share.as_deref().unwrap_or("?")
            )),
            _ => para(&format!(
                "It changed no files, so this Task is {}.",
                self.closed
            )),
        };
        html += &match self.kept_by {
            Some(agent) => para(&format!(
                "Its result may hold Microsoft 365 content, so it stays off Azure Boards: it is \
                 in run `{}`'s record with **{agent}**.",
                self.run_id
            )),
            None => para("Result:") + &block(&safe(self.output, MAX_RESULT)),
        };
        html
    }
}

/// What a failed step's Task says, as its GitHub sub-issue does (see [`failed_comment`]): it
/// is back to state `back`, and why it failed stays off Azure Boards when it may hold
/// Microsoft 365 content (`kept_by`).
pub(super) struct Failed<'a> {
    pub(super) step: &'a Step,
    pub(super) who: Option<&'a str>,
    pub(super) error: &'a str,
    pub(super) evidence: Option<&'a Evidence>,
    pub(super) verified: bool,
    pub(super) run: &'a str,
    pub(super) run_id: &'a str,
    pub(super) model: Option<&'a str>,
    pub(super) kept_by: Option<&'a str>,
    pub(super) back: &'a str,
}

impl Failed<'_> {
    pub(super) fn html(&self) -> String {
        let (step, run, back) = (self.step, self.run, self.back);
        let who = self.who.map(|who| safe(who, 100));
        let mut html = if step.approve {
            para(&format!(
                "❌ Step `{}` of {run} wasn't signed off{}. This Task is back to {back}.",
                step.id,
                who.map(|who| format!(" by **{who}**")).unwrap_or_default()
            ))
        } else {
            para(&format!(
                "❌ Step `{}` of {run} failed{}{}. This Task is back to {back}.",
                step.id,
                who.map(|who| format!(" on **{who}**")).unwrap_or_default(),
                with_model(self.model)
            ))
        };
        if let Some(e) = self.evidence {
            html += &para(&evidence_line(e, self.verified, false));
        }
        html += &match self.kept_by {
            Some(agent) => para(&format!(
                "Why may hold Microsoft 365 content, so it stays off Azure Boards: it is in run \
                 `{}`'s record with **{agent}**.",
                self.run_id
            )),
            None => para("Why:") + &block(&safe(self.error, MAX_RESULT)),
        };
        html
    }
}

/// What a skipped step's Task says: why, and that it is back to state `back`.
pub(super) fn skipped(step: &Step, run: &str, reason: &str, back: &str) -> String {
    para(&format!(
        "⏭️ Step `{}` of {run} was skipped: {}. This Task is back to {back}.",
        step.id,
        safe(reason, 500)
    ))
}

/// What a cancelled step's Task says: who cancelled it, and that it is back to state `back`.
pub(super) fn cancelled(step: &Step, run: &str, by: &str, back: &str) -> String {
    para(&format!(
        "Step `{}` of {run} was cancelled by {}. This Task is back to {back}.",
        step.id,
        safe(by, 100)
    ))
}

/// What the Task of step `step` says as it closes (to state `closed`) once pull request
/// `number` (at `url`) with its work merged.
pub(super) fn merged(step: &str, number: u64, url: &str, closed: &str) -> String {
    format!(
        "<p>✅ {} {}</p>",
        link(url, &format!("Pull request #{number}")),
        words(&format!(
            "with the work of step `{step}` merged, so this Task is {closed}."
        ))
    )
}

/// What the run's work item says when `run` (as [`run_name_first`] says it) of `agent`
/// resumes stopped run `resumes` (as [`run_name`] says it) on it and its Tasks.
pub(super) fn resumed(run: &str, agent: &str, resumes: &str) -> String {
    para(&format!(
        "🔁 {run} of **{agent}** resumes {resumes}, which stopped: the steps that finished \
         there are reused as they ended, and the others run again on their Tasks."
    ))
}

/// How the comment that says why `run` (as [`run_name_first`] says it) left its Tasks starts.
pub(super) fn left_lead(run: &str) -> String {
    format!("{run} ended without finishing")
}

/// What the work item `run`'s plan names says once it is closed, in state `closed`, and the open
/// Tasks `tasks` the run made go to `left`.
pub(super) fn left(
    run: &str,
    closed: &str,
    tasks: &[IssueRef],
    left: &super::closing::Left,
) -> String {
    let named: Vec<String> = tasks
        .iter()
        .map(|task| link(&task.url, &format!("Task #{}", task.number)))
        .collect();
    let (made, their) = if tasks.len() == 1 {
        ("Task it made that was still open is", "its")
    } else {
        ("Tasks it made that were still open are", "their")
    };
    let not_done = if left.removed {
        String::new()
    } else {
        format!(", though {their} work wasn't done: a Task has no state for that here")
    };
    format!(
        "<p>⏹️ {} {}.</p>",
        words(&format!(
            "{}, and this work item is {closed}, so what it left won't be done. The {made} set \
             to {}{not_done}.",
            left_lead(run),
            left.state
        )),
        named.join(", ")
    )
}

/// How the run's work item ends (see [`summary`]).
pub(super) enum Ending {
    /// Every Task is closed: the work item is resolved, to this state.
    Resolved(String),
    /// The run passed, but these Tasks (step, ID) wait for pull requests: the work item stays
    /// in this state until they close.
    Waiting(String, Vec<(String, u64)>),
    /// The run didn't pass: the work item is back to this state.
    Back(String),
    /// The work item is the one the plan names (`track:`, this reference): it keeps its state.
    Kept(String),
}

/// The run's summary on its work item, as the run's GitHub issue gets it (see
/// [`run_comment`]): its verdict, the run it resumed, its claims, each step with its Task and
/// pull request, where its evidence is, and how the work item ends. `owner` names an
/// approval's `you`.
pub(super) fn summary(
    run: &RunRecord,
    tasks: &BTreeMap<String, IssueRef>,
    owner: &str,
    ending: &Ending,
) -> String {
    let mut html = format!(
        "<p>{} {} of <b>{}</b> ended: <b>{}</b>.",
        if run.passed() { "✅" } else { "🏁" },
        words(&run_name_first(run.plan, &run.id)),
        escape(&run.boss),
        escape(&run.verdict_line())
    );
    if let Some(earlier) = &run.resumes {
        html += "<br>";
        html += &words(&format!(
            "It resumed {}: the steps that finished there were reused as they ended.",
            run_name(run.resumes_plan, earlier)
        ));
    }
    html += "</p>";
    let results = run.claim_results();
    if !results.is_empty() {
        html += "<table><tr><th>Claim</th><th>Statement</th><th>Verdict</th></tr>";
        for result in &results {
            html += &format!(
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                escape(&result.claim.id),
                escape(&safe(&result.claim.text, 300).replace(['\r', '\n'], " ")),
                escape(result.verdict.label())
            );
        }
        html += "</table>";
    }
    html += "<ul>";
    for ended in &run.steps {
        let state = match &ended.state {
            StepState::Done { peer, .. } if peer == "you" => format!("done by {owner}"),
            StepState::Done { peer, .. } => format!("done by {peer}"),
            StepState::Failed { .. } => "failed".to_owned(),
            StepState::Skipped { .. } => "skipped".to_owned(),
            StepState::Cancelled { by, .. } => format!("cancelled by {}", safe(by, 100)),
            _ => "unfinished".to_owned(),
        };
        let mut line = format!(
            "{}: {}",
            words(&format!("`{}`", ended.step.id)),
            escape(&state)
        );
        if let Some(task) = tasks.get(&ended.step.id) {
            line += &format!(", {}", link(&task.url, &format!("Task #{}", task.number)));
        }
        if let StepState::Done { output, .. } = &ended.state
            && ended.step.pr
            && let Some((number, url, merged)) = pull_result(output)
        {
            line += &format!(
                ", {} {}",
                link(&url, &format!("pull request #{number}")),
                if merged {
                    "merged"
                } else {
                    "closed without being merged"
                }
            );
        }
        html += &format!("<li>{line}</li>");
    }
    html += "</ul>";
    html += &para(&format!(
        "Its evidence is with **{}**: `proofkin runs verify {}` re-checks every signature.",
        run.boss, run.id
    ));
    html += &match ending {
        Ending::Resolved(state) => para(&format!(
            "Every step is done, so this work item is {state}."
        )),
        Ending::Waiting(state, open) => {
            let named: Vec<String> = open
                .iter()
                .map(|(step, id)| format!("Task #{id} (step `{step}`)"))
                .collect();
            let (wait, their) = if open.len() == 1 {
                ("waits", "its")
            } else {
                ("wait", "their")
            };
            para(&format!(
                "This work item stays {state} until its Tasks close: {} still {wait} for a pull \
                 request with {their} work.",
                named.join(", ")
            ))
        }
        Ending::Back(state) => para(&format!("This work item is back to {state}.")),
        Ending::Kept(named) => para(&format!(
            "This work item keeps its state: a run resolves only a work item it made, and this \
             one was named with `track: {named}`, so it may hold other work."
        )),
    };
    html
}

/// Azure Boards' `text` of a multi-line field or a comment as plain text: its HTML's tags taken
/// out and its entities written out (see [`crate::workiq::changes::html_text`]), without empty
/// lines; Markdown (`markdown`) stays as written.
pub(super) fn plain(text: &str, markdown: bool) -> String {
    if markdown {
        return text.trim().to_owned();
    }
    crate::workiq::changes::html_text(text)
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the plan drafter reads of work item `id` of `project`, as az showed it (`shown`), with
/// the comments in its discussion (`comments`, oldest first, of `total`): its title, then its
/// description, acceptance criteria and discussion as plain text (see [`plain`]), each comment
/// with who wrote it and when. People wrote it: it is redacted and cut as an issue's text is
/// (see [`read_text`]), and the drafter reads it as external content. The Inbox's assigned-work
/// handler reads a work item so too (see [`crate::inbox::actions::assigned_work`]).
pub(crate) fn for_draft(
    project: &BoardsProject,
    id: u64,
    shown: &Value,
    comments: &[Value],
    total: usize,
) -> String {
    let fields = &shown["fields"];
    // A multi-line field, and a comment, are HTML unless Azure Boards says they are Markdown.
    let markdown = |format: &Value| {
        format
            .as_str()
            .is_some_and(|format| format.eq_ignore_ascii_case("markdown"))
    };
    let title = fields["System.Title"].as_str().unwrap_or_default().trim();
    let mut text = format!("{project}#{id} {title}");
    for (field, heading) in [
        ("System.Description", "Description"),
        (
            "Microsoft.VSTS.Common.AcceptanceCriteria",
            "Acceptance criteria",
        ),
    ] {
        let format = &shown["multilineFieldsFormat"][field];
        let said = fields[field]
            .as_str()
            .map(|said| plain(said, markdown(format)))
            .unwrap_or_default();
        if !said.is_empty() {
            text += &format!("\n\n{heading}:\n{said}");
        }
    }
    let discussion: Vec<String> = comments
        .iter()
        .filter_map(|comment| {
            let said = plain(comment["text"].as_str()?, markdown(&comment["format"]));
            let by = &comment["createdBy"];
            let who = by["displayName"]
                .as_str()
                .or_else(|| by["uniqueName"].as_str())
                .unwrap_or("someone");
            let when = comment["createdDate"]
                .as_str()
                .and_then(|date| date.get(..10))
                .map(|day| format!(" on {day}"))
                .unwrap_or_default();
            (!said.is_empty()).then(|| format!("{who}{when}:\n{said}"))
        })
        .collect();
    if !discussion.is_empty() {
        text += "\n\nDiscussion, oldest first:\n";
        text += &discussion.join("\n\n");
    }
    if total > comments.len() {
        text += &format!(
            "\n\n[... {} more comments are in its discussion]",
            total - comments.len()
        );
    }
    read_text(&text, "work item", &project.item_url(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_on_azure_boards_is_escaped_and_proofkins_own_words_keep_their_marks() {
        assert_eq!(
            words("**boss** ran `a<b>` & <script>\nnext 'one'"),
            "<b>boss</b> ran <code>a&lt;b&gt;</code> &amp; &lt;script&gt;<br>next &#39;one&#39;"
        );
        // Marks inside code stay as written, and whatever is left open is closed.
        assert_eq!(
            words("`**x**` **open `code"),
            "<code>**x**</code> <b>open <code>code</code></b>"
        );
        assert_eq!(
            block("<img src=x onerror=alert(1)>\n"),
            "<pre>&lt;img src=x onerror=alert(1)&gt;</pre>"
        );
        assert_eq!(
            link("https://x.test/?a=\"b\"", "#1 <b>"),
            "<a href=\"https://x.test/?a=&quot;b&quot;\">#1 &lt;b&gt;</a>"
        );
    }
}
