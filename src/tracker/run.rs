//! A tracked run: setting up its issues, following its steps on them and on the board, and
//! ending it.

use super::*;

impl StepIssue {
    pub(super) fn reference(&self) -> IssueRef {
        IssueRef {
            number: self.number,
            url: self.url.clone(),
        }
    }

    pub(super) fn close(&self) -> Op {
        op(
            "closeIssue",
            "CloseIssueInput",
            json!({ "issueId": self.id, "stateReason": "COMPLETED" }),
        )
    }

    fn skipped(&self, why: &str) -> String {
        format!("Skipped closing {}#{}: {why}", self.repo, self.number)
    }
}

impl Run {
    pub(super) fn problem(&mut self, what: impl Into<String>) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(what.into());
        }
    }

    /// Runs `ops`; their failures (except `ignore`d ones) become problems.
    pub(super) async fn apply_ops(&mut self, name: &str, ops: Vec<Op>, what: &str) {
        self.apply_ops_by(name, ops, what, Wait::Paced).await;
    }

    /// Runs `ops`, waiting for the account's pacer as `wait` says: those it holds back wait
    /// for [`Run::catch_up`]. Their failures (except `ignore`d ones) become problems.
    pub(super) async fn apply_ops_by(&mut self, name: &str, ops: Vec<Op>, what: &str, wait: Wait) {
        let mut kept: Vec<Option<Op>> = match wait {
            Wait::Paced => Vec::new(),
            Wait::Never | Wait::Until(_) => ops.iter().cloned().map(Some).collect(),
        };
        let results = self.tracker.run_ops_by(name, ops, wait).await;
        let mut held = Vec::new();
        for (i, result) in results.into_iter().enumerate() {
            let e = match result {
                Ok(data) => {
                    self.note_reopen(&data);
                    continue;
                }
                Err(e) => e,
            };
            if e.is::<HeldBack>() {
                held.extend(kept.get_mut(i).and_then(Option::take));
                continue;
            }
            let message = format!("{e:#}");
            if !message.to_lowercase().contains("already") {
                self.problem(format!("{what}: {message}"));
            }
        }
        if !held.is_empty() {
            self.late.ops.push((name.to_owned(), held, what.to_owned()));
        }
    }

    /// Keeps the reopen `data`, what GitHub answered a change (see [`issue_op`]), says of one
    /// of the run's issues: the run did it, or took the issue over after it.
    fn note_reopen(&mut self, data: &Value) {
        let Some(issue) = data.get("issue") else {
            return;
        };
        let (Some(id), Some(event)) = (issue["id"].as_str(), last_reopen(issue)) else {
            return;
        };
        for known in std::iter::once(&mut self.issue).chain(self.steps.values_mut()) {
            if known.id == id {
                known.last_reopen = Some(event.clone());
            }
        }
        self.kept.github(self);
    }

    pub(super) fn tracked(&self) -> TrackedRun {
        TrackedRun {
            repo: Some(self.tracker.config.repo.clone()),
            issue: Some(self.issue.reference()),
            continues: self.continues,
            steps: self
                .steps
                .iter()
                .map(|(id, s)| (id.clone(), s.reference()))
                .collect(),
            board: self.tracker.board.as_ref().map(|b| b.url.clone()),
            problems: self.problems.clone(),
            record: self.record.comment.clone(),
            late: self.late.kept(),
            status_before: Some(self.previous.clone().unwrap_or_default()),
            completed: Some(self.completed.clone()),
            completed_late: BTreeMap::new(),
            close_problems: self.close_problems.clone(),
            pending_closes: self.pending_closes.clone().unwrap_or_default(),
            // Dated once the run ends (see [`Tracking::finish`]).
            pending_since: BTreeMap::new(),
            accepted_reopens: std::iter::once(&self.issue)
                .chain(self.steps.values())
                .filter_map(|i| Some((i.id.clone(), i.last_reopen.clone()?)))
                .collect(),
            made: self.made.issues.clone(),
            made_ids: self.made.ids.clone(),
            done_tasks: Vec::new(),
            // Decided once the run ended (see [`closed_work`]).
            closed_work: None,
        }
    }

    fn other_run(&self, issue: &StepIssue) -> bool {
        self.claim.others_use(&issue.repo, issue.number)
            || self
                .tracker
                .api
                .working()
                .runs(&self.tracker.config.host, &issue.repo, issue.number)
                > 0
    }

    /// Only the close mutation, not its comment or board update, proves an issue closed.
    /// A server error may come after GitHub made some changes. Leave merged runs'
    /// retries to settle; otherwise re-read before retrying just the close.
    async fn close_ops(
        &mut self,
        name: &str,
        ops: Vec<Op>,
        closing: Vec<(usize, StepIssue)>,
        what: &str,
    ) -> HashSet<String> {
        let mut closed = HashSet::new();
        let mut closing = closing.into_iter().peekable();
        let results = self.tracker.run_ops(name, ops).await;
        let retry_at = tokio::time::Instant::now() + Duration::from_secs(1);
        for (i, result) in results.into_iter().enumerate() {
            if let Ok(data) = &result {
                self.note_reopen(data);
            }
            let Some((_, issue)) = closing.next_if(|(at, _)| *at == i) else {
                if let Err(e) = result {
                    let message = format!("{e:#}");
                    if !message.to_lowercase().contains("already") {
                        self.problem(format!("{what}: {message}"));
                    }
                }
                continue;
            };
            if let Err(e) = result {
                let message = format!("{e:#}");
                let label = format!("{}#{}", issue.repo, issue.number);
                self.close_problems
                    .push(format!("Failed to close {label}: {}", safe(&message, 500)));
                if let Some(pending) = &mut self.pending_closes {
                    pending.insert(issue.id.clone(), issue.reference());
                    continue;
                }
                if !matches!(
                    crate::github::http_status(&message.to_ascii_lowercase()),
                    Some(500..=599)
                ) {
                    continue;
                }
                tokio::time::sleep_until(retry_at).await;
                if let Err(err) = self.retry_close(&issue).await {
                    self.close_problems.push(format!(
                        "Could not confirm closing {label} on retry: {}",
                        safe(&format!("{err:#}"), 500)
                    ));
                    continue;
                }
            }
            closed.insert(issue.id);
        }
        closed
    }

    async fn read_for_close(&self, issue: &StepIssue) -> Result<Issue> {
        let mut found = self.tracker.issues_in(&issue.repo, &[issue.number]).await?;
        let now = found.remove(&issue.number).context("issue not found")?;
        if now.id != issue.id {
            bail!("the issue changed");
        }
        if now.reopened && !issue.reopened {
            bail!("the issue was reopened");
        }
        if !now.open && !now.completed {
            bail!("already closed but not as completed");
        }
        if now.open && self.other_run(issue) {
            bail!("another run still works on it");
        }
        Ok(now)
    }

    async fn retry_close(&self, issue: &StepIssue) -> Result<()> {
        let now = self.read_for_close(issue).await?;
        if now.completed {
            return Ok(());
        }
        if self.issue.id == issue.id && now.subs.iter().any(|i| i.open) {
            bail!("the run still has open sub-issues");
        }
        self.tracker
            .run_ops("RetryClose", vec![issue.close()])
            .await
            .pop()
            .context("no reply to closeIssue")??;
        Ok(())
    }

    /// Tells the run's steps and its runner where it is tracked now: the issue references
    /// the tasks sent from now on carry (see [`IssueRefs`]), and its issues as kept for a
    /// restart (see [`Tracking::set_keep`]).
    pub(super) fn share(&self, plan: &Plan) {
        self.refs.on_host(&self.tracker.config.host);
        self.refs.set(issue_refs(plan, self));
        self.kept.github(self);
    }

    /// Who an approval's `peer` is on GitHub: you (the plan's owner) is the account.
    pub(super) fn person(&self, peer: &str) -> String {
        if peer == "you" || peer == "me" {
            self.tracker.login.clone()
        } else {
            peer.to_owned()
        }
    }

    /// Who does `step`, as the board's Agent field says before it runs.
    fn planned_agent(&self, step: &Step) -> String {
        match &step.target {
            Target::Peer(name) if step.approve => self.person(name),
            Target::Peer(name) => name.clone(),
            Target::Squad(name) => format!("#{name}"),
            Target::Workiq => step.workiq_name(),
        }
    }

    /// The agent that keeps what `step` ended with, when it may hold Microsoft 365 content
    /// (`m365`) and so stays off GitHub (see [`stays_off`]).
    pub(super) fn keeper(&self, step: &Step, state: &StepState, m365: bool) -> Option<&str> {
        stays_off(step, state, m365).then_some(self.agent.as_str())
    }

    /// Sets up the run's issues (see the module docs).
    pub(super) async fn begin(
        tracker: Tracker,
        plan: &Plan,
        run_id: &str,
        agent: &str,
        open_runs: Option<OpenRuns>,
        info: &PlanInfo,
    ) -> Result<Run> {
        let plan_id = info.plan;
        let hide = tracker.config.hide_plan_details;
        let repo = &tracker.config.repo;
        let places = &info.repos.issues;
        let named = places.on_host_of(plan, &tracker.config.repository())?;
        let run_issue = plan.run_issue().map(|issue| (repo.clone(), issue.number()));
        let wanted: Vec<(String, u64)> = named.values().cloned().chain(run_issue).collect();
        let existing = tracker
            .issues_by_repo(wanted.iter().map(|(repo, number)| (repo.as_str(), *number)))
            .await?;
        let mut problems = Vec::new();
        // The issues GitHub makes for this run (see [`TrackedRun::made`]).
        let mut created = Made::default();
        // The kind's label and issue types, looked up once the run makes an issue.
        let mut marks = None;
        // The run's issue, then the issues that continue it while each has GitHub's
        // maximum of sub-issues: the run is tracked on the last.
        let mut chain = match &plan.track {
            Some(Track::Issue(issue)) => {
                let mut chain = vec![existing[repo.as_str()][&issue.number()].clone()];
                tracker
                    .follow_continuations(&mut chain, &mut problems)
                    .await;
                chain
            }
            other => {
                let title = match other {
                    Some(Track::New(title)) => title.clone(),
                    _ => default_title(plan, hide),
                };
                let found = tracker.marks(plan.kind, &mut problems).await;
                let issue = NewIssue {
                    title,
                    body: run_body(plan, run_id, agent, plan_id, hide),
                    labels: found.label.iter().cloned().collect(),
                    issue_type: found.run_type.clone(),
                    ..NewIssue::default()
                };
                let (mut made, refused) = tracker.create(&[issue]).await;
                let issue = made.remove(0).context("creating the run's issue")?;
                created.note(&issue);
                // The steps' issues go without them too when GitHub refused them.
                marks = Some(match refused {
                    Some(why) => {
                        problems.push(unmarked(plan.kind, &why));
                        Marks::default()
                    }
                    None => found,
                });
                vec![issue]
            }
        };
        // The steps' issues: named ones, earlier runs' sub-issues (unless a run at the
        // same time works on them), else new ones. An earlier run's sub-issue gets the
        // step's title and text in this run, and a comment that this run took it over.
        let mut claim = Claim::new(&tracker);
        let mut steps: BTreeMap<String, Issue> = BTreeMap::new();
        let mut new = Vec::new();
        let mut link = Vec::new();
        let mut taken = Vec::new();
        let run_name = run_name_first(plan_id, run_id);
        for step in &plan.steps {
            if let Some((slug, number)) = named.get(&step.id) {
                let issue = &existing[slug.as_str()][number];
                claim.register(issue, true);
                let parent_repo = issue.parent_repo.as_deref().unwrap_or(&issue.repo);
                match issue.parent {
                    Some(parent) if chain.iter().any(|entry| entry.number == parent && entry.repo.eq_ignore_ascii_case(parent_repo)) => {}
                    Some(parent) if issue.repo.eq_ignore_ascii_case(repo) && parent_repo.eq_ignore_ascii_case(repo) => problems.push(format!(
                        "#{} (step {}) is a sub-issue of #{parent}, so it stays there", issue.number, step.id
                    )),
                    Some(parent) => problems.push(format!(
                        "{}#{} (step {}) is a sub-issue of {parent_repo}#{parent}, so it stays there", issue.repo, issue.number, step.id
                    )),
                    None => link.push((step.id.as_str(), issue)),
                }
                steps.insert(step.id.clone(), issue.clone());
            } else if let Some(sub) = chain
                .iter()
                .rev()
                .flat_map(|i| &i.subs)
                .find(|s| s.open && s.body.contains(&step_marker(&step.id)) && claim.take(s))
            {
                let issue = NewIssue {
                    title: step_title(step, hide),
                    body: step_body(step, run_id, agent, plan_id, hide),
                    ..NewIssue::default()
                };
                taken.extend(take_over(&sub.id, &step.id, &issue, &run_name, agent));
                steps.insert(
                    step.id.clone(),
                    Issue {
                        title: issue.title,
                        body: issue.body,
                        ..sub.clone()
                    },
                );
            } else {
                new.push((
                    step.id.clone(),
                    NewIssue {
                        title: step_title(step, hide),
                        body: step_body(step, run_id, agent, plan_id, hide),
                        ..NewIssue::default()
                    },
                ));
            }
        }
        if !new.is_empty() {
            let marks = match marks {
                Some(marks) => marks,
                None => tracker.marks(plan.kind, &mut problems).await,
            };
            for (_, issue) in &mut new {
                issue.labels = marks.label.iter().cloned().collect();
                issue.issue_type.clone_from(&marks.step_type);
            }
        }
        // Under the run's issue, or the one that continues it once it is full. The steps
        // don't wait for theirs: those the account's pacer would hold back, or GitHub refuses
        // for a secondary rate limit, are made later (see [`Run::catch_up`]).
        let issues: Vec<NewIssue> = new.iter().map(|(_, n)| n.clone()).collect();
        // They are asked for under the last issue of `chain` now, then those continuing it.
        let first_parent = chain.len().saturating_sub(1);
        let mut placed = tracker
            .place(&mut chain, &issues, &link, &mut problems, Wait::Never)
            .await;
        let mut late = Late {
            links: placed
                .held
                .iter()
                .map(|i| (link[*i].0.to_owned(), link[*i].1.clone()))
                .collect(),
            ..Late::default()
        };
        // GitHub may have made some of those it didn't answer for (see [`Unanswered`]), and
        // the one it refused as the issue they went under was full may be the one that
        // filled it (#1774): the run looks among the sub-issues of the issues it asked for
        // them under for those it made, takes them, and makes only the missing ones again,
        // those refused as full under the issue that continues the full one. Those GitHub
        // still doesn't answer for, or the pacer holds back, are made later too, looked for
        // again first, as are all those it didn't answer for or refused as full when it
        // can't look.
        let mut making = new;
        // Why GitHub didn't answer for some of them the last time, and for which steps.
        let (mut unsure_why, mut unsure_steps) = (None, Vec::new());
        for round in 1..=PLACING_ROUNDS {
            if let Some(why) = &placed.refused {
                let note = unmarked(plan.kind, why);
                if !problems.contains(&note) {
                    problems.push(note);
                }
            }
            // Those refused as full are made again while the issues continuing it have room.
            let again = placed.continued && round < PLACING_ROUNDS;
            let (mut unsure, mut full) = (Vec::new(), Vec::new());
            let results = making.into_iter().zip(placed.made).enumerate();
            for (i, ((step, mut issue), result)) in results {
                if result.is_err() && placed.refused.is_some() {
                    // GitHub refused them for the others: these go without them too.
                    (issue.labels, issue.issue_type) = (Vec::new(), None);
                }
                match result {
                    Ok(issue) => {
                        claim.take(&issue);
                        created.note(&issue);
                        // GitHub made it without its parent: it is linked later.
                        if placed.held_made.contains(&i) {
                            late.links.push((step.clone(), issue.clone()));
                        }
                        steps.insert(step, issue);
                    }
                    Err(e) if again && refused_as_full(&e) => full.push((step, issue)),
                    Err(e) if held_back(&e) || unanswered(&e) => {
                        if unanswered(&e) {
                            if unsure.is_empty() {
                                unsure_why = Some(format!("{e:#}"));
                            }
                            unsure_steps.push(step.clone());
                            unsure.push((step, issue));
                            continue;
                        }
                        if tracker.pacer.is_none() {
                            late.at = late.at.max(Some(retry_at(&e)));
                        }
                        late.issues.push((step, issue));
                    }
                    Err(e) => problems.push(format!("step {step} has no issue: {e:#}")),
                }
            }
            if unsure.is_empty() && full.is_empty() {
                break;
            }
            // Those GitHub didn't answer for are looked for once; then they wait.
            let parents = chain.get(first_parent..).unwrap_or_default();
            let mut unread = None;
            let found = match parents.first() {
                Some(first) if round == 1 || !full.is_empty() => {
                    tokio::time::sleep(LOOKUP_PAUSE).await;
                    let numbers: Vec<u64> = parents.iter().map(|i| i.number).collect();
                    match tracker.issues_in(&first.repo, &numbers).await {
                        Ok(mut found) => Some(sub_issues(&mut found, &numbers)),
                        Err(e) => {
                            unread = Some(format!("{e:#}"));
                            None
                        }
                    }
                }
                _ => None,
            };
            if !unsure.is_empty() && (found.is_none() || round > 1) {
                late.at = late.at.max(Some(tokio::time::Instant::now() + LATE_RETRY));
                late.why = unsure_why.as_deref().map(unanswered_note);
                late.issues.append(&mut unsure);
            }
            // Nor are those refused as full made again unlooked for: GitHub may have made one
            // (#1774). They wait too, and the run's problems say GitHub didn't answer.
            if let Some(why) = unread.filter(|_| !full.is_empty()) {
                late.at = late.at.max(Some(tokio::time::Instant::now() + LATE_RETRY));
                late.why = Some(unread_note(&why));
                unsure_steps.extend(full.iter().map(|(step, _)| step.clone()));
                unsure_why.get_or_insert(why);
                late.issues.append(&mut full);
            }
            making = Vec::new();
            for (step, issue) in unsure.into_iter().chain(full) {
                let found = found
                    .as_deref()
                    .and_then(|subs| step_issue_in(subs, run_id, &step, &mut claim));
                let Some((sub, earlier)) = found else {
                    making.push((step, issue));
                    continue;
                };
                let mut sub = sub.clone();
                if earlier {
                    taken.extend(take_over(&sub.id, &step, &issue, &run_name, agent));
                    (sub.title, sub.body) = (issue.title, issue.body);
                }
                steps.insert(step, sub);
            }
            if making.is_empty() {
                break;
            }
            let issues: Vec<NewIssue> = making.iter().map(|(_, n)| n.clone()).collect();
            placed = tracker
                .place(&mut chain, &issues, &[], &mut problems, Wait::Never)
                .await;
        }
        // The run's problems say GitHub didn't answer for them, not that its limit was reached.
        let was_unsure = |step: &String| unsure_steps.contains(step);
        if late.issues.iter().any(|(step, _)| was_unsure(step)) {
            late.unanswered = unsure_why;
        }
        if !late.issues.is_empty() {
            let note = late_note(late.issues.len(), late.unanswered.as_deref());
            problems.push(note.clone());
            late.note = Some(note);
        }
        let first = chain.first().map(|i| i.number);
        let run_issue = chain.pop().context("the run has no issue")?;
        if !late.issues.is_empty() {
            let under = chain.get(first_parent..).unwrap_or_default();
            late.under = under.iter().map(|i| i.number).collect();
        }
        let continues = first.filter(|n| *n != run_issue.number);
        let mut ops = Vec::new();
        if !run_issue.open {
            ops.push(issue_op(
                "reopenIssue",
                "ReopenIssueInput",
                json!({ "issueId": run_issue.id }),
            ));
        }
        // Issues that were there already get the owner as assignee too.
        let assign: Vec<&Issue> = std::iter::once(&run_issue)
            .filter(|_| matches!(plan.track, Some(Track::Issue(_))))
            .chain(
                plan.steps
                    .iter()
                    .filter(|s| s.issue.is_some())
                    .filter_map(|s| steps.get(&s.id)),
            )
            .collect();
        for issue in assign {
            ops.push(op(
                "addAssigneesToAssignable",
                "AddAssigneesToAssignableInput",
                json!({ "assignableId": issue.id, "assigneeIds": [tracker.assignee(&issue.id)] }),
            ));
        }
        for step in &plan.steps {
            let Some(issue) = steps.get(&step.id) else {
                continue;
            };
            for dep in &step.after {
                if let Some(blocking) = steps.get(dep) {
                    ops.push(op(
                        "addBlockedBy",
                        "AddBlockedByInput",
                        json!({ "issueId": issue.id, "blockingIssueId": blocking.id }),
                    ));
                }
            }
        }
        let (plan_issues, comments) =
            texts::PlanIssues::of(&tracker, plan, places, &steps, &mut problems).await;
        let texts = IssueTexts::from(plan_issues.texts(&tracker.config, plan));
        // Found In progress with no run here working on it, it had none (#2523).
        let before = run_issue
            .status
            .clone()
            .filter(|name| !tracker.status_is(name, Status::InProgress));
        let (working, previous) = Working::hold(&tracker, &run_issue, before);
        let mut run = Run {
            issue: StepIssue::from(&run_issue),
            previous,
            working,
            own_issue: made_by_a_run(&run_issue),
            continues,
            texts,
            plan_issues,
            comments,
            steps: steps
                .iter()
                .map(|(id, i)| (id.clone(), StepIssue::from(i)))
                .collect(),
            made: created,
            tracker,
            run_id: run_id.to_owned(),
            agent: agent.to_owned(),
            problems,
            last: HashMap::new(),
            open_runs,
            claim,
            record: Record::new(plan, info, None),
            late,
            refs: IssueRefs::default(),
            kept: Kept::default(),
            completed: Vec::new(),
            close_problems: Vec::new(),
            pending_closes: None,
        };
        run.issue.reopened |= !run.issue.open;
        run.issue.open = true;
        run.seed_record().await;
        // Nor for the rest: what the pacer would hold back is done later too.
        let wait = Wait::Never;
        run.post_record(wait).await;
        let what = "taking over earlier runs' sub-issues";
        run.apply_ops_by("TakeOver", taken, what, wait).await;
        run.apply_ops_by("LinkIssues", ops, "linking the issues", wait)
            .await;
        if run.tracker.board.is_some() {
            run.put_on_board(plan, None).await;
        }
        Ok(run)
    }

    /// Puts the run's issues on the board: the run in progress (by its agent), its
    /// steps to do (by who will do them); with `only`, just the issues of those steps.
    async fn put_on_board(&mut self, plan: &Plan, only: Option<&[String]>) {
        let wanted = |step: &str| only.is_none_or(|only| only.iter().any(|s| s == step));
        let mut missing: Vec<(Option<String>, String)> = Vec::new();
        if only.is_none() && self.issue.item.is_none() {
            missing.push((None, self.issue.id.clone()));
        }
        for (step, issue) in &self.steps {
            if wanted(step) && issue.item.is_none() {
                missing.push((Some(step.clone()), issue.id.clone()));
            }
        }
        let ids: Vec<String> = missing.iter().map(|(_, id)| id.clone()).collect();
        let added = self.tracker.board_add(&ids).await;
        for ((step, _), result) in missing.into_iter().zip(added) {
            match (step, result) {
                (None, Ok(item)) => self.issue.item = Some(item),
                (Some(step), Ok(item)) => {
                    if let Some(s) = self.steps.get_mut(&step) {
                        s.item = Some(item);
                    }
                }
                (step, Err(e)) => self.problem(format!(
                    "putting {} on the board: {e:#}",
                    step.map(|s| format!("step {s}'s issue"))
                        .unwrap_or_else(|| "the run's issue".into())
                )),
            }
        }
        let mut ops = Vec::new();
        if only.is_none()
            && let Some(item) = &self.issue.item
        {
            ops.extend(self.tracker.status_op(item, Status::InProgress));
            ops.extend(self.tracker.agent_op(item, &self.agent));
        }
        for step in plan.steps.iter().filter(|s| wanted(&s.id)) {
            let Some(item) = self.steps.get(&step.id).and_then(|s| s.item.clone()) else {
                continue;
            };
            ops.extend(self.tracker.status_op(&item, Status::Todo));
            ops.extend(self.tracker.agent_op(&item, &self.planned_agent(step)));
        }
        self.apply_ops("BoardFields", ops, "setting the board's fields")
            .await;
    }

    /// Files an issue for each gap of the production readiness report that step `step`'s
    /// signed `ready:gaps` check listed (see [`crate::ready`]), once the step is done and
    /// verified: a sub-issue of the run's issue, labeled `readiness`, ready to plan, with
    /// what done means. A gap a sub-issue of the run's issue was filed for already (its
    /// marker) isn't filed again. The step's issue lists the issues filed. Nothing goes on
    /// GitHub if the step may hold Microsoft 365 content (`m365`).
    async fn file_gaps(&mut self, step: &Step, state: &StepState, m365: bool) {
        let StepState::Done {
            evidence: Some(evidence),
            verified: true,
            ..
        } = state
        else {
            return;
        };
        if !step.checks.iter().any(|c| c == crate::ready::GAPS) {
            return;
        }
        let Some(check) = evidence
            .checks
            .iter()
            .find(|c| c.name == crate::ready::GAPS && c.passed)
        else {
            return;
        };
        if m365 {
            self.problem(format!(
                "step '{}' may hold Microsoft 365 content, so its readiness gaps aren't filed on GitHub",
                step.id
            ));
            return;
        }
        let (gaps, count) = crate::ready::parse_gaps(&check.output);
        if let Some(count) = count
            && count > gaps.len()
        {
            self.problem(format!(
                "only {} of the {count} readiness gaps of step '{}' were in its check's output, so only they are filed",
                gaps.len(),
                step.id
            ));
        }
        if gaps.is_empty() {
            return;
        }
        let filed_before: HashSet<String> = match self
            .tracker
            .issues_in(&self.issue.repo, &[self.issue.number])
            .await
        {
            Ok(mut found) => found
                .remove(&self.issue.number)
                .map(|i| {
                    i.subs
                        .iter()
                        .filter_map(|s| crate::ready::marked_gap(&s.body))
                        .collect()
                })
                .unwrap_or_default(),
            Err(e) => {
                self.problem(format!(
                    "the readiness gaps of step '{}' weren't filed: the run's issue can't be read: {e:#}",
                    step.id
                ));
                return;
            }
        };
        let parent = self
            .issue
            .repo
            .eq_ignore_ascii_case(&self.tracker.config.repo)
            .then_some(self.issue.number);
        let run = run_name(self.record.info.plan, &self.run_id);
        let mut filed = Vec::new();
        for gap in gaps.iter().filter(|g| !filed_before.contains(&g.id)) {
            let issue = IssueToFile {
                title: safe(&gap.title(), 200),
                body: safe(&gap.body(&run), MAX_TEXT),
                kind: Kind::Enhancement,
                parent,
                labels: vec![crate::ready::LABEL.to_owned()],
            };
            match self.tracker.file_issue(&issue).await {
                Ok(made) => {
                    for p in &made.problems {
                        self.problem(format!("readiness gap {} (#{}): {p}", gap.id, made.number));
                    }
                    filed.push(format!("- #{} {}", made.number, made.title));
                }
                Err(e) => self.problem(format!("readiness gap {} wasn't filed: {e:#}", gap.id)),
            }
        }
        if filed.is_empty() {
            return;
        }
        if let Some(subject) = self.steps.get(&step.id).map(|s| s.id.clone()) {
            let body = format!(
                "Filed an issue for each gap of the readiness report, ready to plan:\n\n{}",
                filed.join("\n")
            );
            let comment = tracking_comment(&subject, &body);
            self.apply_ops("ReadinessGaps", vec![comment], "listing the readiness gaps")
                .await;
        }
    }

    /// Follows step `step` to `state` in the plan record and on its issue. When what it
    /// ended with may hold Microsoft 365 content (`m365`, see [`holds_m365`]), its comment
    /// and its line in the record leave that out. A step whose issue is still to make (see
    /// [`Late::issues`]) is followed on it from where it is once it is made.
    pub(super) async fn update(&mut self, step: &Step, state: &StepState, m365: bool) {
        self.note_step(step, state, m365).await;
        self.file_gaps(step, state, m365).await;
        if self.late.issues.iter().any(|(id, _)| *id == step.id) {
            self.late
                .states
                .insert(step.id.clone(), (state.clone(), m365));
            return;
        }
        if self.late.record && self.steps.contains_key(&step.id) {
            // Its issue's comments link the plan record: it goes first.
            self.post_record(Wait::Paced).await;
        }
        self.follow_step(step, state, m365).await;
    }

    /// Follows step `step` to `state` on its issue, if it has one (see [`Run::update`]).
    async fn follow_step(&mut self, step: &Step, state: &StepState, m365: bool) {
        let Some(issue) = self.steps.get(&step.id).cloned() else {
            return;
        };
        let mut ops = Vec::new();
        let mut closing = Vec::new();
        let comment = |body: String| tracking_comment(&issue.id, &body);
        let (status, who, open) = match state {
            StepState::Waiting | StepState::WaitingForPeer { .. } => return,
            StepState::Running { peer, .. } => {
                let (status, who) = if step.approve {
                    (Status::InReview, self.person(peer))
                } else if step.pr {
                    // Its pull request is open: it waits for a review and a merge.
                    (Status::InReview, peer.clone())
                } else {
                    (Status::InProgress, peer.clone())
                };
                if self.last.get(&step.id) == Some(&(status, who.clone())) {
                    return;
                }
                if !issue.open {
                    ops.push(issue_op(
                        "reopenIssue",
                        "ReopenIssueInput",
                        json!({ "issueId": issue.id }),
                    ));
                }
                if self.record.announced.insert((step.id.clone(), who.clone())) {
                    ops.push(comment(self.start_comment(step, &who)));
                }
                (status, who, true)
            }
            StepState::Done {
                peer,
                output,
                evidence,
                verified,
                model,
                note,
                ..
            } => {
                let who = if step.approve {
                    self.person(peer)
                } else {
                    peer.clone()
                };
                let to_merge = !step.approve
                    && evidence
                        .as_ref()
                        .and_then(|e| e.git.as_ref())
                        .is_some_and(|g| g.commit.is_some());
                ops.push(comment(done_comment(
                    step,
                    &who,
                    output,
                    evidence.as_ref(),
                    *verified,
                    &self.run_id,
                    self.record.info.plan,
                    model.as_deref(),
                    note.as_deref(),
                    self.keeper(step, state, m365),
                )));
                if to_merge {
                    (Status::InReview, who, true)
                } else {
                    // GitHub may have closed even the PR step's own issue on merge,
                    // and a person may already have reopened it. Done on the board
                    // can itself close it, so skip both writes in that case.
                    match self.read_for_close(&issue).await {
                        Err(e) => {
                            self.close_problems
                                .push(issue.skipped(&safe(&format!("{e:#}"), 500)));
                            self.apply_ops("StepUpdate", ops, "commenting on a step issue")
                                .await;
                            return;
                        }
                        Ok(now) if now.open => {
                            closing.push((ops.len(), issue.clone()));
                            ops.push(issue.close());
                        }
                        Ok(_) => {}
                    }
                    (Status::Done, who, false)
                }
            }
            StepState::Failed {
                peer,
                error,
                evidence,
                verified,
                model,
                note,
                machine_stop: _,
                judged: _,
            } => {
                let who = peer
                    .as_deref()
                    .map(|p| self.person(p))
                    .unwrap_or_else(|| self.planned_agent(step));
                ops.push(comment(failed_comment(
                    step,
                    peer.as_deref().map(|_| who.as_str()),
                    error,
                    evidence.as_ref(),
                    *verified,
                    &self.run_id,
                    self.record.info.plan,
                    model.as_deref(),
                    note.as_deref(),
                    self.keeper(step, state, m365),
                )));
                (Status::Todo, who, issue.open)
            }
            StepState::Skipped { reason } => {
                ops.push(comment(format!(
                    "⏭️ Step `{}` of {} was skipped: {}. This issue is back to do.",
                    step.id,
                    run_name(self.record.info.plan, &self.run_id),
                    safe(reason, 500)
                )));
                (Status::Todo, self.planned_agent(step), issue.open)
            }
            StepState::Cancelled { peer, by, why } => {
                let who = peer
                    .as_deref()
                    .map(|p| self.person(p))
                    .unwrap_or_else(|| self.planned_agent(step));
                ops.push(comment(format!(
                    "Step `{}` of {} was cancelled by {}. This issue is back to do.",
                    step.id,
                    run_name(self.record.info.plan, &self.run_id),
                    comments::cancellation_actor(by, why.as_deref())
                )));
                (Status::Todo, who, issue.open)
            }
        };
        if let Some(item) = &issue.item {
            ops.extend(self.tracker.status_op(item, status));
            ops.extend(self.tracker.agent_op(item, &who));
        }
        self.last.insert(step.id.clone(), (status, who));
        let what = format!("updating step {}'s issue", step.id);
        let attempted = !closing.is_empty();
        let closed = self.close_ops("StepUpdate", ops, closing, &what).await;
        if let Some(s) = self.steps.get_mut(&step.id) {
            if !s.open && matches!(state, StepState::Running { .. }) {
                s.reopened = true;
            }
            s.open = open || (attempted && !closed.contains(&issue.id));
        }
    }

    /// Ends the run on its issue: the verdict, then done (nothing left to merge), in
    /// review (its steps' work waits for pull requests, on a board with an In review status)
    /// or back where it was before the run
    /// set it In progress (to do if that was Done and the issue is open: the board would close
    /// it), with its Agent field cleared and, if it stays open, a comment saying what merged
    /// and what is left (see [`left_comment`]). While another run works on it, as its issue or
    /// a step's, it stays open and In progress (#2813), and closes once settled (see
    /// [`Tracker::settle`]). An issue a person named (`track: #N`, see [`made_by_a_run`]), or one
    /// continuing it, always goes back where it was, and stays open. A run that passed once
    /// the pull requests of its steps merged first closes its own step issues they left open
    /// (see [`Run::close_merged`]), and the step issues that ended runs left open on the issues
    /// it finished, as not planned (see [`Run::close_superseded`]).
    pub(super) async fn finish(&mut self, run: &RunRecord) {
        let succeeded = superseding::succeeded(run);
        self.record.verdict = Some((run.passed(), run.verdict_line()));
        self.record.ended = Some(crate::runs::unix_now());
        self.edit_record().await;
        let mut comment = run_comment(
            run,
            &self.steps,
            &self.tracker.login,
            self.record.comment.as_ref().map(|c| c.url.as_str()),
        );
        let now = match self.tracker.issues(&[self.issue.number]).await {
            Ok(mut now) => now.remove(&self.issue.number),
            Err(e) => {
                self.problem(format!("reading the run's issue: {e:#}"));
                self.close_problems.push(self.issue.skipped(&format!(
                    "could not read its sub-issues: {}",
                    safe(&format!("{e:#}"), 500)
                )));
                None
            }
        };
        // Whether the issue is open now: a person may have closed it while the run ran.
        let open = now.as_ref().map_or(self.issue.open, |i| i.open);
        let reopened = now.as_ref().is_some_and(|i| i.reopened) && !self.issue.reopened;
        let subs = now.as_ref().map_or(&[][..], |i| i.subs.as_slice());
        let mut ours: HashSet<String> = self.steps.values().map(|s| s.id.clone()).collect();
        let mut closed = HashSet::new();
        let pulls = merged_pulls(run);
        if succeeded {
            self.pending_closes = pulls.as_ref().map(|_| BTreeMap::new());
            // Its own step issues count by their markers too, even those its saved state lost.
            let own = self.own_step_issues(run, subs).await;
            ours.extend(own.iter().map(|(_, issue)| issue.id.clone()));
            closed = self.close_merged(run, &own, pulls.as_deref()).await;
            if let Some(pulls) = &pulls {
                closed.extend(self.close_superseded(run, pulls, open && !reopened).await);
                for (_, issue) in own {
                    if issue.completed || closed.contains(&issue.id) {
                        self.completed.push(StepIssue::from(&issue).reference());
                    }
                }
            }
        }
        let open_subs: Vec<&Issue> = subs
            .iter()
            .filter(|s| s.open && !closed.contains(&s.id))
            .collect();
        let unread_subs = now.as_ref().is_some_and(|i| {
            i.summary.1.saturating_sub(i.summary.0) > subs.iter().filter(|s| s.open).count() as u64
        });
        // A run that passed leaves its own issue open only while some of its sub-issues
        // are: in review if they are all its own steps' (waiting for pull requests) and the
        // board has an In review status, else back where it was (other work). Either way it
        // is closed once they all are. While another run works on it, as its issue or a
        // step's, it stays open and In progress: In progress means a plan works on it now
        // (#2813). The run gives up its hold first, so of runs that end at once only the last
        // finds none.
        self.claim.release();
        let others =
            self.working.release() || self.claim.others_use(&self.issue.repo, self.issue.number);
        let closes = succeeded && self.own_issue && !reopened;
        let unmerged = pulls.is_none() && run.steps.iter().any(|s| s.step.pr);
        if open && now.is_some() {
            let why = if reopened {
                Some("it was reopened".to_owned())
            } else if others {
                Some("another run still works on it".to_owned())
            } else if !succeeded {
                Some("the run did not pass".to_owned())
            } else if !self.own_issue {
                Some(match self.continues {
                    Some(n) => format!("it continues #{n} and may hold other work"),
                    None => "it was named with track: #N and may hold other work".to_owned(),
                })
            } else if unmerged {
                Some("not all of the run's pull requests were confirmed merged".to_owned())
            } else if unread_subs {
                Some("GitHub did not return all open sub-issues".to_owned())
            } else if !open_subs.is_empty() {
                let left = open_subs
                    .iter()
                    .map(|s| format!("{}#{}", s.repo, s.number))
                    .collect::<Vec<_>>();
                Some(format!("still open: {}", left.join(", ")))
            } else {
                None
            };
            if let Some(why) = why {
                self.close_problems.push(self.issue.skipped(&why));
            }
        }
        let no_review = self
            .tracker
            .board
            .as_ref()
            .and_then(|b| b.status.as_ref())
            .is_some_and(|f| f.exact(Status::InReview).is_none());
        let status = if others || now.is_none() || unread_subs {
            None
        } else if closes && !unmerged && open_subs.is_empty() {
            Some(Status::Done)
        } else if closes && !no_review && open_subs.iter().all(|s| ours.contains(&s.id)) {
            Some(Status::InReview)
        } else {
            None
        };
        // Back where it was, unless another run works on it too. One left open says what
        // merged and what is left.
        let back = status.is_none() && !others;
        if back && open {
            let to = self
                .issue
                .item
                .as_ref()
                .and_then(|_| self.tracker.earlier_status(self.previous.as_deref(), open));
            comment += &format!(
                "\n\n{}",
                left_comment(
                    run,
                    &|step| self.steps.get(step).map(|i| i.number),
                    &pulls_merged(run),
                    to.as_deref()
                )
            );
        }
        if succeeded && !self.own_issue {
            let why = match self.continues {
                Some(n) => format!("continues #{n}"),
                None => format!("was named with `track: #{}`", self.issue.number),
            };
            comment += &format!(
                "\n\nThis issue stays open: a run closes only an issue it made (`track: <title>`, \
                 or no `track:`), and this one {why}, so it may hold other work."
            );
        }
        let mut ops = vec![tracking_comment(&self.issue.id, &comment)];
        let mut closing = Vec::new();
        if open && status == Some(Status::Done) {
            closing.push((ops.len(), self.issue.clone()));
            ops.push(self.issue.close());
        }
        if let Some(item) = self.issue.item.clone() {
            match status {
                Some(status) => ops.extend(self.tracker.status_op(&item, status)),
                // To do instead of Done while the issue is open: the board's workflow would
                // close it (#801).
                None if back => ops.extend(self.tracker.back_from_in_progress_ops(
                    &item,
                    self.previous.as_deref(),
                    open,
                )),
                None => {}
            }
        }
        let closed = self
            .close_ops("RunEnd", ops, closing, "ending the run's issue")
            .await;
        let finished = closed.contains(&self.issue.id);
        if succeeded && pulls.is_some() {
            if finished || now.as_ref().is_some_and(|i| i.completed) {
                self.completed.push(self.issue.reference());
            } else if closes
                && open
                && let Some(pending) = &mut self.pending_closes
            {
                pending.insert(self.issue.id.clone(), self.issue.reference());
            }
            let mut seen = HashSet::new();
            self.completed.retain(|i| seen.insert(i.url.clone()));
        }
        if let Some(store) = self.open_runs.clone() {
            if closes && open && !finished {
                self.settle_later(self.issue.number, self.issue.last_reopen.clone());
            }
            let (mut numbers, reopens) = match store.load(&self.tracker.config) {
                Ok(found) => found,
                Err(err) => {
                    self.problem(format!("reading open run issues: {err:#}"));
                    return;
                }
            };
            numbers.retain(|num| *num != self.issue.number);
            if !numbers.is_empty() {
                let mut tracker = self.tracker.clone();
                tracker.config.open_runs = numbers;
                tracker.config.accepted_reopens = reopens;
                if let Err(err) = settle_tracker(&store, &mut tracker).await {
                    self.problem(format!("settling earlier runs: {err:#}"));
                }
            }
        }
    }

    /// Closes as not planned the step issues that ended runs left open on the issues it
    /// finished, the runs this one superseded by passing with its pull requests (`pulls`)
    /// merged (see [`superseded_runs`]). It finished those of the issues of its work (see
    /// [`superseding::work_of`]) closed as completed now, and its own issue when a run made it
    /// and it is still `open`: it closes that as completed as it ends, or once its sub-issues
    /// are, the superseded runs' step issues under it among them. A superseded run's own
    /// issue goes to the run issues settled below once every
    /// issue of its work is finished, and closes once all its sub-issues are. Returns the ids
    /// of the step issues it closed.
    async fn close_superseded(
        &mut self,
        run: &RunRecord,
        pulls: &[Merged],
        open: bool,
    ) -> Vec<String> {
        let work = superseding::work_of(run, &self.tracked()).all;
        let mut done = match superseding::finished_issues(&self.tracker, &work).await {
            Ok(done) => done,
            Err(err) => {
                self.problem(format!("reading the issues it worked on: {err:#}"));
                return Vec::new();
            }
        };
        // The parent may need superseded sub-issues closed first. Count the parent
        // in the saved record only once RunEnd actually succeeds.
        self.completed.clone_from(&done);
        let own = self.issue.reference();
        let at = superseding::place(&own);
        let is_own = |i: &IssueRef| at.is_some() && superseding::place(i) == at;
        if self.own_issue && open && !done.iter().any(is_own) {
            done.extend(work.iter().find(|i| is_own(i)).cloned());
        }
        let Some(runs_dir) = self.record.info.runs.clone() else {
            return Vec::new();
        };
        if done.is_empty() {
            return Vec::new();
        }
        let by = DoneBy {
            run: self.run_id.clone(),
            plan: self.record.info.plan,
            resumes: self.record.info.resumes.as_ref().map(|r| r.run.clone()),
            pulls: pulls.iter().map(|p| (p.number, p.url.clone())).collect(),
            finished: None,
            done,
        };
        let done_by = by.clone();
        let found = tokio::task::spawn_blocking(move || superseded_runs(&runs_dir, &done_by))
            .await
            .unwrap_or_default();
        let mut ids = Vec::new();
        for earlier in found {
            match superseding::close_superseded(&self.tracker, &earlier, &by).await {
                Ok(closed) => {
                    ids.extend(closed.ids);
                    for problem in closed.problems {
                        self.problem(problem);
                    }
                    if let Some(n) = closed.run_issue.filter(|n| *n != self.issue.number) {
                        // Run issues settle in their own repository's store: one in another
                        // repository than this run's tracker can't be kept here.
                        let repo = earlier
                            .repo
                            .as_deref()
                            .or_else(|| Some(earlier.issue.as_ref()?.location()?.1))
                            .unwrap_or_default();
                        if repo.eq_ignore_ascii_case(&self.tracker.config.repo) {
                            self.settle_later(n, closed.run_issue_reopen);
                        } else {
                            self.problem(format!(
                                "{repo}#{n}, the issue of {}, is in another repository than this \
                                 run's: close it once all its sub-issues are",
                                run_name(earlier.plan, &earlier.run)
                            ));
                        }
                    }
                }
                Err(err) => self.problem(format!(
                    "closing the step issues of {} left open: {err:#}",
                    run_name(earlier.plan, &earlier.run)
                )),
            }
        }
        ids
    }

    /// Adds run issue `number` to those settled once all their sub-issues are closed (see
    /// [`settle_tracker`]), having accepted its last reopen `reopen`, if any.
    fn settle_later(&mut self, number: u64, reopen: Option<String>) {
        let Some(store) = self.open_runs.clone() else {
            return;
        };
        let config = &self.tracker.config;
        if let Err(err) = superseding::keep_to_settle(&store, config, number, reopen) {
            self.problem(format!("saving the tracker: {err:#}"));
        }
    }

    /// Known step issues, plus ones recovered by marker from the run's sub-issues.
    /// An issue with another parent or a failed link needs a separate read.
    async fn own_step_issues(&mut self, run: &RunRecord, subs: &[Issue]) -> Vec<(String, Issue)> {
        let resumes = self.record.info.resumes.as_ref().map(|r| r.run.as_str());
        let runs: Vec<&str> = std::iter::once(self.run_id.as_str())
            .chain(resumes)
            .collect();
        let mut own: Vec<_> = subs
            .iter()
            .filter_map(|sub| {
                let step = match self.steps.iter().find(|(_, known)| known.id == sub.id) {
                    Some((step, _)) => step,
                    None => {
                        let marked = |s: &&Step| runs.iter().any(|r| made_for_step(sub, r, &s.id));
                        &self.record.plan.steps.iter().find(marked)?.id
                    }
                };
                Some((step.clone(), sub.clone()))
            })
            .collect();
        let mut missing = BTreeMap::<&str, Vec<_>>::new();
        let mut seen: HashSet<_> = subs.iter().map(|s| &s.id).collect();
        seen.insert(&self.issue.id);
        for (step, known) in &self.steps {
            if seen.insert(&known.id) {
                missing.entry(&known.repo).or_default().push((step, known));
            }
        }
        for (repo, steps) in missing {
            let numbers: Vec<_> = steps.iter().map(|(_, i)| i.number).collect();
            let found = self.tracker.find_issues_in(repo, &numbers).await;
            for (step, known) in steps {
                let why = match &found {
                    Ok((issues, missing)) => match issues.get(&known.number) {
                        Some(issue) if issue.id == known.id => {
                            own.push((step.clone(), issue.clone()));
                            continue;
                        }
                        Some(_) => "the issue changed".to_owned(),
                        None => format!("could not read the issue: {}", missing[&known.number]),
                    },
                    Err(err) => format!("could not read the issue: {err:#}"),
                };
                self.close_problems.push(known.skipped(&safe(&why, 500)));
                if known.open
                    && run
                        .steps
                        .iter()
                        .any(|s| s.step.id == *step && matches!(s.state, StepState::Done { .. }))
                    && let Some(pending) = &mut self.pending_closes
                {
                    pending.insert(known.id.clone(), known.reference());
                }
            }
        }
        own
    }

    /// A safety net for step updates or pull requests that missed an issue. Once all
    /// pulls merged, attribution determines the comment, not eligibility for closure.
    async fn close_merged(
        &mut self,
        run: &RunRecord,
        own: &[(String, Issue)],
        pulls: Option<&[Merged]>,
    ) -> HashSet<String> {
        let name = run_name_first(self.record.info.plan, &self.run_id);
        let (mut ops, mut closing) = (Vec::new(), Vec::new());
        for (step, issue) in own.iter().filter(|(_, issue)| issue.open) {
            let known = self.steps.get(step).filter(|known| known.id == issue.id);
            let current = StepIssue::from(issue);
            if known.is_some_and(|known| !known.open)
                || (issue.reopened && !known.is_some_and(|known| known.reopened))
            {
                self.close_problems.push(current.skipped("it was reopened"));
                continue;
            }
            let Some(crate::runs::StepRecord {
                step: ended,
                state: StepState::Done { evidence, .. },
                ..
            }) = run.steps.iter().find(|s| s.step.id == *step)
            else {
                self.close_problems
                    .push(current.skipped(&format!("step {step} did not finish as done")));
                continue;
            };
            if self.other_run(&current) {
                self.close_problems
                    .push(current.skipped("another run still works on it"));
                if let Some(pending) = &mut self.pending_closes {
                    pending.insert(current.id.clone(), current.reference());
                }
                continue;
            }
            let comment = if let Some(pulls) = pulls {
                let mut with = pulls_with(&self.record.plan, step, pulls);
                if with.is_empty() {
                    with = pulls.iter().collect();
                }
                merged_comment(&name, step, &with)
            } else if !ended.approve
                && evidence
                    .as_ref()
                    .and_then(|e| e.git.as_ref())
                    .is_some_and(|git| git.commit.is_some())
            {
                self.close_problems.push(current.skipped(&format!(
                    "step {step} has changes waiting for a pull request to merge"
                )));
                continue;
            } else {
                format!("{name} passed and step `{step}` is done.")
            };
            ops.push(tracking_comment(&issue.id, &comment));
            ops.push(current.close());
            closing.push((ops.len() - 1, current));
            if let Some(item) = known.and_then(|known| known.item.as_deref()) {
                ops.extend(self.tracker.status_op(item, Status::Done));
            }
        }
        self.close_ops(
            "StepsMerged",
            ops,
            closing,
            "updating completed step issues",
        )
        .await
    }

    /// When to do what is late (see [`Run::catch_up`]): once the account's pacer would let
    /// a request go, and not before [`Late::at`]; none if nothing is late.
    pub(super) fn late_due(&self) -> Option<tokio::time::Instant> {
        if self.late.is_empty() {
            return None;
        }
        let mut due = self.late.at.unwrap_or_else(tokio::time::Instant::now);
        if let Some(pacer) = &self.tracker.pacer {
            due = due.max(pacer.free_at(1));
        }
        Some(due)
    }

    /// Does what is late, waiting for the account's pacer as `wait` says: posts the plan
    /// record, makes the changes the pacer held back, then the step issues (see
    /// [`Run::make_late`]), looking first for those GitHub may have made. What the pacer holds
    /// back again, GitHub refuses again for a secondary rate limit, or GitHub doesn't answer
    /// for again, stays late. The run's issues are then kept for a restart as they are (see
    /// [`Run::share`]).
    pub(super) async fn catch_up(&mut self, plan: &Plan, wait: Wait) {
        self.late.at = None;
        if self.late.record {
            self.post_record(wait).await;
        }
        for (name, ops, what) in std::mem::take(&mut self.late.ops) {
            self.apply_ops_by(&name, ops, &what, wait).await;
        }
        if !self.late.issues.is_empty() || !self.late.links.is_empty() {
            self.make_late(plan, wait).await;
        }
        self.share(plan);
    }

    /// Makes the step issues still to make under the run's issue (or the one that continues
    /// it once it is full), and links the issues steps name that weren't linked yet. Each
    /// step's issue is looked for first among the sub-issues of the run's issue and of those
    /// continuing it that they were asked for under ([`Late::under`]), so none is made twice:
    /// the one this run made for it (see [`made_for_step`]), which GitHub may have made while
    /// it didn't answer, else an open one with the step's marker that no run at the same time
    /// works on, as when a later run tracks the same steps. Only the steps without one get a
    /// new issue, with the assignee, labels and type they would have had; when those issues
    /// can't be read, none does. Those GitHub refuses as the run's issue is full are looked
    /// for again under it before they are made under the issue that continues it (#1774), and
    /// wait to be looked for again when it can't be read.
    /// The tasks sent from then on carry each issue found or made,
    /// the run keeps it for a restart (see [`Run::share`]), and it follows its step (see
    /// [`Run::follow_late`]).
    async fn make_late(&mut self, plan: &Plan, wait: Wait) {
        let n = self.issue.number;
        let mut numbers = vec![n];
        numbers.extend(self.late.under.iter().filter(|m| **m != n));
        let read = self.tracker.issues_in(&self.issue.repo, &numbers).await;
        let (run_issue, subs) = match read.map(|mut found| (found.remove(&n), found)) {
            Ok((Some(issue), mut others)) => {
                let mut subs = issue.subs.clone();
                subs.extend(sub_issues(&mut others, &numbers[1..]));
                (issue, subs)
            }
            other => {
                let why = other.err().map(|e| format!(": {e:#}")).unwrap_or_default();
                self.late.why = Some(format!("the run's issue #{n} couldn't be read{why}"));
                self.late.at = Some(tokio::time::Instant::now() + LATE_RETRY);
                return;
            }
        };
        self.late.why = None;
        let run = run_name_first(self.record.info.plan, &self.run_id);
        let (mut fresh, mut taken, mut new) = (Vec::new(), Vec::new(), Vec::new());
        for (step, issue) in std::mem::take(&mut self.late.issues) {
            let found = step_issue_in(&subs, &self.run_id, &step, &mut self.claim);
            let Some((sub, earlier)) = found else {
                new.push((step, issue));
                continue;
            };
            if earlier {
                taken.extend(take_over(&sub.id, &step, &issue, &run, &self.agent));
            }
            self.steps.insert(step.clone(), StepIssue::from(sub));
            fresh.push(step);
        }
        let links = std::mem::take(&mut self.late.links);
        let link: Vec<(&str, &Issue)> = links.iter().map(|(s, i)| (s.as_str(), i)).collect();
        let mut chain = vec![run_issue];
        let mut problems = Vec::new();
        let unpaced = self.tracker.pacer.is_none();
        let mut making = new;
        // GitHub may have made the one it refused as the issue they went under was full that
        // filled it (#1774): those refused as full are looked for there first, and only the
        // missing ones are made again under the issue that continues it (none when those
        // issues can't be read: they are looked for again later).
        for round in 1..=PLACING_ROUNDS {
            let issues: Vec<NewIssue> = making.iter().map(|(_, issue)| issue.clone()).collect();
            let linking: &[(&str, &Issue)] = if round == 1 { &link } else { &[] };
            let placed = self
                .tracker
                .place(&mut chain, &issues, linking, &mut problems, wait)
                .await;
            if round == 1 {
                self.late.links = placed.held.iter().map(|i| links[*i].clone()).collect();
            }
            // Those that went under the issues continuing the run's, once it was full, are
            // looked for there too.
            for parent in &chain[1..] {
                if !self.late.under.contains(&parent.number) {
                    self.late.under.push(parent.number);
                }
            }
            if let Some(why) = &placed.refused {
                let note = unmarked(plan.kind, why);
                if !problems.contains(&note) {
                    problems.push(note);
                }
            }
            // Those refused as full are made again while the issues continuing it have room.
            let again = placed.continued && round < PLACING_ROUNDS;
            let mut full = Vec::new();
            let results = making.into_iter().zip(placed.made).enumerate();
            for (i, ((step, mut issue), result)) in results {
                if result.is_err() && placed.refused.is_some() {
                    (issue.labels, issue.issue_type) = (Vec::new(), None);
                }
                match result {
                    Ok(made) => {
                        self.claim.take(&made);
                        self.made.note(&made);
                        // GitHub made it without its parent: it is linked later.
                        if placed.held_made.contains(&i) {
                            self.late.links.push((step.clone(), made.clone()));
                        }
                        self.steps.insert(step.clone(), StepIssue::from(&made));
                        fresh.push(step);
                    }
                    Err(e) if again && refused_as_full(&e) => full.push((step, issue)),
                    Err(e) if held_back(&e) || unanswered(&e) => {
                        if unanswered(&e) {
                            // GitHub may have made it: it is looked for again first.
                            let retry = tokio::time::Instant::now() + LATE_RETRY;
                            self.late.at = self.late.at.max(Some(retry));
                            self.late.why = Some(unanswered_note(&format!("{e:#}")));
                        } else if unpaced {
                            self.late.at = self.late.at.max(Some(retry_at(&e)));
                        }
                        self.late.issues.push((step, issue));
                    }
                    Err(e) => {
                        self.late.states.remove(&step);
                        problems.push(format!("step {step} has no issue: {e:#}"));
                    }
                }
            }
            if full.is_empty() {
                break;
            }
            tokio::time::sleep(LOOKUP_PAUSE).await;
            let numbers: Vec<u64> = chain.iter().map(|i| i.number).collect();
            let subs = match self.tracker.issues_in(&self.issue.repo, &numbers).await {
                Ok(mut found) => sub_issues(&mut found, &numbers),
                Err(e) => {
                    let retry = tokio::time::Instant::now() + LATE_RETRY;
                    self.late.at = self.late.at.max(Some(retry));
                    self.late.why = Some(unread_note(&format!("{e:#}")));
                    self.late.issues.append(&mut full);
                    break;
                }
            };
            making = Vec::new();
            for (step, issue) in full {
                let found = step_issue_in(&subs, &self.run_id, &step, &mut self.claim);
                let Some((sub, earlier)) = found else {
                    making.push((step, issue));
                    continue;
                };
                if earlier {
                    taken.extend(take_over(&sub.id, &step, &issue, &run, &self.agent));
                }
                self.steps.insert(step.clone(), StepIssue::from(sub));
                fresh.push(step);
            }
            if making.is_empty() {
                break;
            }
        }
        for problem in problems {
            self.problem(problem);
        }
        self.late.made += fresh.len();
        if self.late.issues.is_empty() {
            let (note, made) = (self.late.note.take(), self.late.made);
            let unanswered = self.late.unanswered.take();
            self.note_made(note.as_deref(), made, unanswered.as_deref());
        }
        // Before what follows waits for the account's pacer.
        self.share(plan);
        let what = "taking over earlier runs' sub-issues";
        self.apply_ops_by("TakeOver", taken, what, wait).await;
        if !fresh.is_empty() {
            self.follow_late(plan, &fresh, wait).await;
        }
        if self.late.issues.is_empty() {
            self.late.states.clear();
            self.late.under.clear();
        }
    }

    /// Has the issues just made for steps `fresh` follow their steps like the others: each
    /// is blocked by the issues of the steps it runs after and blocks those of the steps that
    /// run after it, goes on the board, and follows its step from where it is, even if the
    /// step has ended.
    async fn follow_late(&mut self, plan: &Plan, fresh: &[String], wait: Wait) {
        let is_fresh = |id: &String| fresh.contains(id);
        let mut ops = Vec::new();
        for step in &plan.steps {
            let Some(issue) = self.steps.get(&step.id) else {
                continue;
            };
            for dep in &step.after {
                if let Some(blocking) = self.steps.get(dep)
                    && (is_fresh(&step.id) || is_fresh(dep))
                {
                    ops.push(op(
                        "addBlockedBy",
                        "AddBlockedByInput",
                        json!({ "issueId": issue.id, "blockingIssueId": blocking.id }),
                    ));
                }
            }
        }
        self.apply_ops_by("LinkIssues", ops, "linking the issues", wait)
            .await;
        if self.tracker.board.is_some() {
            self.put_on_board(plan, Some(fresh)).await;
        }
        for step in plan.steps.iter().filter(|s| is_fresh(&s.id)) {
            if let Some((state, m365)) = self.late.states.remove(&step.id) {
                self.follow_step(step, &state, m365).await;
            }
        }
        self.record.changed = true;
    }

    /// When the run ends: does what is late if the account's pacer lets it within
    /// [`LATE_WAIT`], then gives up on what still is. The run's problems name the steps
    /// that still have no issue, and say what else wasn't done.
    pub(super) async fn end_late(&mut self, plan: &Plan) {
        if self.late.is_empty() {
            return;
        }
        let by = tokio::time::Instant::now() + LATE_WAIT;
        if let Some(due) = self.late_due()
            && due <= by
        {
            tokio::time::sleep_until(due).await;
            self.catch_up(plan, Wait::Until(by)).await;
        }
        let late = std::mem::take(&mut self.late);
        self.note_made(late.note.as_deref(), late.made, late.unanswered.as_deref());
        if !late.issues.is_empty() {
            let steps: Vec<String> = late.issues.into_iter().map(|(step, _)| step).collect();
            let why = late.why.unwrap_or_else(|| {
                let them = if steps.len() == 1 { "it" } else { "them" };
                format!(
                    "GitHub's limit for creating issues didn't allow {them} before the run ended"
                )
            });
            self.problem(format!("{} no issue: {why}", steps_have(&steps)));
        }
        let mut undone = Vec::new();
        if late.record {
            undone.push("posting the plan record".to_owned());
        }
        for (_, _, what) in late.ops {
            if !undone.contains(&what) {
                undone.push(what);
            }
        }
        for (step, issue) in &late.links {
            undone.push(format!(
                "linking {}#{} (step {step}) as a sub-issue",
                issue.repo, issue.number
            ));
        }
        if !undone.is_empty() {
            self.problem(format!(
                "GitHub's limit for creating content didn't allow this before the run ended: {}",
                undone.join("; ")
            ));
        }
    }

    /// Takes up the step issues the run still had to make when its issues were kept
    /// (`kept`, see [`TrackedRun::late`]), as it goes on after a restart: those of its steps
    /// that still have none are made once GitHub's limit allows it (see [`Run::catch_up`]),
    /// looked for first among those GitHub may have made meanwhile, with the labels and type
    /// they would have had. Each then follows its step from where it is, even one that ended
    /// before the restart, and the run's problems say how many were made, as they would have.
    pub(super) async fn take_up_late(&mut self, plan: &Plan, kept: &LateIssues) {
        let steps: Vec<&Step> = plan
            .steps
            .iter()
            .filter(|s| kept.steps.contains(&s.id) && !self.steps.contains_key(&s.id))
            .collect();
        if steps.is_empty() {
            return;
        }
        let marks = self.tracker.marks(plan.kind, &mut self.problems).await;
        let (plan_id, hide) = (self.record.info.plan, self.tracker.config.hide_plan_details);
        for step in &steps {
            let issue = NewIssue {
                title: step_title(step, hide),
                body: step_body(step, &self.run_id, &self.agent, plan_id, hide),
                labels: marks.label.iter().cloned().collect(),
                issue_type: marks.step_type.clone(),
                ..NewIssue::default()
            };
            self.late.issues.push((step.id.clone(), issue));
        }
        // The steps that ended before the restart: their issues follow them from there.
        let mut held = HashSet::new();
        for step in &plan.steps {
            let Some(state) = self.record.info.ended.get(&step.id) else {
                continue;
            };
            let m365 = holds_m365(plan, step, state, &held);
            if m365 && state.finished() {
                held.insert(step.id.clone());
            }
            if steps.iter().any(|s| s.id == step.id) {
                self.late
                    .states
                    .insert(step.id.clone(), (state.clone(), m365));
            }
        }
        self.late.note.clone_from(&kept.note);
        self.late.made = kept.made;
        self.late.unanswered.clone_from(&kept.unanswered);
        self.late.under.clone_from(&kept.under);
    }

    /// Puts how many step issues were made late (`made`) in the run's problems, in place of
    /// what they said when it started without them (`note`): GitHub's limit held them back, or
    /// GitHub didn't answer while making them (`unanswered`, why).
    fn note_made(&mut self, note: Option<&str>, made: usize, unanswered: Option<&str>) {
        let Some(note) = note.filter(|_| made > 0) else {
            return;
        };
        if let Some(said) = self.problems.iter_mut().find(|p| p.as_str() == note) {
            *said = made_note(made, unanswered);
        }
    }
}

