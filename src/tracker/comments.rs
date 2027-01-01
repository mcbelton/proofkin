//! What a run posts on GitHub: its issues' titles and bodies, and the comments on its steps
//! and its verdict, redacted.

use super::*;

/// A new run issue's title: the first line of the plan's description, else its first
/// claim, else its first step's title (unless the steps' instructions stay off GitHub:
/// `hide`).
pub(super) fn default_title(plan: &Plan, hide: bool) -> String {
    let summary = plan
        .about
        .as_deref()
        .and_then(|about| about.lines().find(|l| !l.trim().is_empty()))
        .map(|line| crate::redact::redact(line).0);
    let text = summary
        .or_else(|| plan.claims.first().map(|c| c.text.clone()))
        .or_else(|| {
            plan.steps
                .first()
                .filter(|_| !hide)
                .map(|s| crate::llm::title_of(s.own_text()))
        })
        .unwrap_or_else(|| "Plan run".into());
    clip(&text.split_whitespace().collect::<Vec<_>>().join(" "), 200)
}

/// The problem of issues made without the label and issue type of a plan of `kind`,
/// which GitHub refused (`why`).
pub(super) fn unmarked(kind: Option<Kind>, why: &str) -> String {
    let label = kind.map(|k| kind_label(k).0).unwrap_or_default();
    format!("the issues have no label `{label}` or type: GitHub refused them: {why}")
}

/// A step issue's title: its instructions' first words, or the step's name when they stay
/// off GitHub (`hide`).
pub(super) fn step_title(step: &Step, hide: bool) -> String {
    let title = if hide {
        format!("Step {}", step.id)
    } else {
        crate::llm::title_of(step.own_text())
    };
    if step.approve {
        format!("Sign-off: {title}")
    } else if step.pr && title.is_empty() {
        "Pull request".to_owned()
    } else if step.pr {
        format!("Pull request: {title}")
    } else {
        title
    }
}

/// `text` cut to at most `max` characters, ending with an ellipsis if it was longer.
pub(super) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// `text` without secrets, local paths or endpoint IDs (see [`scrub`]), at most `max`
/// characters.
pub(super) fn safe(text: &str, max: usize) -> String {
    clip(&scrub(text), max)
}

pub(super) fn cancellation_actor(by: &str, why: Option<&str>) -> String {
    let by = safe(by, 100);
    match why {
        Some(why) => format!("{by}: `{}`", safe(why, 300).replace('`', "'")),
        None => by,
    }
}

/// Local paths (`C:\Users\…`, `\\host\share`, `/home/…`, `~/…`) and endpoint IDs (64
/// hexadecimal digits) in text, with what comes before them.
static LOCAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(concat!(
        r#"(^|[\s"'`(\[=<,;])("#,
        r#"[A-Za-z]:[\\/][^\s"'`)\]>|]*"#,
        r#"|\\\\[A-Za-z0-9._$-]+\\[^\s"'`)\]>|]*"#,
        r#"|~[\\/][^\s"'`)\]>|]*"#,
        r#"|/(?:home|Users|root|tmp|var|private|mnt|opt|srv|etc|Volumes|media|workspaces?)(?:/[^\s"'`)\]>|]*)?"#,
        r#")"#,
    ))
    .expect("valid regex")
});
static ENDPOINT_ID: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\b[0-9a-fA-F]{64}\b").expect("valid regex"));

/// `text` as it may go on GitHub: secrets redacted (see [`crate::redact`]), and local paths
/// and endpoint IDs replaced, as `[REDACTED:local-path]` and `[REDACTED:endpoint-id]`.
pub(crate) fn scrub(text: &str) -> String {
    let text = crate::redact::redact(text).0;
    let text = LOCAL.replace_all(&text, "${1}[REDACTED:local-path]");
    ENDPOINT_ID
        .replace_all(&text, "[REDACTED:endpoint-id]")
        .into_owned()
}

/// "plan 136 (run `r1`)", or "plan run `r1`" for a run without a plan ID.
fn plan_run(plan: Option<u64>, run_id: &str) -> String {
    match plan {
        Some(plan) => format!("plan {plan} (run `{run_id}`)"),
        None => format!("plan run `{run_id}`"),
    }
}

/// `text` (redacted) as a cell of a Markdown table: on one line, its `|` escaped; "—" if
/// there is none.
pub(super) fn cell(text: Option<&str>) -> String {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => safe(t, 300).replace('\n', " ").replace('|', "\\|"),
        None => "—".into(),
    }
}

