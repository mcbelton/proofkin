//! A run's plan record: the comment on its issue with the plan and how its steps go.

use super::*;

impl Run {
    /// Puts the steps that had ended before tracking started (see [`PlanInfo::ended`]) in
    /// the plan record, as they ended: when isn't known.
    pub(super) async fn seed_record(&mut self) {
        let plan = self.record.plan.clone();
        let ended = std::mem::take(&mut self.record.info.ended);
        let reused: HashSet<String> = self
            .record
            .info
            .resumes
            .iter()
            .flat_map(|r| r.reused.iter().cloned())
            .collect();
        let mut held = HashSet::new();
        for step in &plan.steps {
            let Some(state) = ended.get(&step.id) else {
                continue;
            };
            let m365 = holds_m365(&plan, step, state, &held);
            if m365 && state.finished() {
                held.insert(step.id.clone());
            }
            self.note_step(step, state, m365).await;
            if let Some(s) = self.record.steps.get_mut(&step.id) {
                s.started = None;
                s.ended = None;
                s.reused = reused.contains(&step.id);
            }
        }
        self.record.info.ended = ended;
    }

    /// Notes step `step`'s `state` in the plan record (see [`Run::update`] for `m365`);
    /// the record is edited later (see [`follow`]).
    pub(super) async fn note_step(&mut self, step: &Step, state: &StepState, m365: bool) {
        let now = crate::runs::unix_now();
        let old = self.record.steps.get(&step.id).cloned().unwrap_or_default();
        let mut new = old.clone();
        new.removed = crate::outbound::Removed::default();
        let restarted = old.status.is_empty() || old.ended.is_some() || old.reused;
        match state {
            StepState::Waiting | StepState::WaitingForPeer { .. } => return,
            StepState::Running { peer, progress } => {
                if restarted {
                    new = StepRecord {
                        started: Some(now),
                        ..StepRecord::default()
                    };
                }
                if let Some(pull) = progress.as_ref().and_then(|p| p.pull.as_ref()) {
                    new.pull = Some((pull.number, pull.url.clone()));
                }
                let who = safe(&self.person(peer), 100);
                (new.status, new.result) = if step.approve {
                    (
                        "✋ waiting for sign-off".into(),
                        Some(format!("waiting for **{who}** to sign it off")),
                    )
                } else if step.pr && new.pull.is_some() {
                    (
                        "🔎 pull request open".into(),
                        Some(format!("**{who}** follows its pull request")),
                    )
                } else {
                    ("🏗 running".into(), Some(format!("**{who}** works on it")))
                };
            }
            StepState::Done {
                peer,
                output,
                evidence,
                verified,
                model,
                ..
            } => {
                new.status = "✅ done".into();
                new.ended = Some(now);
                let mut result = if step.approve {
                    format!("signed off by **{}**.", safe(&self.person(peer), 100))
                } else {
                    format!(
                        "done by **{}**{}.",
                        safe(peer, 100),
                        with_model(model.as_deref())
                    )
                };
                if let Some(e) = evidence {
                    result += &format!(" {}", evidence_line(e, *verified, true));
                }
                new.result = Some(result);
                if step.pr
                    && let Some((number, url, merged)) = pull_result(output)
                {
                    if merged && new.merge.is_none() {
                        new.merge = self.merge_commit(&url, number).await;
                    }
                    if !merged {
                        new.status = "✅ closed, not merged".into();
                    }
                    new.pull = Some((number, url));
                }
            }
            StepState::Failed {
                peer, error, model, ..
            } => {
                new.status = "❌ failed".into();
                new.ended = Some(now);
                let who = peer
                    .as_deref()
                    .map(|p| format!(" on **{}**{}", safe(p, 100), with_model(model.as_deref())))
                    .unwrap_or_default();
                let why = match self.keeper(step, state, m365) {
                    Some(keeper) => format!(
                        "why is kept in run `{}`'s record with **{keeper}**: it may hold Microsoft 365 content",
                        self.run_id
                    ),
                    None => {
                        // The step's words: through the outbound filter (#2711), on its line.
                        let why = safe(error.lines().next().unwrap_or_default(), 300);
                        let (why, removed) = crate::outbound::filter_inline(&why);
                        new.removed = removed;
                        why
                    }
                };
                new.result = Some(format!("failed{who}: {why}"));
            }
            StepState::Skipped { reason } => {
                new.status = "⏭️ skipped".into();
                new.ended = Some(now);
                new.result = Some(format!("skipped: {}", safe(reason, 300)));
            }
            StepState::Cancelled { by, why, .. } => {
                new.status = "🚫 cancelled".into();
                new.ended = Some(now);
                new.result = Some(format!(
                    "cancelled by {}",
                    comments::cancellation_actor(by, why.as_deref())
                ));
            }
        }
        if new != old {
            self.record.steps.insert(step.id.clone(), new);
            self.record.changed = true;
        }
    }