/// What a run's problems say when GitHub's limit for creating content held some of its step
/// issues back (see [`Late`]).
const LIMIT_REACHED: &str = "GitHub's limit for creating issues was reached";

/// What a run's problems say when GitHub didn't answer while making some of its step issues,
/// and why (see [`Unanswered`]): not that their labels or type were refused.
fn unanswered_note(why: &str) -> String {
    format!("GitHub didn't answer while making the steps' issues ({why})")
}

/// Why step issues GitHub refused as their parent is full still wait: the issues they were
/// asked for under couldn't be read (`why`) to look for the one GitHub may have made (#1774).
fn unread_note(why: &str) -> String {
    format!("the run's issues couldn't be read: {why}")
}

/// What a run's problems say when it starts without `n` step issues: GitHub's limit held them
/// back, or GitHub didn't answer while making them (`unanswered`, why).
fn late_note(n: usize, unanswered: Option<&str>) -> String {
    let s = plural(n);
    match unanswered {
        Some(why) => {
            let said = unanswered_note(why);
            format!("{said}; {n} step issue{s} will be created later")
        }
        None => format!("{LIMIT_REACHED}; {n} step issue{s} will be created when it allows"),
    }
}

/// What they say instead once `n` of them were made.
fn made_note(n: usize, unanswered: Option<&str>) -> String {
    let (s, were) = if n == 1 { ("", "was") } else { ("s", "were") };
    match unanswered {
        Some(why) => {
            let said = unanswered_note(why);
            format!("{said}; {n} step issue{s} {were} created later")
        }
        None => format!("{LIMIT_REACHED}; {n} step issue{s} {were} created when it allowed"),
    }
}