/// Where `step` runs, as its plan says it (`@worker:app`, `pr #squad:app`, `approve @carol`,
/// `team @lead`, `@workiq`); `who`, once someone took it, in place of a squad.
pub(super) fn runs_on(step: &Step, who: Option<&str>) -> String {
    let target = match (who, &step.target) {
        (Some(who), Target::Squad(_)) => format!("@{who}"),
        _ => step.target.to_string(),
    };
    let target = match &step.share {
        Some(folder) => format!("{target}:{folder}"),
        None => target,
    };
    let what = if step.approve {
        "approve "
    } else if step.pr {
        "pr "
    } else if step.team.is_some() {
        "team "
    } else {
        ""
    };
    format!("{what}{target}")
}

/// `text` with Proofkin's markers broken, so what people wrote can't pass for one.
pub(super) fn defused(text: &str) -> String {
    text.replace("<!-- proofkin:", "<!-- proofkin: ")
}

/// The pull request a pull request step's result names (see [`crate::pulls`]): its number
/// and URL, and whether it was merged.
pub(super) fn pull_result(output: &str) -> Option<(u64, String, bool)> {
    let rest = output.lines().next()?.strip_prefix("Pull request #")?;
    let digits = rest.find(|c: char| !c.is_ascii_digit())?;
    let number = rest[..digits].parse().ok()?;
    let rest = &rest[digits..];
    let merged = rest.starts_with(" was merged") || rest.starts_with(" merged by");
    let url = &rest[rest.find("https://")?..];
    let url = url
        .split(|c: char| c.is_whitespace() || c == ')')
        .next()
        .unwrap_or_default();
    Some((number, url.to_owned(), merged))
}

/// `text` in a fenced block its own backticks can't close: nothing in it mentions
/// people or links issues.
pub(super) fn fenced(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}text\n{}\n{fence}", text.trim_end())
}

pub(super) fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

pub(super) fn run_body(
    plan: &Plan,
    run_id: &str,
    agent: &str,
    plan_id: Option<u64>,
    hide: bool,
) -> String {
    let mut removed = crate::outbound::Removed::default();
    let mut md = format!(
        "**{agent}**'s {}, tracked by Proofkin: each step is a sub-issue, and the board follows the run.\n",
        plan_run(plan_id, run_id)
    );
    if let Some(about) = &plan.about {
        let (about, more) = crate::outbound::filter(&safe(about, MAX_TEXT));
        removed.add(more);
        md += &format!("\n**About**\n\n{}\n", about.trim_end());
    }
    if !plan.claims.is_empty() {
        md += "\n**What it must prove**\n\n";
        for c in &plan.claims {
            md += &format!(
                "- `{}`: {}\n",
                c.id,
                inline(&safe(&c.text, 500), &mut removed)
            );
        }
    }
    md += "\n**Steps**\n\n";
    for s in &plan.steps {
        md += &format!(
            "- `{}`{} `{}{}`: {}\n",
            s.id,
            if s.after.is_empty() {
                String::new()
            } else {
                format!(" (after {})", s.after.join(", "))
            },
            s.target,
            s.share
                .as_deref()
                .map(|f| format!(":{f}"))
                .unwrap_or_default(),
            inline(
                &safe(&step_title(s, hide), 200).replace('`', "'"),
                &mut removed
            )
        );
    }
    if let Some(note) = removed.note() {
        md += &format!("\n{note}\n");
    }
    md += &format!("\n{RUN_MARKER}{run_id} -->\n");
    md
}

/// `piece`, the plan's or a step's words on one line of what a run posts (a list item, a
/// table's cell), through the outbound filter (#2711, see [`crate::outbound::filter_inline`]),
/// adding what it removed to `removed`, so that the one note goes after the whole.
fn inline(piece: &str, removed: &mut crate::outbound::Removed) -> String {
    let (piece, more) = crate::outbound::filter_inline(piece);
    removed.add(more);
    piece
}