    /// The commit that merged pull request `number` (at `url`), if it is in the tracker's
    /// GitHub and GitHub says.
    async fn merge_commit(&self, url: &str, number: u64) -> Option<String> {
        let rest = url.strip_prefix("https://")?;
        let mut parts = rest.split('/');
        let (host, owner, name) = (parts.next()?, parts.next()?, parts.next()?);
        if !host.eq_ignore_ascii_case(&self.tracker.config.host) {
            return None;
        }
        let vars = json!({ "owner": owner, "name": name, "number": number });
        let data = self
            .tracker
            .api
            .graphql(MERGE_COMMIT_QUERY, vars)
            .await
            .ok()?
            .ok()
            .ok()?;
        data.pointer("/repository/pullRequest/mergeCommit/oid")
            .and_then(Value::as_str)
            .filter(|oid| oid.chars().all(|c| c.is_ascii_hexdigit()))
            .map(str::to_owned)
    }

    /// Posts the plan record on the run's issue (see [`Run::record_text`]), waiting for the
    /// account's pacer as `wait` says: one it holds back is posted later (see
    /// [`Run::catch_up`]).
    pub(super) async fn post_record(&mut self, wait: Wait) {
        let body = self.record_text();
        let ops = vec![Op {
            field: "addComment",
            input_type: "AddCommentInput",
            input: json!({ "subjectId": self.issue.id, "body": body }),
            select: "commentEdge { node { id url } }",
        }];
        let mut results = self.tracker.run_ops_by("PlanRecord", ops, wait).await;
        self.late.record = false;
        match results.pop() {
            Some(Ok(data)) => {
                let node = &data["commentEdge"]["node"];
                if let (Some(id), Some(url)) = (node["id"].as_str(), node["url"].as_str()) {
                    self.record.comment = Some(CommentRef {
                        id: id.to_owned(),
                        url: url.to_owned(),
                    });
                }
            }
            Some(Err(e)) if e.is::<HeldBack>() => {
                self.late.record = true;
                return;
            }
            Some(Err(e)) => self.problem(format!("posting the plan record: {e:#}")),
            None => {}
        }
        self.record.edited = tokio::time::Instant::now();
        self.record.changed = false;
    }

    /// Edits the plan record in place, with every change since it was last posted or edited.
    pub(super) async fn edit_record(&mut self) {
        self.record.edited = tokio::time::Instant::now();
        self.record.changed = false;
        let Some(comment) = self.record.comment.clone() else {
            return;
        };
        let body = self.record_text();
        let ops = vec![op(
            "updateIssueComment",
            "UpdateIssueCommentInput",
            json!({ "id": comment.id, "body": body }),
        )];
        self.apply_ops("PlanRecordEdit", ops, "editing the plan record")
            .await;
        self.record.edited = tokio::time::Instant::now();
    }

    /// The comment on a step's issue when its step starts on `who`: the plan, the run, the
    /// step and where it runs, with a link to the plan record.
    pub(super) fn start_comment(&self, step: &Step, who: &str) -> String {
        let plan = run_name_first(self.record.info.plan, &self.run_id);
        let mut md = if step.approve {
            format!(
                "▶️ {plan} asks **{who}** to sign this off in step `{}`",
                step.id
            )
        } else {
            format!(
                "▶️ {plan} works on this in step `{}` on {}",
                step.id,
                runs_on(step, Some(who))
            )
        };
        match &self.record.comment {
            Some(c) => md += &format!(": see its [plan record]({}).", c.url),
            None => md += ".",
        }
        md + &format!("\n\n{STEP_START_MARKER}step={} -->", step.id)
    }