/// "step a has", or "steps a, b and c have".
fn steps_have(steps: &[String]) -> String {
    match steps {
        [one] => format!("step {one} has"),
        [first @ .., last] => format!("steps {} and {last} have", first.join(", ")),
        [] => "no step has".to_owned(),
    }
}

/// When to try again what GitHub refused for a secondary rate limit (`e`) with no pacer to
/// wait for: once the time GitHub asked to wait is over, else after [`LATE_RETRY`].
fn retry_at(e: &anyhow::Error) -> tokio::time::Instant {
    let wait = e
        .downcast_ref::<api::RateLimited>()
        .and_then(|l| l.retry_after)
        .filter(|wait| !wait.is_zero());
    tokio::time::Instant::now() + wait.unwrap_or(LATE_RETRY)
}

/// The sub-issues of the issues `numbers` among `found`, in their order: those GitHub may have
/// made a run's step issues under.
fn sub_issues(found: &mut HashMap<u64, Issue>, numbers: &[u64]) -> Vec<Issue> {
    numbers
        .iter()
        .filter_map(|n| found.remove(n))
        .flat_map(|issue| issue.subs)
        .collect()
}

/// Step `step`'s issue among `subs`, the sub-issues of the issues run `run_id`'s step issues
/// go under (its issue, and those continuing it), which `claim` takes: the one the run made
/// for it (see [`made_for_step`]), whatever its state, else an open one with the step's marker
/// that no run at the same time works on, which an earlier run made (true: this run takes it
/// over).
fn step_issue_in<'a>(
    subs: &'a [Issue],
    run_id: &str,
    step: &str,
    claim: &mut Claim,
) -> Option<(&'a Issue, bool)> {
    if let Some(own) = subs
        .iter()
        .find(|s| made_for_step(s, run_id, step) && claim.take(s))
    {
        return Some((own, false));
    }
    let marker = step_marker(step);
    subs.iter()
        .find(|s| s.open && s.body.contains(&marker) && claim.take(s))
        .map(|s| (s, true))
}