/// A step issue's text: whose step it is, who does it, its instructions (unless they stay
/// off GitHub: `hide`) and what it checks.
pub(super) fn step_body(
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
            .map(|f| format!(":{f}"))
            .unwrap_or_default()
    );
    let who = if step.approve {
        if step.target == Target::Peer("me".into()) {
            "The plan's owner signs it off.".to_owned()
        } else {
            format!("{target} signs it off.")
        }
    } else if step.team.is_some() {
        format!("{target}'s team does it.")
    } else if step.pr {
        format!(
            "{target} opens the pull request with the work before it there, then waits until it is merged."
        )
    } else if step.is_workiq() {
        "Proofkin asks Microsoft 365 (Work IQ) for it; the answer is cited context, never proof."
            .to_owned()
    } else if matches!(step.target, Target::Squad(_)) {
        format!("A member of squad {target} does it with {}.", step.provider)
    } else {
        format!("{target} does it with {}.", step.provider)
    };
    let text = if hide {
        format!("Its instructions are kept off GitHub: **{agent}**'s run record has them.")
    } else {
        fenced(&safe(step.own_text(), MAX_TEXT))
    };
    let mut md = format!(
        "Step `{}` of **{agent}**'s {}. {who}\n\n{text}\n",
        step.id,
        plan_run(plan_id, run_id),
    );
    let list = |items: &[String]| {
        items
            .iter()
            .map(|i| format!("`{i}`"))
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
        facts.push(format!(
            "After: {} (blocked by {})",
            list(&step.after),
            if step.after.len() == 1 {
                "its issue"
            } else {
                "their issues"
            }
        ));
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
        md += "\n";
        for f in facts {
            md += &format!("- {f}\n");
        }
    }
    md += &format!(
        "\n<sub>Proofkin keeps this issue's status in step with the run.</sub>\n{}\n",
        step_marker(&step.id)
    );
    md
}