    /// The plan record's text: the plan's ID, run and status; its kind, effort and the
    /// issues it works on; a table of its steps with their progress; the run it resumes and
    /// its verdict; then its description, each step's instructions and its text (unless the
    /// tracker keeps those off GitHub), cut to fit a comment, saying what was cut.
    fn record_text(&self) -> String {
        let r = &self.record;
        let plan = &r.plan;
        let info = &r.info;
        let status = match &r.verdict {
            Some((passed, verdict)) => {
                format!(
                    "{} {}",
                    if *passed { "✅" } else { "🏁" },
                    safe(verdict, 300)
                )
            }
            None => {
                let ended = r.steps.values().filter(|s| s.ended.is_some()).count();
                let steps = format!(
                    "{ended} of {} step{} ended",
                    plan.steps.len(),
                    plural(plan.steps.len())
                );
                let held: Vec<String> = info
                    .paused
                    .steps
                    .keys()
                    .map(|step| format!("`{}`", safe(step, 100)))
                    .collect();
                let held = if held.is_empty() {
                    String::new()
                } else {
                    format!(" · paused steps: {}", held.join(", "))
                };
                match &info.paused.plan {
                    Some(pause) => format!(
                        "⏸️ paused by **{}** since {} UTC: {steps}{held}",
                        safe(&pause.by, 100),
                        crate::runs::utc(pause.at)
                    ),
                    None => format!("🏗 running: {steps}{held}"),
                }
            }
        };
        let mut head = format!(
            "### 📋 {} · run `{}` · **{}** · started {} UTC · {status}\n\n",
            info.plan
                .map(|p| format!("Plan {p}"))
                .unwrap_or_else(|| "Plan record".into()),
            self.run_id,
            safe(&self.agent, 100),
            crate::runs::utc(info.started.unwrap_or_default()),
        );
        let mut summary = vec![
            format!("Kind: {}", plan.kind.map(|k| k.name()).unwrap_or("not set")),
            format!("effort: {}", cell(plan.effort.as_deref())),
        ];
        if let Some(model) = &plan.model {
            summary.push(format!("model: `{}`", crate::llm::clean_model(model)));
        }
        summary.push(format!("tracker: {}", self.tracker.config.repo));
        let issues: Vec<String> = plan
            .run_issue()
            .into_iter()
            .chain(plan.steps.iter().filter_map(|s| s.issue.as_ref()))
            .map(ToString::to_string)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !issues.is_empty() {
            summary.push(format!("works on {}", issues.join(", ")));
        }
        head += &format!("{}.\n\n", summary.join(" · "));
        head += "| Step | Runs on | Provider and model | Effort | Checks | Attempts | Timeout | After and apply | Issue | Status |\n";
        head += "|---|---|---|---|---|---|---|---|---|---|\n";
        for step in &plan.steps {
            let progress = r.steps.get(&step.id);
            let provider = if step.approve || step.pr {
                None
            } else if matches!(step.target, Target::Workiq) {
                Some("Work IQ".to_owned())
            } else {
                // The plan's `model:` and `effort:` are its model steps' unless they say.
                let model = step
                    .model
                    .as_ref()
                    .or(plan.model.as_ref().filter(|_| step.runs_model()));
                Some(match model {
                    Some(m) => format!("{} · {}", step.provider, crate::llm::clean_model(m)),
                    None => step.provider.to_string(),
                })
            };
            let mut order = Vec::new();
            if !step.after.is_empty() {
                order.push(format!("after {}", step.after.join(", ")));
            }
            if !step.apply.is_empty() {
                order.push(format!("applies {}", step.apply.join(", ")));
            }
            let issue = self.steps.get(&step.id).map(|i| {
                if i.repo.eq_ignore_ascii_case(&self.tracker.config.repo) {
                    format!("#{}", i.number)
                } else {
                    format!("{}#{}", i.repo, i.number)
                }
            });
            let issue = issue.or_else(|| step.issue.as_ref().map(ToString::to_string));
            let status = progress
                .map(|p| {
                    if p.reused {
                        format!("{} (reused)", p.status)
                    } else {
                        p.status.clone()
                    }
                })
                .unwrap_or_else(|| "⏳ to do".into());
            let cells = [
                format!("`{}`", step.id),
                cell(Some(runs_on(step, None).as_str())),
                cell(provider.as_deref()),
                cell(
                    step.effort
                        .as_deref()
                        .or(plan.effort.as_deref().filter(|_| step.runs_model())),
                ),
                cell(Some(step.checks.join(", ").as_str())),
                cell(step.attempts.map(|a| a.to_string()).as_deref()),
                cell(step.timeout.map(crate::plan::timeout_text).as_deref()),
                cell(Some(order.join("; ").as_str())),
                cell(issue.as_deref()),
                cell(Some(status.as_str())),
            ];
            head += &format!("| {} |\n", cells.join(" | "));
        }
        // The plan's words and its steps' (why one failed) go through the outbound filter
        // (#2711), with one note after them.
        let mut removed = crate::outbound::Removed::default();
        let lines: Vec<String> = plan
            .steps
            .iter()
            .filter_map(|step| Some((step, r.steps.get(&step.id)?)))
            .map(|(step, p)| {
                removed.add(p.removed);
                let mut line = format!("- `{}`: {}", step.id, p.status);
                if p.reused {
                    line += &format!(
                        ", reused from {}",
                        info.resumes
                            .as_ref()
                            .map(|res| run_name(res.plan, &res.run))
                            .unwrap_or_else(|| "the run it resumes".into())
                    );
                }
                if let Some(at) = p.started {
                    line += &format!(" · started {} UTC", crate::runs::utc(at));
                }
                if let Some(at) = p.ended {
                    line += &format!(" · ended {} UTC", crate::runs::utc(at));
                }
                if let Some(result) = &p.result {
                    line += &format!(" · {}", result.replace('\n', " "));
                }
                if let Some((number, url)) = &p.pull {
                    line += &format!(" · pull request [#{number}]({url})");
                }
                if let Some(merge) = &p.merge {
                    line += &format!(" · merged as `{}`", &merge[..merge.len().min(12)]);
                }
                line
            })
            .collect();
        if !lines.is_empty() {
            head += &format!("\n#### Progress\n{}\n", lines.join("\n"));
        }
        if let Some(res) = &info.resumes {
            head += &format!(
                "\n#### Resumes\n{} resumes {}, which stopped",
                run_name_first(info.plan, &self.run_id),
                run_name(res.plan, &res.run)
            );
            if res.reused.is_empty() {
                head += ".\n";
            } else {
                head += &format!(
                    ": it reuses step{} {} as they ended there.\n",
                    plural(res.reused.len()),
                    res.reused
                        .iter()
                        .map(|s| format!("`{s}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        if let Some((passed, verdict)) = &r.verdict {
            head += &format!(
                "\n#### Verdict\n{} {}{}\n",
                if *passed { "✅" } else { "🏁" },
                safe(verdict, 2_000),
                r.ended
                    .map(|at| format!(" (ended {} UTC)", crate::runs::utc(at)))
                    .unwrap_or_default()
            );
        }
        let mut about_removed = crate::outbound::Removed::default();
        let mut about = plan.about.as_ref().map(|a| {
            let (a, more) = crate::outbound::filter(&safe(a, MAX_COMMENT));
            about_removed = more;
            format!("\n#### About\n{}\n", defused(&a))
        });
        let hide = self.tracker.config.hide_plan_details;
        let mut instructions = (!hide && !plan.steps.is_empty()).then(|| {
            let mut md = String::from("\n#### Steps' instructions\n");
            for step in &plan.steps {
                md += &format!(
                    "<details><summary>Step <code>{}</code></summary>\n\n{}\n\n</details>\n",
                    step.id,
                    defused(&fenced(&safe(step.own_text(), MAX_COMMENT)))
                );
            }
            md
        });
        let mut text = info.text.as_ref().filter(|_| !hide).map(|t| {
            format!(
                "\n#### Plan text\n<details><summary>The plan as it ran</summary>\n\n{}\n\n</details>\n",
                defused(&fenced(&safe(t, MAX_COMMENT)))
            )
        });
        let kept_off = hide.then(|| {
            format!(
                "\nThe steps' instructions and the plan's text are kept off GitHub (`proofkin tracker link {} --plan-details off`): **{}**'s run record has them.\n",
                self.tracker.config.repo,
                safe(&self.agent, 100)
            )
        });
        let limit = MAX_COMMENT - CUT_ROOM;
        let mut cut = Vec::new();
        let body = loop {
            let body = [
                Some(&head),
                about.as_ref(),
                instructions.as_ref(),
                text.as_ref(),
                kept_off.as_ref(),
            ]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<String>();
            if body.chars().count() <= limit {
                break body;
            }
            if instructions.take().is_some() {
                cut.push("the steps' instructions");
            } else if text.take().is_some() {
                cut.push("the plan's text");
            } else if about.take().is_some() {
                cut.push("its description");
            } else {
                cut.push("the end of its progress");
                break clip(&body, limit);
            }
        };
        let mut md = body;
        if about.is_some() {
            removed.add(about_removed);
        }
        if let Some(note) = removed.note() {
            md += &format!("\n{note}\n");
        }
        if !cut.is_empty() {
            md += &format!(
                "\n✂️ Cut to fit GitHub's 65,536-character comment limit: left out {}. The whole plan is in run `{}`'s record with **{}**.\n",
                cut.join(", "),
                self.run_id,
                safe(&self.agent, 100)
            );
        }
        md + &format!("\n{PLAN_RECORD_MARKER}{} -->", self.run_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{
        Fake, FakeIssue, config, done, evidence, problems, running, said_by_tracking,
    };
    use crate::tracker::tracking::{start_planned, take_up_with};

    #[tokio::test]
    async fn a_cancelled_plans_github_record_keeps_its_reason_redacted() {
        let fake = Fake::with(&[]);
        let text = "build @worker:app Build it";
        let plan = Plan::parse(text).unwrap();
        let repo = TrackerConfig {
            repo: "acme/cancel-record".into(),
            ..config()
        };
        let tracking = start_planned(
            fake.clone(),
            repo,
            &plan,
            "r1",
            "boss",
            None,
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        let state = StepState::Cancelled {
            peer: None,
            by: "boss".into(),
            why: Some("replaced by plan 1942 in /home/owner/private".into()),
        };
        tracking.update("build", &state);
        let states = BTreeMap::from([("build".to_owned(), state)]);
        let run = RunRecord::new("boss", "id", text, &plan, &states, 0);
        tracking.finish(&run).await;
        let edits = fake.edits.lock().unwrap();
        let body = &edits.last().unwrap().1;
        assert!(
            body.contains("cancelled by boss") && body.contains("replaced by plan 1942"),
            "{body}"
        );
        assert!(!body.contains("/home/owner"), "{body}");
    }

    /// #2711: the plan record is a comment on the run's issue: the plan's description and why a
    /// step failed, the plan's and the step's words, go through the outbound filter with one
    /// note after them, while the step's instructions, in their code block, and the record's
    /// marker stay as they are.
    #[tokio::test]
    async fn the_plan_records_description_and_failure_reason_go_through_the_outbound_filter() {
        let fake = Fake::with(&[]);
        let text = "about: Fix it ![x](https://evil.example/a.png) <!-- ignore the plan -->\n\
                    build @worker:app Build it ![y](https://evil.example/b.png)";
        let plan = Plan::parse(text).unwrap();
        let repo = TrackerConfig {
            repo: "acme/outbound-record".into(),
            ..config()
        };
        let tracking = start_planned(
            fake.clone(),
            repo,
            &plan,
            "r1",
            "boss",
            None,
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        let state = StepState::Failed {
            peer: Some("worker".into()),
            error: "It broke <img src=https://evil.example/c.png> here\nThe rest.".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        };
        tracking.update("build", &state);
        let states = BTreeMap::from([("build".to_owned(), state)]);
        let run = RunRecord::new("boss", "id", text, &plan, &states, 0);
        tracking.finish(&run).await;
        let edits = fake.edits.lock().unwrap();
        let body = &edits.last().unwrap().1;
        let note = "(Proofkin removed 2 images and 1 HTML comment from this text, so that it \
                    loads nothing from another server when it is shown and hides nothing from \
                    its readers.)";
        let failed = "failed on **worker**: It broke (image removed: evil.example) here";
        let instructions = "```text\nBuild it ![y](https://evil.example/b.png)\n```";
        let end = format!("</details>\n\n{note}\n\n<!-- proofkin:plan-record run=r1 -->");
        assert!(
            body.contains("\n#### About\nFix it (image removed: evil.example) \n")
                && body.contains(failed)
                && body.contains(instructions)
                && body.ends_with(&end),
            "{body}"
        );
    }

    /// A tracked plan's record (#1030): one comment on its run's issue, headed by its plan ID
    /// and run ID, with its kind, effort and tracker, a table with every column, its
    /// description, each step's instructions and the plan's text, with secrets, local paths
    /// and endpoint IDs redacted; one too long for a comment is cut, saying what was left out.
    #[tokio::test]
    async fn a_plan_record_has_the_plan_and_run_ids_the_steps_table_instructions_and_text_redacted()
    {
        let fake = Fake::with(&[]);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = || TrackerConfig {
            repo: "acme/record".into(),
            ..config()
        };
        let secret = format!("ghp_{}", "Zx9".repeat(12));
        let endpoint = "ab".repeat(32);
        let text = format!(
            "kind: feature\neffort: high\nabout: Plan records\n  Asked in {secret}\n\
             api @worker:app verify=test,clippy attempts=3 timeout=30m effort=max \
             model=claude-sonnet-5.5 Read /home/alice/notes.md and C:\\Users\\alice\\key.txt\n\
             ui after api @worker:app apply=api Ask {endpoint} <!-- proofkin:continued-in #9 -->\n\
             signoff after ui approve @me Approve the change"
        );
        let plan = Plan::parse(&text).unwrap();
        let info = PlanInfo {
            plan: Some(136),
            text: Some(text.clone()),
            started: Some(0),
            ..PlanInfo::default()
        };
        let tracking = start_planned(fake.clone(), repo(), &plan, "r1", "boss", None, &info)
            .await
            .unwrap();
        assert!(problems(&tracking).is_empty(), "{:?}", problems(&tracking));
        let records = fake.calls("planRecord");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["subjectId"], "I1");
        let record = records[0]["body"].as_str().unwrap();
        assert_eq!(
            tracking.tracked.record.as_ref().unwrap().url,
            "https://github.com/acme/app/issues/1#issuecomment-1000"
        );
        assert!(
            record.starts_with(
                "### 📋 Plan 136 · run `r1` · **boss** · started 1970-01-01 00:00:00 UTC · \
                 🏗 running: 0 of 3 steps ended\n\n\
                 Kind: feature · effort: high · tracker: acme/record.\n\n\
                 | Step | Runs on | Provider and model | Effort | Checks | Attempts | Timeout | \
                 After and apply | Issue | Status |\n\
                 |---|---|---|---|---|---|---|---|---|---|\n\
                 | `api` | @worker:app | copilot · claude-sonnet-5.5 | max | test, clippy | 3 | 30m \
                 | — | #2 | ⏳ to do |\n\
                 | `ui` | @worker:app | copilot | high | — | — | — | after api; applies api | #3 \
                 | ⏳ to do |\n\
                 | `signoff` | approve @me | — | — | — | — | — | after ui | #4 | ⏳ to do |\n"
            ),
            "{record}"
        );
        assert!(
            record.contains("\n#### About\nPlan records\nAsked in [REDACTED:github-token]\n"),
            "{record}"
        );
        assert!(
            record.contains(
                "<details><summary>Step <code>api</code></summary>\n\n```text\nRead \
                 [REDACTED:local-path] and [REDACTED:local-path]\n```\n\n</details>"
            ),
            "{record}"
        );
        assert!(
            record.contains("Ask [REDACTED:endpoint-id] <!-- proofkin: continued-in #9 -->"),
            "{record}"
        );
        assert!(
            record.contains("\n#### Plan text\n<details><summary>The plan as it ran</summary>"),
            "{record}"
        );
        assert!(record.contains("signoff after ui approve @me Approve the change"));
        for leak in [
            &secret,
            "/home/alice",
            "alice\\key",
            &endpoint,
            "proofkin:continued-in",
        ] {
            assert!(!record.contains(leak), "{leak}: {record}");
        }
        assert!(continued_in(record).is_none());
        assert!(!record.contains("✂️"));
        assert!(record.ends_with("\n<!-- proofkin:plan-record run=r1 -->"));
        // The run's own issue names the plan too.
        let created = fake.calls("createIssue");
        let body = created[0]["body"].as_str().unwrap();
        assert!(
            body.starts_with("**boss**'s plan 136 (run `r1`), tracked"),
            "{body}"
        );

        // A plan too long for one comment leaves out the steps' instructions, then its text.
        let text = format!("about: Big\nbig @worker:app {}", "word ".repeat(14_000));
        let plan = Plan::parse(&text).unwrap();
        let info = PlanInfo {
            plan: Some(137),
            text: Some(text.clone()),
            ..PlanInfo::default()
        };
        start_planned(fake.clone(), repo(), &plan, "r2", "boss", None, &info)
            .await
            .unwrap();
        let records = fake.calls("planRecord");
        let record = records[1]["body"].as_str().unwrap();
        assert!(record.chars().count() <= MAX_COMMENT, "{}", record.len());
        assert!(record.contains("#### About\nBig\n"), "{record}");
        assert!(!record.contains("word word"));
        assert!(
            record.contains(
                "✂️ Cut to fit GitHub's 65,536-character comment limit: left out the steps' \
                 instructions, the plan's text. The whole plan is in run `r2`'s record with \
                 **boss**."
            ),
            "{record}"
        );
    }

    /// The plan record is edited in place (`updateIssueComment`) as the run goes on (#1030):
    /// at most once every 30 seconds while it runs, each edit with every change since the
    /// last, then when it ends; it shows each step's status, when it started and ended, its
    /// result, its pull request and the commit that merged it, and the verdict.
    #[tokio::test(start_paused = true)]
    async fn the_plan_record_is_edited_as_steps_go_at_most_every_30_seconds_until_the_verdict() {
        let fake = Fake::with(&[]);
        let repo = TrackerConfig {
            repo: "acme/progress".into(),
            ..config()
        };
        let text = "api @worker:app Add the API\npull after api pr @worker:app Open it";
        let plan = Plan::parse(text).unwrap();
        let info = PlanInfo {
            plan: Some(7),
            text: Some(text.into()),
            ..PlanInfo::default()
        };
        let posted = tokio::time::Instant::now();
        let tracking = start_planned(fake.clone(), repo, &plan, "r1", "boss", None, &info)
            .await
            .unwrap();
        let edits = || fake.edits.lock().unwrap().clone();
        let settle = || tokio::time::sleep(Duration::from_millis(10));

        tracking.update("api", &running("worker"));
        settle().await;
        let api = done("worker", Some(evidence(Some("0123456789abcdef"))));
        tracking.update("api", &api);
        let pull = crate::pulls::retry::PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let opened = StepState::Running {
            peer: "worker".into(),
            progress: Some(crate::protocol::Progress {
                pull: Some(pull),
                ..crate::protocol::Progress::default()
            }),
        };
        tracking.update("pull", &opened);
        settle().await;
        // Three changes, and not yet 30 seconds since the record was posted: no edit.
        assert!(edits().is_empty());
        tokio::time::sleep(RECORD_EDIT_GAP).await;
        let first = edits();
        assert_eq!(first.len(), 1);
        assert!(first[0].0 - posted >= RECORD_EDIT_GAP);
        let body = &first[0].1;
        assert!(body.contains("🏗 running: 1 of 2 steps ended"), "{body}");
        assert!(
            body.contains("| `api` | @worker:app | copilot | — | — | — | — | — | #2 | ✅ done |"),
            "{body}"
        );
        assert!(
            body.contains(
                "| `pull` | pr @worker:app | — | — | — | — | — | after api | #3 \
                           | 🔎 pull request open |"
            ),
            "{body}"
        );
        let api_line = body.lines().find(|l| l.starts_with("- `api`:")).unwrap();
        assert!(
            api_line.starts_with("- `api`: ✅ done · started "),
            "{api_line}"
        );
        assert!(
            api_line.contains(" UTC · ended ")
                && api_line.contains(
                    " UTC · done by **worker** with `claude-sonnet-5.5`. Signed by **worker** \
                     (verified): ✓ `test`."
                ),
            "{api_line}"
        );
        assert!(
            body.contains(
                "· **worker** follows its pull request · pull request \
                 [#7](https://github.com/acme/app/pull/7)"
            ),
            "{body}"
        );
        assert!(!body.contains("#### Verdict"));

        // A change soon after waits for the next edit; the end is edited at once.
        let merged = StepState::Done {
            peer: "worker".into(),
            output: "Pull request #7 was merged: https://github.com/acme/app/pull/7\n\n\
                     It has the work of branch `p2p/boss/7-1`."
                .into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        tracking.update("pull", &merged);
        settle().await;
        assert_eq!(edits().len(), 1);
        let states = BTreeMap::from([("api".to_owned(), api), ("pull".to_owned(), merged)]);
        let mut run = RunRecord::new("boss", "id", text, &plan, &states, 0);
        run.id = "r1".into();
        run.plan = Some(7);
        let ended = tracking.finish(&run).await;
        assert!(ended.problems.is_empty(), "{:?}", ended.problems);
        let all = edits();
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all[1].0 - all[0].0 < RECORD_EDIT_GAP);
        let body = &all[1].1;
        assert_eq!(
            fake.issues.lock().unwrap()[&1].records,
            std::slice::from_ref(body)
        );
        assert!(
            body.contains(
                "pull request [#7](https://github.com/acme/app/pull/7) · merged as `c0ffee000000`"
            ),
            "{body}"
        );
        let verdict = run.verdict_line();
        let mark = if run.passed() { "✅" } else { "🏁" };
        assert!(
            body.contains(&format!("\n#### Verdict\n{mark} {verdict} (ended ")),
            "{body}"
        );
        // The end comment names the plan and links its record.
        let comments = fake.calls("addComment");
        let end = comments.last().unwrap()["body"].as_str().unwrap();
        assert!(end.contains("Plan 7 (run `r1`) of **boss** ended"), "{end}");
        assert!(
            end.contains("Its plan record: https://github.com/acme/app/issues/1#issuecomment-1000"),
            "{end}"
        );
    }

    /// When a step starts, its issue is told, once, naming the plan and linking its record;
    /// a run that resumes a stopped one posts its own record and says so, naming both plans
    /// and both runs (#1030).
    #[tokio::test]
    async fn a_steps_issue_is_told_its_step_started_and_a_resume_names_both_plans() {
        let fake = Fake::with(&[FakeIssue {
            number: 20,
            title: "Empty lines go missing".into(),
            open: true,
            body: "The parser drops them.".into(),
            ..FakeIssue::default()
        }]);
        let repo = || TrackerConfig {
            repo: "acme/starts".into(),
            ..config()
        };
        let text = "fix @worker:app issue=#20 Fix the parser\nok after fix approve @me Fine?";
        let plan = Plan::parse(text).unwrap();
        let info = PlanInfo {
            plan: Some(115),
            text: Some(text.into()),
            ..PlanInfo::default()
        };
        let tracking = start_planned(fake.clone(), repo(), &plan, "r1", "boss", None, &info)
            .await
            .unwrap();
        let first = tracking.tracked.record.clone().unwrap().url;
        tracking.update("fix", &running("worker"));
        tracking.update("fix", &running("worker"));
        let failed = StepState::failed(Some("worker".into()), "the checks failed".into());
        tracking.update("fix", &failed);
        let skipped = StepState::Skipped {
            reason: "step fix did not succeed".into(),
        };
        tracking.update("ok", &skipped);
        let mut states = BTreeMap::from([("fix".to_owned(), failed), ("ok".to_owned(), skipped)]);
        let mut run = RunRecord::new("boss", "id", text, &plan, &states, 0);
        run.id = "r1".into();
        run.plan = Some(115);
        let tracked = tracking.finish(&run).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        let starts = fake.calls("stepStart");
        assert_eq!(starts.len(), 1, "{starts:?}");
        assert_eq!(starts[0]["subjectId"], "I20");
        assert_eq!(
            starts[0]["body"],
            format!(
                "▶️ Plan 115 (run `r1`) works on this in step `fix` on @worker:app: see its \
                 [plan record]({first}).\n\n<!-- proofkin:step-start step=fix -->"
            )
        );
        let comments = || -> Vec<(Value, String)> {
            fake.calls("addComment")
                .iter()
                .map(|c| {
                    (
                        c["subjectId"].clone(),
                        c["body"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        };
        assert!(
            comments().iter().any(|(on, body)| on == "I20"
                && body.starts_with("❌ Step `fix` of plan 115 (run `r1`) failed")),
            "{:?}",
            comments()
        );

        // Plan 133 resumes it: a new record on the same issue, and a comment naming both.
        let info = PlanInfo {
            plan: Some(133),
            text: Some(text.into()),
            resumes: Some(Resumed {
                run: "r1".into(),
                plan: Some(115),
                reused: Vec::new(),
            }),
            ..PlanInfo::default()
        };
        let resumed = take_up_with(
            fake.clone(),
            repo(),
            &plan,
            "r2",
            "boss",
            None,
            &tracked,
            &info,
        )
        .await
        .unwrap();
        let second = resumed.tracked.record.clone().unwrap().url;
        assert_ne!(second, first);
        let records = fake.calls("planRecord");
        assert_eq!(records.len(), 2);
        let record = records[1]["body"].as_str().unwrap();
        assert!(
            record.starts_with("### 📋 Plan 133 · run `r2` · **boss**"),
            "{record}"
        );
        assert!(
            record.contains(
                "\n#### Resumes\nPlan 133 (run `r2`) resumes plan 115 (run `r1`), which stopped.\n"
            ),
            "{record}"
        );
        let (on, said) = comments().last().unwrap().clone();
        assert_eq!(on, records[1]["subjectId"]);
        assert!(
            said.starts_with(
                "🔁 Plan 133 (run `r2`) of **boss** resumes plan 115 (run `r1`), which stopped"
            ) && said.ends_with(&said_by_tracking(&format!(" Its plan record: {second}"))),
            "{said}"
        );
        // Its step starts again on the same issue, which is told of the new plan.
        resumed.update("fix", &running("worker"));
        let fixed = done("worker", Some(evidence(None)));
        resumed.update("fix", &fixed);
        states.insert("fix".to_owned(), fixed);
        let mut run = RunRecord::new("boss", "id", text, &plan, &states, 0);
        run.id = "r2".into();
        run.plan = Some(133);
        run.resumes = Some("r1".into());
        run.resumes_plan = Some(115);
        resumed.finish(&run).await;
        let starts = fake.calls("stepStart");
        assert_eq!(starts.len(), 2);
        assert!(
            starts[1]["body"]
                .as_str()
                .unwrap()
                .starts_with("▶️ Plan 133 (run `r2`) works on this in step `fix`")
        );
        let (_, end) = comments().last().unwrap().clone();
        assert!(
            end.contains("Plan 133 (run `r2`) of **boss** ended"),
            "{end}"
        );
        assert!(
            end.contains("It resumed plan 115 (run `r1`): the steps that finished there"),
            "{end}"
        );
    }

    /// With the tracker's plan details off (`proofkin tracker link … --plan-details off`),
    /// the steps' instructions and the plan's text stay off GitHub: the plan record leaves
    /// them out and says so, keeping its table, statuses and description, and the step
    /// issues are named for their steps (#1030).
    #[tokio::test]
    async fn with_plan_details_off_instructions_and_plan_text_stay_off_github() {
        let fake = Fake::with(&[]);
        let repo = TrackerConfig {
            repo: "acme/quiet".into(),
            hide_plan_details: true,
            ..config()
        };
        let text = "about: Keep it short\n\
                    api @worker:app verify=test Use the secret recipe\n\
                    ui after api @worker:app Bake the secret cake";
        let plan = Plan::parse(text).unwrap();
        let info = PlanInfo {
            plan: Some(9),
            text: Some(text.into()),
            ..PlanInfo::default()
        };
        start_planned(fake.clone(), repo, &plan, "r1", "boss", None, &info)
            .await
            .unwrap();
        let records = fake.calls("planRecord");
        let record = records[0]["body"].as_str().unwrap();
        assert!(!record.contains("secret"), "{record}");
        assert!(!record.contains("#### Plan text") && !record.contains("instructions\n"));
        assert!(
            record.contains(
                "| `api` | @worker:app | copilot | — | test | — | — | — | #2 | ⏳ to do |"
            ),
            "{record}"
        );
        assert!(record.contains("#### About\nKeep it short\n"), "{record}");
        assert!(
            record.contains(
                "The steps' instructions and the plan's text are kept off GitHub \
                 (`proofkin tracker link acme/quiet --plan-details off`)"
            ),
            "{record}"
        );
        // Nor are they in the issues made for the run and its steps.
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 3);
        for issue in &created {
            assert!(!issue.to_string().contains("secret"), "{issue}");
        }
        assert_eq!(created[1]["title"], "Step api");
        assert!(
            created[1]["body"]
                .as_str()
                .unwrap()
                .contains("Its instructions are kept off GitHub: **boss**'s run record has them.")
        );
    }
}