/// The changes that take `sub`, an earlier run's sub-issue, over for step `step` of run `run`
/// (as [`run_name_first`] says it) of `agent`: the step's title and text (`issue`), and a
/// comment saying so.
fn take_over(sub: &str, step: &str, issue: &NewIssue, run: &str, agent: &str) -> [Op; 2] {
    let said = format!(
        "🔁 {run} of **{agent}** took this issue over for its step `{step}`: the title and text above are that step's now (the earlier run's are in the issue's history)."
    );
    [
        issue_op(
            "updateIssue",
            "UpdateIssueInput",
            json!({ "id": sub, "title": issue.title, "body": issue.body }),
        ),
        tracking_comment(sub, &said),
    ]
}

/// A pull request a run's pull request step saw merged: the step, and the pull request's
/// number and URL.
pub(super) struct Merged {
    pub(super) step: String,
    pub(super) number: u64,
    pub(super) url: String,
}

/// The pull requests of `run`'s pull request steps (see [`pull_result`]), if it has some and
/// each merged.
pub(super) fn merged_pulls(run: &RunRecord) -> Option<Vec<Merged>> {
    let mut pulls = Vec::new();
    for ended in run.steps.iter().filter(|s| s.step.pr) {
        let StepState::Done { output, .. } = &ended.state else {
            return None;
        };
        let (number, url, true) = pull_result(output)? else {
            return None;
        };
        let step = ended.step.id.clone();
        pulls.push(Merged { step, number, url });
    }
    (!pulls.is_empty()).then_some(pulls)
}