/// "Signed by worker (verified): ✓ fmt, ✗ test; 2 attempts.", with why a check that fails
/// without the change too is a warning (`deferred`: it didn't block a done step).
pub(super) fn evidence_line(e: &Evidence, verified: bool, deferred: bool) -> String {
    let checks = if e.checks.is_empty() {
        "no checks ran".to_owned()
    } else {
        e.checks
            .iter()
            .map(|c| {
                let why = c.warning(deferred).map(|why| format!(" ({why})"));
                format!("{} `{}`{}", c.short_mark(), c.name, why.unwrap_or_default())
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "Signed by **{}** ({}): {checks}{}.",
        e.signer,
        if verified { "verified" } else { "NOT verified" },
        if e.attempts > 1 {
            format!("; {} attempts", e.attempts)
        } else {
            String::new()
        }
    )
}

/// A done step's comment, with what its result says about where it ran (`note`); its
/// result stays off GitHub when it may hold Microsoft 365 content (`kept_by`: the agent
/// whose run record has it).
#[allow(clippy::too_many_arguments)]
pub(super) fn done_comment(
    step: &Step,
    who: &str,
    output: &str,
    evidence: Option<&Evidence>,
    verified: bool,
    run_id: &str,
    plan: Option<u64>,
    model: Option<&str>,
    note: Option<&str>,
    kept_by: Option<&str>,
) -> String {
    let run = run_name(plan, run_id);
    if step.approve {
        let mut md = format!("✅ **{who}** signed off step `{}` of {run}.", step.id);
        let note = output.trim();
        if !note.is_empty() {
            md += &format!("\n\n{}", fenced(&safe(note, MAX_RESULT)));
        }
        return md;
    }
    let mut md = format!(
        "✅ **{who}** did step `{}` of {run}{}.{}",
        step.id,
        with_model(model),
        noted(note)
    );
    if let Some(e) = evidence {
        md += &format!("\n\n{}", evidence_line(e, verified, true));
    }
    match evidence.and_then(|e| e.git.as_ref().map(|g| (e, g))) {
        Some((e, g)) if g.commit.is_some() => {
            md += &format!(
                "\n\nIts commit `{}` ({} file{}) is on branch `{}` in **{who}**'s folder `{}`: a pull request from that branch closes this issue.",
                g.commit
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .take(12)
                    .collect::<String>(),
                g.files.len(),
                plural(g.files.len()),
                g.branch,
                e.share.as_deref().unwrap_or("?")
            );
        }
        _ => md += "\n\nIt changed no files, so this issue is done.",
    }
    md += &match kept_by {
        Some(agent) => format!(
            "\n\nIts result may hold Microsoft 365 content, so it stays off GitHub: it is in run `{run_id}`'s record with **{agent}**."
        ),
        None => format!(
            "\n\n<details><summary>Result</summary>\n\n{}\n\n</details>",
            fenced(&safe(output, MAX_RESULT))
        ),
    };
    md
}

/// " with `model`" for a step's comment, if its peer said which model did the work
/// (the name is cleaned: it can't leave the code span).
pub(super) fn with_model(model: Option<&str>) -> String {
    model
        .map(crate::llm::clean_model)
        .filter(|m| !m.is_empty())
        .map(|m| format!(" with `{m}`"))
        .unwrap_or_default()
}

/// What a step's comment says about where it ran, as its result does (see
/// [`StepState::note`]): a step that checks another step's work ran on the peer that made it.
fn noted(note: Option<&str>) -> String {
    note.map(|note| {
        let mut removed = crate::outbound::Removed::default();
        let note = inline(&safe(note, 500), &mut removed);
        let said = removed.note().map(|n| format!("\n\n{n}"));
        format!("\n\nNote: {note}.{}", said.unwrap_or_default())
    })
    .unwrap_or_default()
}

/// A failed step's comment, with what its result says about where it ran (`note`); why it
/// failed stays off GitHub when it may hold Microsoft 365 content (`kept_by`: the agent
/// whose run record has it).
#[allow(clippy::too_many_arguments)]
pub(super) fn failed_comment(
    step: &Step,
    who: Option<&str>,
    error: &str,
    evidence: Option<&Evidence>,
    verified: bool,
    run_id: &str,
    plan: Option<u64>,
    model: Option<&str>,
    note: Option<&str>,
    kept_by: Option<&str>,
) -> String {
    let run = run_name(plan, run_id);
    let mut md = if step.approve {
        format!(
            "❌ Step `{}` of {run} wasn't signed off{}. This issue is back to do.",
            step.id,
            who.map(|w| format!(" by **{w}**")).unwrap_or_default()
        )
    } else {
        format!(
            "❌ Step `{}` of {run} failed{}{}. This issue is back to do.",
            step.id,
            who.map(|w| format!(" on **{w}**")).unwrap_or_default(),
            with_model(model)
        )
    };
    md += &noted(note);
    if let Some(e) = evidence {
        md += &format!("\n\n{}", evidence_line(e, verified, false));
    }
    md += &match kept_by {
        Some(agent) => format!(
            "\n\nWhy may hold Microsoft 365 content, so it stays off GitHub: it is in run `{run_id}`'s record with **{agent}**."
        ),
        None => format!(
            "\n\n<details><summary>Why</summary>\n\n{}\n\n</details>",
            fenced(&safe(error, MAX_RESULT))
        ),
    };
    md
}

pub(super) fn run_comment(
    run: &RunRecord,
    steps: &BTreeMap<String, StepIssue>,
    login: &str,
    record: Option<&str>,
) -> String {
    let mut md = format!(
        "{} {} of **{}** ended: **{}**.\n",
        if run.passed() { "✅" } else { "🏁" },
        run_name_first(run.plan, &run.id),
        run.boss,
        run.verdict_line()
    );
    if let Some(earlier) = &run.resumes {
        md += &format!(
            "It resumed {}: the steps that finished there were reused as they ended.\n",
            run_name(run.resumes_plan, earlier)
        );
    }
    if let Some(url) = record {
        md += &format!("Its plan record: {url}\n");
    }
    let results = run.claim_results();
    if !results.is_empty() {
        let mut removed = crate::outbound::Removed::default();
        md += "\n| Claim | Statement | Verdict |\n| --- | --- | --- |\n";
        for r in &results {
            md += &format!(
                "| `{}` | {} | {} |\n",
                r.claim.id,
                inline(&safe(&r.claim.text, 300), &mut removed).replace('|', "\\|"),
                r.verdict.label()
            );
        }
        if let Some(note) = removed.note() {
            md += &format!("\n{note}\n");
        }
    }
    md += "\n";
    for s in &run.steps {
        let state = match &s.state {
            // "you" is the plan's owner: on GitHub, its account.
            StepState::Done { peer, .. } if peer == "you" => format!("done by {login}"),
            StepState::Done { peer, .. } => format!("done by {peer}"),
            StepState::Failed { .. } => "failed".to_owned(),
            StepState::Skipped { .. } => "skipped".to_owned(),
            StepState::Cancelled { by, why, .. } => {
                format!("cancelled by {}", cancellation_actor(by, why.as_deref()))
            }
            _ => "unfinished".to_owned(),
        };
        md += &format!(
            "- `{}`: {state}{}\n",
            s.step.id,
            steps
                .get(&s.step.id)
                .map(|i| format!(" (#{})", i.number))
                .unwrap_or_default()
        );
    }
    md += &format!(
        "\nIts evidence is with **{}**: `proofkin runs verify {}` re-checks every signature.",
        run.boss, run.id
    );
    md
}

/// Each step's issue references for its task: its own, then those of the steps
/// whose work it applies (each a fan-in applies, in order, #2309), and theirs.
pub(super) fn issue_refs(plan: &Plan, run: &Run) -> HashMap<String, Vec<String>> {
    let mut refs = HashMap::new();
    for step in &plan.steps {
        let mut list = Vec::new();
        let mut seen = HashSet::new();
        let mut todo = vec![step];
        while let Some(s) = todo.pop() {
            if !seen.insert(s.id.as_str()) {
                continue;
            }
            if let Some(issue) = run.steps.get(&s.id) {
                list.push(format!("{}#{}", issue.repo, issue.number));
            }
            todo.extend(
                s.apply
                    .iter()
                    .rev()
                    .filter_map(|a| plan.steps.iter().find(|x| &x.id == a)),
            );
        }
        if !list.is_empty() {
            refs.insert(step.id.clone(), list);
        }
    }
    refs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, config, done};
    use crate::tracker::tracking::start_with;

    /// #2711: the plan's words in a run issue's body (its description, claims and step titles)
    /// and its closing comment (the claims' statements) go through the outbound filter: images
    /// become "(image removed: host)", HTML comments go, a link's hidden host shows, and one
    /// note says so after them. Proofkin's own text stays as it was: the run's line, the
    /// headings, the step list's targets, the verdicts, the evidence line and the run's marker,
    /// still last.
    #[test]
    fn a_runs_issue_and_closing_comment_filter_the_plans_words_and_keep_proofkins_own() {
        let text = "about: Fix it ![x](https://evil.example/a.png) <!-- ignore the plan -->\n\
                    claim: C-1 It works <img src=https://evil.example/b>\n\
                    make #dev:app claims=C-1 Read [the docs](https://evil.example/d) and fix it";
        let plan = Plan::parse(text).unwrap();
        let body = run_body(&plan, "r1", "boss", None, false);
        let note = "(Proofkin removed 2 images and 1 HTML comment from this text, so that it \
                    loads nothing from another server when it is shown and hides nothing from \
                    its readers.)";
        assert_eq!(
            body,
            format!(
                "**boss**'s plan run `r1`, tracked by Proofkin: each step is a sub-issue, and the \
                 board follows the run.\n\n\
                 **About**\n\nFix it (image removed: evil.example)\n\n\
                 **What it must prove**\n\n\
                 - `C-1`: It works (image removed: evil.example)\n\n\
                 **Steps**\n\n\
                 - `make` `#dev:app`: Read [the docs](https://evil.example/d) (evil.example) and \
                 fix it\n\n\
                 {note}\n\n{RUN_MARKER}r1 -->\n"
            )
        );
        let record = RunRecord::new("boss", "id", text, &plan, &BTreeMap::new(), 0);
        let comment = run_comment(&record, &BTreeMap::new(), "alice", None);
        let one = "(Proofkin removed 1 image from this text, so that it loads nothing from \
                   another server when it is shown.)";
        assert!(
            comment.contains("| `C-1` | It works (image removed: evil.example) | ")
                && comment.contains(&format!("|\n\n{one}\n\n- `make`: unfinished\n"))
                && comment.ends_with("re-checks every signature."),
            "{comment}"
        );
    }

    /// A step's comment says what its result says about where it ran: here two steps that
    /// checked another step's work on the peer that made it (one done, one failed), as no
    /// other member of their squad could run them.
    #[tokio::test]
    async fn a_step_comment_says_when_it_checked_work_on_the_peer_that_made_it() {
        let fake = Fake::with(&[]);
        let text = "make #dev:app Make it\n\
            check after make #dev:app apply=make Check it\n\
            again after make #dev:app apply=make Check it again";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let note =
            "checked by the same peer that made the work (worker): no other member could run it";
        let checked = StepState::Done {
            peer: "worker".into(),
            output: "Looks right.".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: Some(note.into()),
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let broke = StepState::Failed {
            peer: Some("worker".into()),
            error: "It doesn't build.".into(),
            evidence: None,
            verified: false,
            model: None,
            note: Some(note.into()),
            machine_stop: None,
            judged: None,
        };
        let states = BTreeMap::from([
            ("make".to_owned(), done("worker", None)),
            ("check".to_owned(), checked),
            ("again".to_owned(), broke),
        ]);
        for id in ["make", "check", "again"] {
            tracking.update(id, &states[id]);
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        let comments: Vec<String> = fake
            .calls("addComment")
            .iter()
            .map(|c| c["body"].as_str().unwrap().to_owned())
            .collect();
        let said = format!("\n\nNote: {note}.\n\n");
        assert!(!comments[0].contains("Note:"), "{}", comments[0]);
        assert!(
            comments[1].starts_with("✅ **worker** did step `check` of run `r1`.")
                && comments[1].contains(&said),
            "{}",
            comments[1]
        );
        assert!(
            comments[2].starts_with("❌ Step `again` of run `r1` failed on **worker**.")
                && comments[2].contains(&said),
            "{}",
            comments[2]
        );
    }
}