/// The pull requests of `run`'s pull request steps that merged, even when others didn't (see
/// [`merged_pulls`], which wants them all).
pub(super) fn pulls_merged(run: &RunRecord) -> Vec<Merged> {
    run.steps
        .iter()
        .filter(|s| s.step.pr)
        .filter_map(|ended| {
            let StepState::Done { output, .. } = &ended.state else {
                return None;
            };
            let (number, url, true) = pull_result(output)? else {
                return None;
            };
            let step = ended.step.id.clone();
            Some(Merged { step, number, url })
        })
        .collect()
}

/// The pull requests `run`'s pull request steps merged, by number and URL (see
/// [`pulls_merged`]).
pub(crate) fn pulls_merged_by(run: &RunRecord) -> Vec<(u64, String)> {
    let merged = pulls_merged(run).into_iter();
    merged.map(|pull| (pull.number, pull.url)).collect()
}

/// The pull request each of `run`'s pull request steps merged, by step and number, if it has
/// some and each merged (see [`merged_pulls`]).
pub(crate) fn all_pulls_merged(run: &RunRecord) -> Option<Vec<(String, u64)>> {
    let merged = merged_pulls(run)?.into_iter();
    Some(merged.map(|pull| (pull.step, pull.number)).collect())
}

/// What run `run` says on its issue as it ends, when it leaves the issue open and no other run
/// works on it (#2813): that no plan works on it now and, if it is on the board, the status it
/// is back to (`status`); what merged (`pulls`); and what is left: the claims not proven, and
/// the steps that didn't end done (with their issues' numbers, by step, `steps`).
pub(super) fn left_comment(
    run: &RunRecord,
    steps: &dyn Fn(&str) -> Option<u64>,
    pulls: &[Merged],
    status: Option<&str>,
) -> String {
    let mut md = match status {
        Some(status) => format!("No plan works on this issue now: it is back to **{status}**."),
        None => "No plan works on this issue now.".to_owned(),
    };
    let merged: Vec<String> = pulls
        .iter()
        .map(|pull| format!("[#{}]({}) (step `{}`)", pull.number, pull.url, pull.step))
        .collect();
    md += &match merged.as_slice() {
        [] => "\n\n**What merged:** no pull request.".to_owned(),
        _ => format!("\n\n**What merged:** {}.", merged.join(", ")),
    };
    let mut left: Vec<String> = run
        .claim_results()
        .iter()
        .filter(|r| r.verdict != crate::runs::Verdict::Proven)
        .map(|r| format!("- claim `{}`: {}", r.claim.id, r.verdict.label()))
        .collect();
    for s in &run.steps {
        let state = match &s.state {
            StepState::Done { .. } => continue,
            StepState::Failed { .. } => "failed",
            StepState::Skipped { .. } => "skipped",
            StepState::Cancelled { .. } => "cancelled",
            _ => "unfinished",
        };
        let issue = steps(&s.step.id)
            .map(|number| format!(" (#{number})"))
            .unwrap_or_default();
        left.push(format!("- step `{}`{issue}: {state}", s.step.id));
    }
    if left.is_empty() {
        md += "\n\n**What is left:** nothing of this plan's work.";
    } else {
        md += &format!("\n\n**What is left:**\n{}", left.join("\n"));
    }
    md
}

/// Those of `pulls` that have step `step`'s work: its own, or those of the pull request steps
/// whose sources include or apply it, even through a fan-in from another peer.
pub(super) fn pulls_with<'a>(plan: &Plan, step: &str, pulls: &'a [Merged]) -> Vec<&'a Merged> {
    let has = |pull: &&Merged| {
        let pr = plan.steps.iter().find(|s| s.id == pull.step);
        pull.step == step
            || pr.is_some_and(|pr| {
                crate::plan::pr_sources(plan, pr)
                    .iter()
                    .any(|s| s.id == step || crate::plan::applies(plan, s, step))
            })
    };
    pulls.iter().filter(has).collect()
}

/// What run `run` (as [`run_name_first`] says it) that passed says on the issue of its step
/// `step` as it closes it, once pull requests `pulls` merged (see [`Run::close_merged`]).
fn merged_comment(run: &str, step: &str, pulls: &[&Merged]) -> String {
    let names: Vec<String> = pulls
        .iter()
        .map(|pull| format!("[#{}]({})", pull.number, pull.url))
        .collect();
    let named = match names.as_slice() {
        [one] => format!("pull request {one}"),
        [first @ .., last] => format!("pull requests {} and {last}", first.join(", ")),
        [] => "its pull requests".to_owned(),
    };
    format!(
        "✅ {run} passed and {named} merged, so step `{step}` is done: this issue is closed as \
         completed."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{
        CROSS_REPO_PLAN, Fake, FakeIssue, PLAN, config, cross_repository_fake, done, evidence,
        problems, running, said_by_tracking, two_hosts_fakes, two_hosts_profile,
    };
    use crate::tracker::tracking::{start_planned, start_with, take_up_with};
    use std::sync::Mutex;

    fn merged() -> StepState {
        let mut state = done("worker", None);
        if let StepState::Done { output, .. } = &mut state {
            *output = "Pull request #3426 was merged: https://github.com/acme/app/pull/3426".into();
        }
        state
    }

    #[tokio::test]
    async fn a_merged_fan_in_closes_and_records_every_step_and_the_run() {
        let text = "claim: C-1 The version is pinned\n\
                    claim: C-2 The loader works\n\
                    claim: C-3 The changes work together\n\
                    claim: C-4 The callers work\n\
                    pin @other:app verify=test claims=C-1 Pin the version\n\
                    loader @worker:app issue=#3358 verify=test claims=C-2 Fix the loader\n\
                    join after loader,pin @worker:app apply=loader,pin verify=test claims=C-3 Join them\n\
                    sweep after join @worker:app apply=join verify=test claims=C-4 Sweep\n\
                    review after sweep @worker:app apply=sweep Review\n\
                    ship after review pr @worker:app";
        let plan = Plan::parse(text).unwrap();
        let fake = Fake::with(&[FakeIssue {
            number: 3358,
            open: true,
            ..FakeIssue::default()
        }]);
        let tracking = start_with(fake.clone(), config(), &plan, "r3253", "boss", None)
            .await
            .unwrap();
        let mut states = BTreeMap::from([("ship".into(), StepState::Waiting)]);
        for step in plan.steps.iter().filter(|s| !s.pr) {
            let state = match step.id.as_str() {
                "pin" => done("other", Some(evidence(Some("abc")))),
                _ => done("worker", Some(evidence(Some("def")))),
            };
            tracking.update(&step.id, &state);
            states.insert(step.id.clone(), state);
        }
        let refs = crate::plan::pr_task_issues(
            &plan,
            &plan.steps[5],
            &states,
            "worker",
            Some("acme/app"),
            &tracking.refs,
            None,
        );
        let body =
            crate::pulls::description(&refs, "acme/app", &crate::pulls::Asked::default(), &[]);
        assert_eq!(tracking.tracked.steps.len(), 6);
        assert_eq!(body.lines().filter(|l| l.starts_with("Closes ")).count(), 6);
        for (step, issue) in &tracking.tracked.steps {
            let line = format!("Closes #{}", issue.number);
            assert!(body.lines().any(|l| l == line), "{step}: {body}");
        }
        states.insert("ship".into(), merged());
        tracking.update("ship", &states["ship"]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r3253".into();
        assert!(record.passed(), "{}", record.verdict_line());
        let pulls = merged_pulls(&record).unwrap();
        for step in tracking.tracked.steps.keys() {
            assert_eq!(pulls_with(&plan, step, &pulls).len(), 1, "{step}");
        }
        // GitHub closed only the named issue. Even a lost parent link must not
        // hide another known step from the end-of-run check.
        let pin = tracking.tracked.steps["pin"].number;
        fake.issues.lock().unwrap().get_mut(&pin).unwrap().parent = None;
        fake.issues.lock().unwrap().get_mut(&3358).unwrap().open = false;
        let tracked = tracking.finish(&record).await;
        assert!(tracked.close_problems.is_empty(), "{tracked:?}");
        assert!(tracked.pending_closes.is_empty());
        let completed = tracked.completed.unwrap();
        assert_eq!(completed.len(), 7);
        for issue in tracked.steps.values().chain(&tracked.issue) {
            assert!(!fake.open(issue.number), "{issue:?}");
            assert!(completed.contains(issue), "{issue:?}: {completed:?}");
            if issue.number != 3358 {
                assert_eq!(fake.status(issue.number).as_deref(), Some("Done"));
            }
        }
    }

    #[tokio::test]
    async fn a_reopened_step_and_its_parent_say_why_they_stayed_open() {
        let text = "work @worker:app Make it\n\
                    sign after work approve @me Approve it\n\
                    ship after sign pr @worker:app";
        let plan = Plan::parse(text).unwrap();
        let fake = Fake::with(&[]);
        let mut tracking = Run::begin(
            Tracker::connect(fake.clone(), config()).await.unwrap(),
            &plan,
            "r1",
            "boss",
            None,
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        let states = BTreeMap::from([
            ("work".into(), done("worker", Some(evidence(Some("abc"))))),
            ("sign".into(), done("you", None)),
            ("ship".into(), merged()),
        ]);
        for step in &plan.steps {
            tracking.update(step, &states[&step.id], false).await;
        }
        assert!(!fake.open(3));
        fake.issues.lock().unwrap().get_mut(&3).unwrap().open = true;
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        tracking.finish(&record).await;
        record.tracked = Some(tracking.tracked());
        let dir = tempfile::tempdir().unwrap();
        let report = std::fs::read_to_string(record.save(dir.path()).unwrap()).unwrap();
        let saved = RunRecord::load(dir.path(), "r1").unwrap().tracked.unwrap();
        assert!(fake.open(3) && fake.open(1));
        assert!(!fake.open(2) && !fake.open(4));
        assert_eq!(saved.completed.as_ref().unwrap().len(), 2);
        for why in ["#3: it was reopened", "#1: still open: acme/app#3"] {
            assert!(saved.close_problems.iter().any(|p| p.contains(why)));
            assert!(saved.warnings(0).any(|p| p.contains(why)));
            assert!(report.contains(why), "{report}");
        }
    }

    const CORP: &str = "corp.ghe.com/acme/app";

    /// What `plan`'s run by `profile` tells its tracking.
    fn info_of(profile: &Profile, plan: &Plan) -> PlanInfo {
        PlanInfo {
            repos: work_repositories(profile, plan, &[], &SquadStore::default()),
            ..PlanInfo::default()
        }
    }

    #[tokio::test]
    async fn a_run_reads_updates_and_closes_its_steps_issue_on_its_own_host_only() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        crate::project::tests::save_shop(&profile, &[CORP], None);
        for form in ["#497", "acme/app#497", "corp.ghe.com/acme/app#497"] {
            let [github, corp] = two_hosts_fakes();
            let text = format!(
                "project: shop\nfix @worker:app issue={form} Fix it\nship after fix pr @worker:app"
            );
            let plan = Plan::parse(&text).unwrap();
            let info = info_of(&profile, &plan);
            let (_, own) = Slot::for_run(&profile, &plan, &info.repos)
                .unwrap()
                .unwrap();
            let api = match own.host.as_str() {
                "corp.ghe.com" => corp.clone(),
                _ => github.clone(),
            };
            let tracking = start_planned(api, own, &plan, "r1", "boss", None, &info)
                .await
                .unwrap();

            let told = crate::plan::issue_section(&plan.steps[0], &tracking.texts.get("fix"));
            for part in ["Rotate the corp signing keys", "The corp.ghe.com comment."] {
                assert!(told.contains(part), "{form}: {told}");
            }
            assert!(!told.contains("Cache the public pages"), "{form}: {told}");
            let issue = &tracking.tracked.steps["fix"];
            assert_eq!(issue.url, "https://corp.ghe.com/acme/app/issues/497");
            assert_eq!(corp.calls("addSubIssue")[0]["subIssueId"], "I497");

            // A pull request names it, and the run's other issues, on their host only.
            let fixed = done("worker", Some(evidence(Some("abc"))));
            let states = BTreeMap::from([("fix".to_owned(), fixed.clone())]);
            let (ship, refs) = (&plan.steps[1], &tracking.refs);
            let places = Some(&info.repos.issues);
            let pull = |repo| {
                crate::plan::pr_task_issues(&plan, ship, &states, "worker", repo, refs, places)
            };
            assert!(pull(Some(CORP)).contains(&"acme/app#497".to_owned()));
            assert_eq!(pull(Some("acme/app")), Vec::<String>::new(), "{form}");

            tracking.update("fix", &fixed);
            tracking.update("ship", &merged());
            let states = BTreeMap::from([("fix".into(), fixed), ("ship".into(), merged())]);
            let mut record = RunRecord::new("boss", "id", &text, &plan, &states, 0);
            record.id = "r1".into();
            tracking.finish(&record).await;
            let comments = corp.calls("addComment");
            assert!(comments.iter().any(|c| c["subjectId"] == "I497"), "{form}");
            assert!(!corp.open(497), "{form}");
            assert!(github.open(497));
            assert_eq!(github.calls.lock().unwrap().len(), 0, "{form}");
        }
    }

    #[tokio::test]
    async fn a_run_on_one_host_never_writes_to_the_issue_of_the_same_name_on_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        let [github, _] = two_hosts_fakes();
        let plan = Plan::parse("fix @worker:app issue=corp.ghe.com/acme/app#497 Fix it").unwrap();
        let info = info_of(&profile, &plan);
        // With no board, which connecting would set up.
        let unboarded = TrackerConfig {
            project: None,
            ..config()
        };
        let own = unboarded.clone();
        let begun = start_planned(github.clone(), own, &plan, "r1", "boss", None, &info);
        let err = begun.await.err().unwrap();
        let text = format!("{err:#}");
        assert!(text.contains("is in corp.ghe.com/acme/app"), "{text}");
        assert_eq!(github.calls.lock().unwrap().len(), 0);

        // One a stopped run kept isn't updated either, and the run says so.
        let on = |host: &str| IssueRef {
            number: 497,
            url: format!("https://{host}/acme/app/issues/497"),
        };
        let made = FakeIssue {
            number: 5,
            open: true,
            ..FakeIssue::default()
        };
        github.issues.lock().unwrap().insert(5, made);
        let tracked = TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(IssueRef {
                number: 5,
                url: "https://github.com/acme/app/issues/5".into(),
            }),
            steps: BTreeMap::from([("fix".to_owned(), on("corp.ghe.com"))]),
            ..TrackedRun::default()
        };
        let api = github.clone();
        let taken = take_up_with(api, unboarded, &plan, "r2", "boss", None, &tracked, &info);
        let tracking = taken.await.unwrap();
        tracking.update("fix", &done("worker", None));
        let states = BTreeMap::from([("fix".to_owned(), done("worker", None))]);
        let run = RunRecord::new("boss", "id", "", &plan, &states, 0);
        let after = tracking.finish(&run).await;
        let said = "step fix's issue https://corp.ghe.com/acme/app/issues/497 isn't on github.com";
        assert!(
            after.problems.iter().any(|p| p.starts_with(said)),
            "{after:?}"
        );
        assert!(github.open(497));
        let calls = github.calls.lock().unwrap();
        let touched = calls.iter().any(|(_, v)| v.to_string().contains("I497"));
        assert!(!touched, "{calls:?}");
    }

    #[test]
    fn an_untracked_pull_request_closes_its_steps_issue_only_on_that_issues_host() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        let states = BTreeMap::from([(
            "fix".to_owned(),
            done("worker", Some(evidence(Some("abc")))),
        )]);
        let closes = |form: &str, repo: &str| {
            let text = format!(
                "project: shop\ntrack: off\nfix @worker:app issue={form} Fix it\n\
                 ship after fix pr @worker:app"
            );
            let plan = Plan::parse(&text).unwrap();
            let places = info_of(&profile, &plan).repos.issues;
            let (ship, refs) = (&plan.steps[1], IssueRefs::default());
            let (repo, places) = (Some(repo), Some(&places));
            crate::plan::pr_task_issues(&plan, ship, &states, "worker", repo, &refs, places)
        };
        // The project says where a short form is, wherever the folder is.
        crate::project::tests::save_shop(&profile, &[CORP], None);
        for form in ["#497", "acme/app#497", "corp.ghe.com/acme/app#497"] {
            assert_eq!(closes(form, CORP), ["acme/app#497"], "{form}");
            assert!(closes(form, "acme/app").is_empty(), "{form}");
        }
        // One that could be in several repositories closes none.
        crate::project::tests::save_shop(&profile, &[CORP, "github.com/acme/app"], None);
        for repo in [CORP, "acme/app"] {
            assert!(closes("#497", repo).is_empty(), "{repo}");
        }
    }

    #[tokio::test]
    async fn only_a_live_run_sharing_the_step_keeps_it_open() {
        let text = "work @worker:app issue=#10 Make it\n\
                    ship after work pr @worker:app\n\
                    notes @other:notes Check the notes";
        let plan = Plan::parse(text).unwrap();
        let fake = Fake::with(&[named_issue("Ready")]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracker.json");
        config().save(&path).unwrap();
        let start = |id| {
            start_with(
                fake.clone(),
                config(),
                &plan,
                id,
                "boss",
                Some(OpenRuns::Linked(path.clone())),
            )
        };
        let first = start("r1").await.unwrap();
        let last = start("r2").await.unwrap();
        let states = BTreeMap::from([
            ("work".into(), done("worker", Some(evidence(Some("abc"))))),
            ("ship".into(), merged()),
            ("notes".into(), done("other", Some(evidence(Some("def"))))),
        ]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let first = first.finish(&record).await;
        assert!(fake.open(10));
        let parent = first.issue.unwrap().number;
        assert!(fake.open(parent));
        assert!(!fake.open(first.steps["notes"].number));
        assert!(
            first
                .close_problems
                .iter()
                .any(|p| p.contains("#10: another run"))
        );
        record.id = "r2".into();
        let last = last.finish(&record).await;
        assert!(!fake.open(10) && !fake.open(parent) && !fake.open(last.issue.unwrap().number));
        assert!(last.close_problems.is_empty(), "{:?}", last.close_problems);
    }

    /// GitHub as a run sees it whose tracker's account is `own`'s, with acme/docs connected to
    /// `docs`'s.
    struct TwoAccounts {
        own: Arc<Fake>,
        docs: Arc<Fake>,
    }

    #[async_trait]
    impl Api for TwoAccounts {
        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            self.own.graphql(query, variables).await
        }

        fn working(&self) -> &WorkingIssues {
            self.own.working()
        }

        async fn of_repo(&self, repo: &str) -> Result<Option<Arc<dyn Api>>> {
            Ok((repo == "acme/docs").then(|| self.docs.clone() as Arc<dyn Api>))
        }
    }

    #[tokio::test]
    async fn a_step_issue_of_another_account_is_read_changed_and_closed_with_that_account() {
        let plan = Plan::parse(CROSS_REPO_PLAN).unwrap();
        // The tracker's account can't see acme/docs: only the other one has its issue.
        let (own, repo) = cross_repository_fake(true);
        own.issues.lock().unwrap().remove(&90);
        let docs = Arc::new(Fake {
            issues: Mutex::new(BTreeMap::from([(
                90,
                FakeIssue {
                    number: 90,
                    title: "Document the API".into(),
                    open: true,
                    comments: vec![("Keep it short.".into(), true)],
                    ..FakeIssue::default()
                },
            )])),
            foreign: Some(("acme/docs", 10, 90)),
            viewer: Some(("U2", "bob")),
            ..Fake::default()
        });
        let api = Arc::new(TwoAccounts {
            own: own.clone(),
            docs: docs.clone(),
        });
        let tracking = start_with(api, repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        let text = &tracking.texts.get("docs")[0].text;
        assert!(text.starts_with("acme/docs#10 Document the API"), "{text}");
        assert!(text.contains("Keep it short."), "{text}");

        tracking.update("docs", &running("worker"));
        let completed = done("worker", None);
        tracking.update("docs", &completed);
        let states = BTreeMap::from([("docs".to_owned(), completed)]);
        let run = RunRecord::new("boss", "id", CROSS_REPO_PLAN, &plan, &states, 0);
        tracking.finish(&run).await;

        assert_eq!(
            docs.calls("addAssigneesToAssignable"),
            [json!({ "assignableId": "I90", "assigneeIds": ["U2"] })]
        );
        assert_eq!(docs.calls("stepStart").len(), 1);
        assert!(!docs.calls("addComment").is_empty());
        assert_eq!(docs.calls("closeIssue").len(), 1);
        assert!(!docs.open(90));
        // Nothing of the tracker's goes with that account, nor of the step's with the tracker's,
        // but its link under the run's issue.
        for (account, other) in [(&docs, "I10"), (&own, "I90")] {
            for (field, input) in account.calls.lock().unwrap().iter() {
                let on = ["subjectId", "issueId", "assignableId"].map(|key| &input[key]);
                assert!(on.iter().all(|id| **id != other), "{field} {input}");
            }
        }
        assert_eq!(own.calls("addSubIssue").len(), 1);
        assert_eq!(own.calls("addAssigneesToAssignable").len(), 1);
    }

    #[tokio::test]
    async fn a_cross_repository_issue_is_linked_or_kept_with_a_tracking_problem_if_refused() {
        let plan = Plan::parse(CROSS_REPO_PLAN).unwrap();
        for refused in [false, true] {
            let (fake, repo) = cross_repository_fake(refused);
            let tracking = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
                .await
                .unwrap();
            assert_eq!(tracking.tracked.issue.as_ref().unwrap().number, 10);
            assert_eq!(tracking.tracked.steps["docs"].number, 10);
            assert!(
                tracking.tracked.steps["docs"]
                    .url
                    .contains("acme/docs/issues/10")
            );
            assert!(
                tracking.texts.get("docs")[0]
                    .text
                    .starts_with("acme/docs#10 Document the API")
            );
            assert_eq!(tracking.refs.get("docs"), ["acme/docs#10"]);
            assert_eq!(
                closing_lines(&tracking.refs.get("docs"), "acme/app"),
                "Closes acme/docs#10\n"
            );
            assert_eq!(
                fake.calls("addSubIssue")[0],
                json!({ "issueId": "I10", "subIssueId": "I90" })
            );
            assert_eq!(
                fake.issues.lock().unwrap()[&90].parent,
                if refused { None } else { Some(10) }
            );
            if refused {
                assert_eq!(
                    tracking.tracked.problems,
                    [
                        "linking acme/docs#10 (step docs) as a sub-issue: issues must have the same owner"
                    ]
                );
            } else {
                assert!(
                    tracking.tracked.problems.is_empty(),
                    "{:?}",
                    tracking.tracked.problems
                );
            }
            let completed = done("worker", None);
            tracking.update("docs", &completed);
            let states = BTreeMap::from([("docs".to_owned(), completed)]);
            let run = RunRecord::new("boss", "id", CROSS_REPO_PLAN, &plan, &states, 0);
            tracking.finish(&run).await;
            assert!(fake.open(10) && !fake.open(90));
        }
    }

    #[tokio::test]
    async fn a_tracked_run_has_an_issue_with_a_sub_issue_per_step_and_the_board_follows_it() {
        let fake = Fake::with(&[]);
        let plan = Plan::parse(PLAN).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();

        // The run's issue, titled by its claim, and a sub-issue per step, assigned.
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 4);
        assert_eq!(created[0]["title"], "The tracker shows plan runs");
        assert!(
            created[0]["body"]
                .as_str()
                .unwrap()
                .contains("plan run `r1`")
        );
        assert_eq!(created[1]["title"], "Add the API");
        assert_eq!(created[3]["title"], "Sign-off: Approve the change");
        for c in &created[1..] {
            assert_eq!(c["parentIssueId"], "I1");
        }
        assert!(created.iter().all(|c| c["assigneeIds"] == json!(["U1"])));
        let body = created[2]["body"].as_str().unwrap();
        assert!(
            body.contains("Show it in the web UI") && body.contains("<!-- proofkin:step=ui -->"),
            "{body}"
        );
        assert!(
            body.contains("`@worker:app` does it with copilot"),
            "{body}"
        );
        // Dependencies are "blocked by"; the board gets an Agent field and every issue.
        let blocked: Vec<(Value, Value)> = fake
            .calls("addBlockedBy")
            .iter()
            .map(|c| (c["issueId"].clone(), c["blockingIssueId"].clone()))
            .collect();
        assert_eq!(
            blocked,
            [(json!("I3"), json!("I2")), (json!("I4"), json!("I3"))]
        );
        assert_eq!(fake.calls("createProjectV2Field")[0]["name"], "Agent");
        assert_eq!(fake.calls("addProjectV2ItemById").len(), 4);
        assert_eq!(fake.status(1).as_deref(), Some("🏗 In progress"));
        assert_eq!(fake.status(2).as_deref(), Some("Todo"));
        let agents: Vec<Value> = fake
            .calls("updateProjectV2ItemFieldValue")
            .iter()
            .filter_map(|c| c.pointer("/value/text").cloned())
            .collect();
        assert_eq!(
            agents,
            [
                json!("boss"),
                json!("worker"),
                json!("worker"),
                json!("alice")
            ]
        );
        // Tasks carry their issue, and the issues of the work they apply.
        assert_eq!(tracking.refs.get("api"), ["acme/app#2"]);
        assert_eq!(tracking.refs.get("ui"), ["acme/app#3", "acme/app#2"]);
        assert_eq!(tracking.tracked.issue.as_ref().unwrap().number, 1);
        assert_eq!(tracking.tracked.steps["signoff"].number, 4);
        assert!(
            tracking.tracked.problems.is_empty(),
            "{:?}",
            tracking.tracked.problems
        );

        // The board follows the steps.
        tracking.update("api", &running("worker"));
        tracking.update("api", &running("worker"));
        tracking.update(
            "api",
            &done("worker", Some(evidence(Some("0123456789abcdef")))),
        );
        tracking.update("ui", &running("worker"));
        tracking.update("ui", &done("worker", Some(evidence(None))));
        tracking.update("signoff", &running("you"));
        tracking.update("signoff", &done("you", None));
        let mut states = BTreeMap::new();
        for (id, state) in [
            (
                "api",
                done("worker", Some(evidence(Some("0123456789abcdef")))),
            ),
            ("ui", done("worker", Some(evidence(None)))),
            ("signoff", done("you", None)),
        ] {
            states.insert(id.to_owned(), state);
        }
        let mut record = RunRecord::new("boss", "id", PLAN, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);

        // Work to merge waits in review; the rest is done and closed.
        assert!(fake.open(2) && fake.status(2).as_deref() == Some("👀 In review"));
        assert!(!fake.open(3) && fake.status(3).as_deref() == Some("Done"));
        assert!(!fake.open(4) && fake.status(4).as_deref() == Some("Done"));
        let comments: Vec<String> = fake
            .calls("addComment")
            .iter()
            .map(|c| c["body"].as_str().unwrap().to_owned())
            .collect();
        // A step's comment names the model that did its work, as its peer said.
        assert!(
            comments[0]
                .starts_with("✅ **worker** did step `api` of run `r1` with `claude-sonnet-5.5`."),
            "{}",
            comments[0]
        );
        assert!(
            comments[0].contains("Signed by **worker** (verified): ✓ `test`."),
            "{}",
            comments[0]
        );
        assert!(
            comments[0].contains("commit `0123456789ab` (1 file) is on branch `p2p/boss/7-1`")
                && comments[0].contains("a pull request from that branch closes this issue"),
            "{}",
            comments[0]
        );
        assert!(
            comments[1].contains("It changed no files"),
            "{}",
            comments[1]
        );
        assert!(
            comments[2].starts_with("✅ **alice** signed off step `signoff`"),
            "{}",
            comments[2]
        );
        let end = comments.last().unwrap();
        assert!(
            end.contains("PASS: 1/1 claims proven")
                && end.contains("- `api`: done by worker (#2)")
                && end.contains("- `signoff`: done by alice (#4)"),
            "{end}"
        );
        // Its run waits in review for the pull request.
        assert!(fake.open(1) && fake.status(1).as_deref() == Some("👀 In review"));
        // "worker" moved to In progress once, though it said so twice.
        let progress = fake
            .calls("updateProjectV2ItemFieldValue")
            .iter()
            .filter(|c| {
                c["itemId"] == "PVTI2"
                    && c.pointer("/value/singleSelectOptionId") == Some(&json!("o-prog"))
            })
            .count();
        assert_eq!(progress, 1);

        // Once the pull request closes its last sub-issue, settling closes the run.
        fake.issues.lock().unwrap().get_mut(&2).unwrap().open = false;
        let mut tracker = Tracker::connect(
            fake.clone(),
            TrackerConfig {
                open_runs: vec![1],
                ..config()
            },
        )
        .await
        .unwrap();
        assert_eq!(tracker.settle().await.unwrap(), [1]);
        assert!(tracker.config.open_runs.is_empty());
        assert!(!fake.open(1) && fake.status(1).as_deref() == Some("Done"));
    }

    /// The run's issue holds the plan's description, secrets redacted, in an About section
    /// after its first line and before what it must prove and its steps, and is titled by
    /// the description's first line unless `track:` names a title (#354).
    #[tokio::test]
    async fn a_run_issue_holds_the_description_in_its_about_section_and_is_titled_by_it() {
        let fake = Fake::with(&[]);
        // A repository of its own: claims are per process, and tests run at once (its
        // three runs make issues up to #12, which other tests' runs take over).
        let repo = || TrackerConfig {
            repo: "acme/about".into(),
            ..config()
        };
        let secret = format!("ghp_{}", "Zx9".repeat(12));
        let about = format!("about: Plans  say their kind\n  **Why**\n\n  - asked in {secret}");
        let plan = Plan::parse(&format!("{about}\n{PLAN}")).unwrap();
        start_with(fake.clone(), repo(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let created = fake.calls("createIssue");
        assert_eq!(created[0]["title"], "Plans say their kind");
        let body = created[0]["body"].as_str().unwrap();
        let (first, rest) = body.split_once('\n').unwrap();
        assert!(first.contains("plan run `r1`"), "{body}");
        let section = "\n**About**\n\nPlans  say their kind\n**Why**\n\n- asked in \
                       [REDACTED:github-token]\n\n**What it must prove**\n";
        assert!(rest.starts_with(section), "{body}");
        assert!(rest.contains("\n**Steps**\n"), "{body}");
        assert!(!body.contains("Zx9Zx9"), "{body}");

        let text = format!("track: Ship plan kinds\n{about}\n{PLAN}");
        let named = Plan::parse(&text).unwrap();
        start_with(fake.clone(), repo(), &named, "r2", "boss", None)
            .await
            .unwrap();
        let text = format!("about: {}\n{PLAN}", "word ".repeat(60));
        let long = Plan::parse(&text).unwrap();
        start_with(fake.clone(), repo(), &long, "r3", "boss", None)
            .await
            .unwrap();
        let created = fake.calls("createIssue");
        assert_eq!(created[4]["title"], "Ship plan kinds");
        let title = created[8]["title"].as_str().unwrap();
        assert_eq!(title, format!("{}…", "word ".repeat(40).trim_end()));
    }

    /// A run that takes over an earlier run's sub-issue for a step of the same name gives it
    /// that step's title and text in this run, and says so on it (#247); the issue a step
    /// names keeps its own words, as the run's does.
    #[tokio::test]
    async fn a_run_that_takes_over_an_earlier_runs_sub_issue_gives_it_its_steps_title_and_text() {
        let earlier = Plan::parse("review @worker:app Review Work IQ in the web UI").unwrap();
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                title: "Work IQ".into(),
                open: true,
                body: "The epic".into(),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 11,
                title: step_title(&earlier.steps[0], false),
                open: true,
                body: step_body(&earlier.steps[0], "r1", "boss", None, false),
                parent: Some(10),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 12,
                title: "Document the API".into(),
                open: true,
                body: "Every endpoint, with an example.".into(),
                ..FakeIssue::default()
            },
        ]);
        // A repository of its own: claims are per process, and tests run at once.
        let config = TrackerConfig {
            repo: "acme/takeover".into(),
            ..config()
        };
        let text = "track: #10\nreview @worker:app Review the plan builder and Knowledge parts\n\
                    docs @worker:app issue=#12 Document it";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), config, &plan, "r2", "boss", None)
            .await
            .unwrap();
        assert!(
            tracking.tracked.problems.is_empty(),
            "{:?}",
            tracking.tracked.problems
        );
        assert_eq!(tracking.refs.get("review"), ["acme/takeover#11"]);
        assert!(fake.calls("createIssue").is_empty());
        // #11 is run r2's step now: its title, and its text (with the marker a later run
        // finds it by).
        let issue = |n: u64| fake.issues.lock().unwrap()[&n].clone();
        assert_eq!(
            issue(11).title,
            "Review the plan builder and Knowledge parts"
        );
        assert_eq!(
            issue(11).body,
            step_body(&plan.steps[0], "r2", "boss", None, false)
        );
        let comments = fake.calls("addComment");
        assert_eq!(comments.len(), 1, "{comments:?}");
        assert_eq!(comments[0]["subjectId"], "I11");
        let took = "🔁 Run `r2` of **boss** took this issue over for its step `review`: \
                    the title and text above are that step's now (the earlier run's are in \
                    the issue's history).";
        assert_eq!(comments[0]["body"], said_by_tracking(took));
        // The issue the docs step names, and the run's, are people's: they stay as they are.
        assert_eq!(fake.calls("updateIssue").len(), 1);
        assert_eq!(issue(12).title, "Document the API");
        assert_eq!(issue(12).body, "Every endpoint, with an example.");
        assert_eq!(issue(10).body, "The epic");
    }

    #[tokio::test]
    async fn a_run_on_an_issue_uses_its_steps_issues_and_a_failure_sends_them_back_to_do() {
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                open: true,
                body: "The feature".into(),
                status: Some("Todo".into()),
                item: Some("PVTI10".into()),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 11,
                open: true,
                body: format!("Earlier run\n{}", step_marker("api")),
                parent: Some(10),
                item: Some("PVTI11".into()),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 12,
                title: "Document the API".into(),
                open: false,
                body: format!(
                    "Every endpoint, with an example.\nThe deploy token is ghp_{}\n{}",
                    "Zx9".repeat(12),
                    step_marker("docs")
                ),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 13,
                open: true,
                body: "Another part".into(),
                parent: Some(10),
                ..FakeIssue::default()
            },
        ]);
        let text = "track: #10\napi @worker:app Add the API\ndocs after api @worker:app issue=#12 Document it";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r3", "boss", None)
            .await
            .unwrap();
        assert!(
            fake.calls("createIssue").is_empty(),
            "{:?}",
            fake.calls("createIssue")
        );
        assert_eq!(fake.calls("addSubIssue")[0]["subIssueId"], "I12");
        assert_eq!(fake.calls("addAssigneesToAssignable").len(), 2);
        assert_eq!(tracking.refs.get("docs"), ["acme/app#12"]);
        // The step that names #12 gets its title and body, its secrets redacted and
        // Proofkin's own marker left out; the others get no issue text.
        let docs = tracking.texts.get("docs");
        let text = &docs[0].text;
        assert!(
            text.starts_with("acme/app#12 Document the API\n\nEvery endpoint, with an example."),
            "{text}"
        );
        assert!(
            text.contains("[REDACTED:github-token]") && !text.contains("Zx9Zx9"),
            "{text}"
        );
        assert!(!text.contains("proofkin:step"), "{text}");
        assert!(tracking.texts.get("api").is_empty());
        assert_eq!(fake.status(10).as_deref(), Some("🏗 In progress"));

        tracking.update(
            "api",
            &StepState::failed(Some("worker".into()), "check test failed".into()),
        );
        tracking.update(
            "docs",
            &StepState::Skipped {
                reason: "step api did not succeed".into(),
            },
        );
        let states = BTreeMap::from([
            (
                "api".to_owned(),
                StepState::failed(Some("worker".into()), "check test failed".into()),
            ),
            (
                "docs".to_owned(),
                StepState::Skipped {
                    reason: "step api did not succeed".into(),
                },
            ),
        ]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r3".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        // Both stay open, back to do; #12 was closed and stays so (it never ran).
        assert!(fake.open(11) && fake.status(11).as_deref() == Some("Todo"));
        assert_eq!(fake.status(12).as_deref(), Some("Todo"));
        let comments = fake.calls("addComment");
        // #11 was an earlier run's: the first comment says this run took it over.
        assert!(
            comments[1]["body"]
                .as_str()
                .unwrap()
                .starts_with("❌ Step `api` of run `r3` failed on **worker**")
        );
        assert!(
            comments[2]["body"]
                .as_str()
                .unwrap()
                .starts_with("⏭️ Step `docs` of run `r3` was skipped")
        );
        // The run's issue goes back to where it was, and isn't left for settling.
        assert!(fake.open(10) && fake.status(10).as_deref() == Some("Todo"));
    }

    /// An issue a person named with `track: #N` (an epic, a bucket of findings) may hold
    /// other work: a run that passed comments on it and puts it back where it was, but
    /// neither closes it nor waits to. One an earlier version left waiting is let go by
    /// settling, still open, while a run's own issue and one that can't be read now stay.
    #[tokio::test]
    async fn a_run_never_closes_an_issue_a_person_named() {
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                open: true,
                body: "Small findings, one sub-issue each.".into(),
                status: Some("Todo".into()),
                item: Some("PVTI10".into()),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 11,
                open: true,
                body: format!("A run's issue.\n\n{RUN_MARKER}r0 -->\n"),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 12,
                open: true,
                body: "Its work, waiting for a pull request.".into(),
                parent: Some(11),
                ..FakeIssue::default()
            },
        ]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracker.json");
        config().save(&path).unwrap();
        let text = "track: #10\nnotes @worker Write the release notes";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(
            fake.clone(),
            config(),
            &plan,
            "r5",
            "boss",
            Some(OpenRuns::Linked(path.clone())),
        )
        .await
        .unwrap();
        tracking.update("notes", &done("worker", None));
        let states = BTreeMap::from([("notes".to_owned(), done("worker", None))]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r5".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        // Its step changed no files, so its sub-issue is done: #10 has nothing open, yet it
        // stays open, back where it was, and isn't left for settling.
        assert!(!fake.open(tracked.steps["notes"].number));
        assert!(fake.open(10) && fake.status(10).as_deref() == Some("Todo"));
        assert!(
            fake.calls("closeIssue")
                .iter()
                .all(|c| c["issueId"] != "I10")
        );
        let config_now = TrackerConfig::load(&path).unwrap().unwrap();
        assert!(config_now.open_runs.is_empty());
        let comments = fake.calls("addComment");
        let end = comments
            .iter()
            .rfind(|c| c["subjectId"] == "I10")
            .and_then(|c| c["body"].as_str())
            .unwrap();
        let stays = "This issue stays open: a run closes only an issue it made (`track: \
                     <title>`, or no `track:`), and this one was named with `track: #10`, so \
                     it may hold other work.";
        assert!(
            end.contains("ended") && end.ends_with(&said_by_tracking(stays)),
            "{end}"
        );

        // An earlier version left #10 waiting, next to a run's own #11 and #99, which can't
        // be read now; a run added #13 to the file meanwhile.
        let before = vec![10, 11, 99];
        let saved = TrackerConfig {
            open_runs: vec![10, 11, 99, 13],
            ..config()
        };
        saved.save(&path).unwrap();
        let mut tracker = Tracker::connect(
            fake.clone(),
            TrackerConfig {
                open_runs: before.clone(),
                ..config()
            },
        )
        .await
        .unwrap();
        assert!(
            settle_tracker(&OpenRuns::Linked(path.clone()), &mut tracker)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(fake.open(10) && fake.open(11));
        assert_eq!(tracker.config.open_runs, [11, 99]);
        let config_now = TrackerConfig::load(&path).unwrap().unwrap();
        assert_eq!(config_now.open_runs, [11, 99, 13]);
    }

    /// Issue #10, open and on the board in `status`: one a person names with `track: #10`.
    fn named_issue(status: &str) -> FakeIssue {
        FakeIssue {
            number: 10,
            open: true,
            body: "Small findings, one sub-issue each.".into(),
            status: Some(status.into()),
            item: Some("PVTI10".into()),
            ..FakeIssue::default()
        }
    }

    /// Runs a plan with `track: #10` in `repo` (one of its own: claims are per process, and
    /// tests run at once) while `meanwhile` happens: its one step is done, changing no
    /// files, so the run passes.
    async fn pass_a_run_on_issue_10(fake: &Arc<Fake>, repo: &str, meanwhile: impl FnOnce()) {
        let tracker = TrackerConfig {
            repo: repo.into(),
            ..config()
        };
        let text = "track: #10\nnotes @worker Write the release notes";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), tracker, &plan, "r1", "boss", None)
            .await
            .unwrap();
        tracking.update("notes", &done("worker", None));
        meanwhile();
        let states = BTreeMap::from([("notes".to_owned(), done("worker", None))]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
    }

    /// An issue a person named that is Done on the board yet open (closed, then reopened by
    /// hand) goes to do when a run leaves it open, and the run says it stays open: back to
    /// Done, the board's Auto-close issue workflow would close it (#801).
    #[tokio::test]
    async fn a_named_issue_that_was_done_is_left_open_with_the_to_do_status() {
        let fake = Arc::new(Fake {
            issues: Mutex::new(BTreeMap::from([(10, named_issue("Done"))])),
            review_column: true,
            auto_close_done: true,
            ..Fake::default()
        });
        pass_a_run_on_issue_10(&fake, "acme/reopened", || {}).await;
        assert!(fake.open(10) && fake.status(10).as_deref() == Some("Todo"));
        let comments = fake.calls("addComment");
        let end = comments
            .iter()
            .rfind(|c| c["subjectId"] == "I10")
            .and_then(|c| c["body"].as_str())
            .unwrap();
        let stays = "This issue stays open: a run closes only an issue it made (`track: \
                     <title>`, or no `track:`), and this one was named with `track: #10`, so \
                     it may hold other work.";
        assert!(end.ends_with(&said_by_tracking(stays)), "{end}");
    }

    /// A named issue a run leaves open goes back to any status it had other than Done.
    #[tokio::test]
    async fn a_named_issue_goes_back_to_any_other_earlier_status() {
        for status in ["Todo", "👀 In review"] {
            let fake = Fake::with(&[named_issue(status)]);
            pass_a_run_on_issue_10(&fake, "acme/earlier", || {}).await;
            assert!(fake.open(10), "{status}");
            assert_eq!(fake.status(10).as_deref(), Some(status));
        }
    }

    /// A named issue that was Done goes back to Done if a person closed it while the run
    /// ran: only one the run leaves open goes to do instead.
    #[tokio::test]
    async fn a_named_issue_closed_while_its_run_ran_goes_back_to_done() {
        let fake = Fake::with(&[named_issue("Done")]);
        let close = || fake.issues.lock().unwrap().get_mut(&10).unwrap().open = false;
        pass_a_run_on_issue_10(&fake, "acme/closed", close).await;
        assert!(!fake.open(10));
        assert_eq!(fake.status(10).as_deref(), Some("Done"));
    }

    /// The comments the account posted on issue #`n` that end a run.
    fn run_ends(fake: &Fake, n: u64) -> Vec<String> {
        fake.calls("addComment")
            .iter()
            .filter(|c| c["subjectId"] == format!("I{n}").as_str())
            .filter_map(|c| c["body"].as_str())
            .filter(|body| body.contains(" ended: **"))
            .map(str::to_owned)
            .collect()
    }

    /// #2813: In Progress on the board means a plan works on the issue now. A plan that merges
    /// part of an issue that was Ready (one pull request merged, a step failed, so a claim
    /// isn't proven) leaves it open, back to Ready instead of In Progress, with its Agent field
    /// cleared, and its one closing comment says what merged and what is left.
    #[tokio::test]
    async fn a_plan_that_merges_part_of_a_ready_issue_leaves_it_ready_with_no_agent_and_says_what_is_left()
     {
        let fake = Fake::ready(&[named_issue("Ready")]);
        let tracker = TrackerConfig {
            repo: "acme/partly".into(),
            ..config()
        };
        let text = "claim: C-1 The parser is fixed\n\
                    claim: C-2 The parser is documented\n\
                    track: #10\n\
                    fix @worker:app verify=test claims=C-1 Fix the parser\n\
                    ship after fix pr @worker:app\n\
                    docs @worker:app claims=C-2 Document the parser";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), tracker, &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert_eq!(fake.status(10).as_deref(), Some("In Progress"));
        assert_eq!(fake.agent(10).as_deref(), Some("boss"));
        let url = "https://github.com/acme/partly/pull/9";
        let fix = done("worker", Some(evidence(Some("0123456789abcdef"))));
        let ship = StepState::Done {
            peer: "worker".into(),
            output: format!("Pull request #9 was merged: {url}"),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let docs = StepState::Failed {
            peer: Some("worker".into()),
            error: "the build broke".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        };
        let mut states = BTreeMap::new();
        for (id, state) in [("fix", fix), ("ship", ship), ("docs", docs)] {
            tracking.update(id, &state);
            states.insert(id.to_owned(), state);
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        assert!(fake.open(10));
        assert_eq!(fake.status(10).as_deref(), Some("Ready"));
        assert_eq!(fake.agent(10), None);
        let ends = run_ends(&fake, 10);
        assert_eq!(ends.len(), 1, "{ends:?}");
        let docs_issue = tracked.steps["docs"].number;
        for said in [
            "No plan works on this issue now: it is back to **Ready**.".to_owned(),
            format!("**What merged:** [#9]({url}) (step `ship`)."),
            format!(
                "**What is left:**\n- claim `C-2`: ❌ failed\n- step `docs` (#{docs_issue}): failed"
            ),
        ] {
            assert!(ends[0].contains(&said), "{said}\n\n{}", ends[0]);
        }
        assert!(!ends[0].contains("claim `C-1`:"), "{}", ends[0]);
    }

    /// #2813: an issue with no earlier status recorded goes back to Ready when its plan ends
    /// with it open: one on the board with no status, and one left In Progress though no plan
    /// worked on it (#2523), which isn't where it was.
    #[tokio::test]
    async fn an_issue_with_no_recorded_earlier_status_goes_back_to_ready() {
        for (status, repo) in [(None, "acme/unset"), (Some("In Progress"), "acme/stale")] {
            let issue = FakeIssue {
                status: status.map(str::to_owned),
                ..named_issue("Ready")
            };
            let fake = Fake::ready(&[issue]);
            pass_a_run_on_issue_10(&fake, repo, || {}).await;
            assert!(fake.open(10), "{repo}");
            assert_eq!(fake.status(10).as_deref(), Some("Ready"), "{repo}");
            assert_eq!(fake.agent(10), None, "{repo}");
        }
    }

    /// #2813: while another running plan still works on an issue, a plan that ends leaves it
    /// In Progress with that plan's agent, says nothing of what is left, and the tracker's
    /// return to its earlier status leaves it too. Once the last plan ends, the issue goes back
    /// to the status the first found it in, not to the In Progress the second found.
    #[tokio::test]
    async fn an_issue_another_running_plan_works_on_stays_in_progress() {
        let fake = Fake::ready(&[named_issue("Ready")]);
        let config = || TrackerConfig {
            repo: "acme/both".into(),
            ..config()
        };
        let text = "track: #10\nnotes @worker Write the release notes";
        let plan = Plan::parse(text).unwrap();
        let first = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let second = start_with(fake.clone(), config(), &plan, "r2", "other", None)
            .await
            .unwrap();
        assert_eq!(fake.status(10).as_deref(), Some("In Progress"));
        assert_eq!(fake.agent(10).as_deref(), Some("other"));
        let end = |tracking: Tracking, run: &'static str| {
            let plan = plan.clone();
            async move {
                tracking.update("notes", &done("worker", None));
                let states = BTreeMap::from([("notes".to_owned(), done("worker", None))]);
                let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
                record.id = run.into();
                let tracked = tracking.finish(&record).await;
                assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
            }
        };
        end(first, "r1").await;
        assert_eq!(fake.status(10).as_deref(), Some("In Progress"));
        assert_eq!(fake.agent(10).as_deref(), Some("other"));
        assert!(!run_ends(&fake, 10)[0].contains("No plan works on this issue now"));
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let back = tracker.return_to_earlier_status("acme/both", 10, "PVTI10", None, true, None);
        assert!(!back.await.unwrap());
        assert_eq!(fake.status(10).as_deref(), Some("In Progress"));

        end(second, "r2").await;
        assert!(fake.open(10));
        assert_eq!(fake.status(10).as_deref(), Some("Ready"));
        assert_eq!(fake.agent(10), None);
        assert!(run_ends(&fake, 10)[1].contains("it is back to **Ready**"));
    }

    /// #2813: an issue another running plan works on as a step's issue (`issue=#10`), not as
    /// its run's, stays as that plan has it when the plan whose issue it is ends: its Agent
    /// field isn't cleared, and the end says nothing of no plan working on it.
    #[tokio::test]
    async fn an_issue_another_plan_works_on_as_a_steps_issue_stays_as_that_plan_has_it() {
        let fake = Fake::ready(&[named_issue("Ready")]);
        let config = || TrackerConfig {
            repo: "acme/stepuse".into(),
            ..config()
        };
        let text = "track: #10\nnotes @worker Write the release notes";
        let plan = Plan::parse(text).unwrap();
        let first = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let other = Plan::parse("fix @worker issue=#10 Fix it").unwrap();
        let _second = start_with(fake.clone(), config(), &other, "r2", "boss", None)
            .await
            .unwrap();
        assert_eq!(fake.agent(10).as_deref(), Some("worker"));
        first.update("notes", &done("worker", None));
        let states = BTreeMap::from([("notes".to_owned(), done("worker", None))]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = first.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        assert_eq!(fake.agent(10).as_deref(), Some("worker"));
        assert!(!run_ends(&fake, 10)[0].contains("No plan works on this issue now"));
    }

    /// A run that passed with its step's work waiting for a pull request goes in review only on
    /// a board with an In review status: on one without, its issue goes back to where it was,
    /// not In Progress (no plan works on it), and stays open until its sub-issues are closed.
    #[tokio::test]
    async fn a_run_waiting_for_a_pull_request_on_a_board_without_in_review_leaves_in_progress() {
        let fake = Arc::new(Fake::default());
        let repo = TrackerConfig {
            repo: "acme/noreview".into(),
            ..config()
        };
        let text = "api @worker:app Add the API";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        let api = done("worker", Some(evidence(Some("0123456789abcdef"))));
        tracking.update("api", &api);
        let states = BTreeMap::from([("api".to_owned(), api)]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        let (run, step) = (tracked.issue.unwrap().number, tracked.steps["api"].number);
        assert!(fake.open(step) && fake.open(run));
        assert_eq!(fake.status(run).as_deref(), Some("Todo"));
        assert_eq!(fake.agent(run), None);
    }

    /// Issue #10, "The parser", open: one a person names with `track: #10`.
    fn the_parser() -> BTreeMap<u64, FakeIssue> {
        let issue = FakeIssue {
            number: 10,
            title: "The parser".into(),
            open: true,
            body: "Its bugs.".into(),
            ..FakeIssue::default()
        };
        BTreeMap::from([(10, issue)])
    }

    /// The issues of a run's steps GitHub refuses as "was submitted too quickly" when the run
    /// starts, and those it answers beside them with no data and no error, don't hold up the
    /// steps: the run starts without them, and its problems (the feed) say so once, naming
    /// GitHub's limit, not that GitHub didn't say why. Once the minute GitHub asked to wait is
    /// over, the tracker makes them under the run's issue, one a step: it uses the open
    /// sub-issue with a step's marker that turned up meanwhile instead of making another.
    /// Each follows its step from where it is, the step that ended too.
    #[tokio::test(start_paused = true)]
    async fn step_issues_github_refused_for_its_rate_limit_are_made_once_later_as_steps_run() {
        let text = "track: #10\n\
                    api @worker:app Add the API\n\
                    ui after api @worker:app Show it in the web UI\n\
                    notes @worker:app Write the notes\n\
                    docs after ui @worker:app Document it";
        let plan = Plan::parse(text).unwrap();
        let title = |i: usize| step_title(&plan.steps[i], false);
        // GitHub makes the api step's issue, refuses the ui step's as submitted too quickly,
        // and answers the notes and docs steps' with nothing, not even an error; it asks to
        // wait a minute.
        let quick = vec![(title(1), true), (title(2), false), (title(3), false)];
        let fake = Arc::new(Fake {
            issues: Mutex::new(the_parser()),
            review_column: true,
            pacer: Some(Arc::default()),
            quick_titles: Mutex::new(quick),
            quick_wait: Some(Duration::from_secs(60)),
            ..Fake::default()
        });
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/late".into(),
            ..config()
        };
        let start = tokio::time::Instant::now();
        let tracking = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::ZERO, "nothing waited");
        let steps: Vec<&String> = tracking.tracked.steps.keys().collect();
        assert_eq!(steps, ["api"]);
        let waiting = "GitHub's limit for creating issues was reached; 3 step issues will be \
                       created when it allows";
        assert_eq!(problems(&tracking), [waiting]);
        // GitHub made the notes step's issue after all: its marker says so.
        let notes = FakeIssue {
            number: 12,
            title: title(2),
            open: true,
            body: step_body(&plan.steps[2], "r1", "boss", None, false),
            parent: Some(10),
            ..FakeIssue::default()
        };
        fake.issues.lock().unwrap().insert(12, notes);
        // The steps run meanwhile: ui ends before its issue is made.
        for (step, state) in [
            ("api", running("worker")),
            ("api", done("worker", None)),
            ("ui", running("worker")),
            ("ui", done("worker", None)),
            ("notes", running("worker")),
        ] {
            tracking.update(step, &state);
        }
        tokio::time::sleep(Duration::from_secs(120)).await;
        // Nothing more was created before GitHub's minute was over.
        let content = fake.content.lock().unwrap().clone();
        assert_eq!(content[0], (start, 4));
        let minute = Duration::from_secs(60);
        assert!(
            content[1..].iter().all(|(at, _)| *at - start >= minute),
            "{content:?}"
        );
        // One issue a step, under the run's: the tracker made the api, ui and docs steps',
        // assigned to the account, and used the notes step's.
        let created = fake.calls("createIssue");
        let titles: Vec<&str> = created
            .iter()
            .map(|c| c["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, [title(0), title(1), title(3)]);
        assert!(created.iter().all(|c| c["assigneeIds"] == json!(["U1"])));
        for step in ["api", "ui", "notes", "docs"] {
            let issues = fake.issues.lock().unwrap();
            let marked: Vec<&FakeIssue> = issues
                .values()
                .filter(|i| i.body.contains(&step_marker(step)))
                .collect();
            assert_eq!(marked.len(), 1, "{step}");
            assert_eq!(marked[0].parent, Some(10), "{step}");
        }
        let blocked: Vec<(Value, Value)> = fake
            .calls("addBlockedBy")
            .iter()
            .map(|c| (c["issueId"].clone(), c["blockingIssueId"].clone()))
            .collect();
        assert_eq!(
            blocked,
            [(json!("I13"), json!("I11")), (json!("I14"), json!("I13"))]
        );
        // The plan record went first, and the issues follow their steps from where they are.
        assert_eq!(fake.calls("planRecord").len(), 1);
        let starts = fake.calls("stepStart");
        let api = starts[0]["body"].as_str().unwrap();
        assert!(api.contains("[plan record]("), "{api}");
        assert!(starts.iter().any(|c| c["subjectId"] == "I12"));
        let ui = fake.calls("addComment");
        let ui = ui.iter().find(|c| c["subjectId"] == "I13").unwrap();
        let said = ui["body"].as_str().unwrap();
        assert!(said.contains("did step `ui`"), "{said}");
        assert!(!fake.open(11) && !fake.open(13));
        assert_eq!(fake.status(13).as_deref(), Some("Done"));
        assert_eq!(fake.status(12).as_deref(), Some("🏗 In progress"));
        assert_eq!(fake.status(14).as_deref(), Some("Todo"));

        tracking.update("notes", &done("worker", None));
        tracking.update("docs", &done("worker", None));
        let states: BTreeMap<String, StepState> = plan
            .steps
            .iter()
            .map(|s| (s.id.clone(), done("worker", None)))
            .collect();
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        let numbers: Vec<(&str, u64)> = tracked
            .steps
            .iter()
            .map(|(step, issue)| (step.as_str(), issue.number))
            .collect();
        let want = [("api", 11), ("docs", 14), ("notes", 12), ("ui", 13)];
        assert_eq!(numbers, want);
        // The notes step's was only recognized by its text: GitHub never said it made it (#4674).
        let mut confirmed: Vec<u64> = tracked.made.iter().map(|issue| issue.number).collect();
        confirmed.sort_unstable();
        assert_eq!(confirmed, [11, 13, 14]);
        let made = "GitHub's limit for creating issues was reached; 3 step issues were created \
                    when it allowed";
        assert_eq!(tracked.problems, [made]);
    }

    /// A run that starts while the account's pacer holds content back (GitHub asked a
    /// tracker of the account to wait) waits neither for its step issues nor for its plan
    /// record: they go once the pacer lets them. A batch GitHub then refuses as a whole as
    /// submitted too quickly waits the time GitHub asked for and goes again as it was,
    /// assigned to the account. A run that ends while the pacer would hold them back for
    /// over another minute gives up on them: its problems name the steps that have no issue,
    /// and say what else wasn't done.
    #[tokio::test(start_paused = true)]
    async fn step_issues_the_pacer_holds_back_are_made_once_it_allows_or_named_at_the_end() {
        let text = "track: #10\napi @worker:app Add the API\nui after api @worker:app Show it";
        let plan = Plan::parse(text).unwrap();
        // Repositories of their own: claims are per process, and tests run at once.
        let tracker = |repo: &str| TrackerConfig {
            repo: repo.into(),
            project: None,
            ..config()
        };
        let states: BTreeMap<String, StepState> = plan
            .steps
            .iter()
            .map(|s| (s.id.clone(), done("worker", None)))
            .collect();
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        let waiting = "GitHub's limit for creating issues was reached; 2 step issues will be \
                       created when it allows";

        // GitHub asked a tracker of the account to wait 90 seconds; then it refuses both
        // step issues as submitted too quickly, asking to wait 30 seconds more.
        let pacer = Arc::new(Pacer::default());
        pacer.limited(Some(Duration::from_secs(90)));
        let quick = plan.steps.iter().map(|s| (step_title(s, false), true));
        let fake = Arc::new(Fake {
            issues: Mutex::new(the_parser()),
            pacer: Some(pacer),
            quick_titles: Mutex::new(quick.collect()),
            quick_wait: Some(Duration::from_secs(30)),
            ..Fake::default()
        });
        let start = tokio::time::Instant::now();
        let repo = tracker("acme/held");
        let tracking = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::ZERO, "nothing waited");
        assert!(tracking.tracked.steps.is_empty());
        assert_eq!(problems(&tracking), [waiting]);
        assert!(fake.content.lock().unwrap().is_empty());
        tracking.update("api", &done("worker", None));
        tokio::time::sleep(Duration::from_secs(180)).await;
        // The two issues went once the pacer let them, and again 30 seconds after GitHub
        // refused them: once each, assigned.
        let batches: Vec<Duration> = fake
            .content
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, n)| *n == 2)
            .map(|(at, _)| *at - start)
            .collect();
        let ms = Duration::from_millis;
        assert_eq!(batches, [ms(90_750), ms(120_750)]);
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 2);
        assert!(
            created.iter().all(|c| c["assigneeIds"] == json!(["U1"])),
            "{created:?}"
        );
        assert_eq!(fake.calls("planRecord").len(), 1);
        assert!(!fake.open(11) && fake.open(12), "the api step is done");
        tracking.update("ui", &done("worker", None));
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert_eq!(tracked.steps.len(), 2);
        let made = "GitHub's limit for creating issues was reached; 2 step issues were created \
                    when it allowed";
        assert_eq!(tracked.problems, [made]);

        // Another run starts while the pacer would hold content back for 100 seconds, and
        // ends at once.
        let pacer = Arc::new(Pacer::default());
        pacer.limited(Some(Duration::from_secs(100)));
        let fake = Arc::new(Fake {
            issues: Mutex::new(the_parser()),
            pacer: Some(pacer),
            ..Fake::default()
        });
        let repo = tracker("acme/given-up");
        let tracking = start_with(fake.clone(), repo, &plan, "r2", "boss", None)
            .await
            .unwrap();
        assert_eq!(problems(&tracking), [waiting]);
        for (step, state) in &states {
            tracking.update(step, state);
        }
        record.id = "r2".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.steps.is_empty());
        let no_issue = "steps api and ui have no issue: GitHub's limit for creating issues \
                        didn't allow them before the run ended";
        let no_record = "GitHub's limit for creating content didn't allow this before the run \
                         ended: posting the plan record";
        assert_eq!(tracked.problems, [waiting, no_issue, no_record]);
        assert!(fake.calls("createIssue").is_empty());
        assert!(fake.calls("planRecord").is_empty());
    }

    /// Issue #1695: the step issues GitHub's limit held back when a run started are in the
    /// tasks sent once they are made, as those made at the start are: a step's own issue,
    /// then those of the steps whose work it applies. The run's context shares them with its
    /// tracking, as each runner builds it, so the pull request step's task carries its issue,
    /// and its description's Closes lines name it with those its work's commits reference.
    #[tokio::test(start_paused = true)]
    async fn step_issues_made_late_are_in_the_tasks_sent_after_and_the_pull_request_closes_them() {
        let text = "track: #10\n\
                    impl @worker:app Add the API\n\
                    check after impl @worker:app apply=impl Check it\n\
                    ship after check pr @worker:app";
        let plan = Plan::parse(text).unwrap();
        // GitHub refuses every step issue as submitted too quickly, asking to wait a minute.
        let quick = plan.steps.iter().map(|s| (step_title(s, false), true));
        let fake = Arc::new(Fake {
            issues: Mutex::new(the_parser()),
            quick_titles: Mutex::new(quick.collect()),
            quick_wait: Some(Duration::from_secs(60)),
            ..Fake::default()
        });
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/refs".into(),
            project: None,
            ..config()
        };
        let tracking = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert!(tracking.tracked.steps.is_empty());
        let ctx = crate::plan::RunContext {
            issues: tracking.refs.clone(),
            ..crate::plan::RunContext::default()
        };
        for step in ["impl", "check", "ship"] {
            assert_eq!(ctx.issues.get(step), Vec::<String>::new(), "{step}");
        }
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(fake.calls("createIssue").len(), 3);
        assert_eq!(ctx.issues.get("impl"), ["acme/refs#11"]);
        assert_eq!(ctx.issues.get("check"), ["acme/refs#12", "acme/refs#11"]);
        assert_eq!(ctx.issues.get("ship"), ["acme/refs#13"]);
        assert_eq!(tracking.refs.get("ship"), ctx.issues.get("ship"));
        // The pull request closes the issues its work's commits reference (check's task's,
        // whose branch has impl's work too), then those its step's task carries.
        let mut closes = ctx.issues.get("check");
        closes.extend(ctx.issues.get("ship"));
        let asked = crate::pulls::Asked {
            by: "boss".into(),
            ..crate::pulls::Asked::default()
        };
        let body = crate::pulls::description(&closes, "acme/refs", &asked, &[]);
        assert!(
            body.starts_with("Closes #12\nCloses #11\nCloses #13\n\nOpened by Proofkin"),
            "{body}"
        );
    }
}
