use super::*;

/// Which entries `proofkin audit` shows (#2499): the search, filters and paging `GET
/// /api/audit` takes, as flags.
#[derive(clap::Args, Debug)]
pub(super) struct AuditSearch {
    /// How many entries to show: the newest that match, or the newest before --before.
    #[arg(
        long,
        default_value_t = 20,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..),
    )]
    pub limit: usize,
    /// Show only entries with each of these words, in any case, in their text, step, pull
    /// request, plan, run or peer.
    #[arg(long, value_name = "WORDS", conflicts_with = "export")]
    pub search: Option<String>,
    /// Show only entries of these kinds, comma-separated: task, merge (an automatic merge),
    /// pause, control, stand_in, merge_hold, limits, peer_review, peer_approval, peer_account,
    /// knowledge_share, conversation, chat_memory, chat_action, chat_tool_action,
    /// plan_priority, plan_wait, plan_pause, peer_name, fix_main, owner_merge, inbox_call,
    /// inbox_run, inbox_act, inbox_delete, inbox_done, branch_removed, worker_edit.
    #[arg(long, value_name = "KINDS", conflicts_with = "export")]
    pub kind: Option<String>,
    /// Show only what these did, comma-separated: you, lead (a lead session), boss (this agent
    /// on its own, such as an automatic merge or a schedule), peer (a peer's task or
    /// request) and token (no known user).
    #[arg(long, value_name = "WHO", conflicts_with = "export")]
    pub by: Option<String>,
    /// Show only what was asked from these, comma-separated: web_ui, cli, lead, schedule, api
    /// and idea. An entry that doesn't say where it came from matches none of them.
    #[arg(long, value_name = "WHERE", conflicts_with = "export")]
    pub from: Option<String>,
    /// Show only entries from this time on: a span back from now (7d, 24h, 30m), a date
    /// (2026-12-01), an RFC 3339 time or Unix milliseconds.
    #[arg(long, value_name = "TIME", conflicts_with = "export")]
    pub since: Option<String>,
    /// Show only entries before this time, taken as --since takes it; a date includes that
    /// whole day.
    #[arg(long, value_name = "TIME", conflicts_with = "export")]
    pub until: Option<String>,
    /// Show the entries older than CURSOR: the cursor the newer page ended with ("older
    /// entries: add --before CURSOR"). Keep the other flags as they were to page back.
    #[arg(long, value_name = "CURSOR", conflicts_with = "export")]
    pub before: Option<u64>,
}

impl AuditSearch {
    /// Whether it asks for less than the newest entries.
    fn narrows(&self) -> bool {
        [
            &self.search,
            &self.kind,
            &self.by,
            &self.from,
            &self.since,
            &self.until,
        ]
        .iter()
        .any(|flag| flag.is_some())
            || self.before.is_some()
    }

    /// The page of the log at `path` it asks for, oldest first as `proofkin audit` prints it,
    /// and the cursor of the page before it. A flag's value it can't read is refused, saying
    /// what that flag takes.
    fn read(
        &self,
        path: &std::path::Path,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<proofkin::audit::search::Page> {
        let filter = proofkin::audit::search::Filter::of_query(
            self.search.as_deref(),
            self.kind.as_deref(),
            self.by.as_deref(),
            self.from.as_deref(),
            self.since.as_deref(),
            self.until.as_deref(),
            now,
        )
        .map_err(|e| anyhow::anyhow!("--{e}"))?;
        let mut page = proofkin::audit::search::read_page(path, &filter, self.before, self.limit)?;
        page.records.reverse();
        Ok(page)
    }
}

pub(super) fn run_audit(
    profile: &str,
    search: &AuditSearch,
    json: bool,
    export: Option<&str>,
    header: Option<&str>,
) -> Result<()> {
    let profile = Profile::open(profile)?;
    if let Some(sink) = export {
        println!(
            "{}",
            proofkin::audit_export::configure(&profile, sink, header)?
        );
        return Ok(());
    }
    let export_status = || {
        if let Some(status) = proofkin::audit_export::status(&profile) {
            println!("{status}");
        }
    };
    let page = search.read(&profile.audit_path(), chrono::Utc::now())?;
    let (entries, next) = (page.records, page.next);
    if json {
        for entry in &entries {
            println!("{}", serde_json::to_string(entry)?);
        }
        // Not on stdout, which stays one JSON record a line.
        if let Some(next) = next {
            eprintln!("older entries: add --before {next}");
        }
        return Ok(());
    }
    if entries.is_empty() {
        if search.narrows() {
            println!("profile '{}': no audit entries match", profile.name);
        } else {
            println!("profile '{}': no peer tasks recorded yet", profile.name);
        }
        export_status();
        return Ok(());
    }
    println!(
        "{:<20} {:<14} {:>5} {:<8} {:<16} {:<8} {:>8}  prompt",
        "time (UTC)", "peer", "task", "provider", "access", "outcome", "seconds"
    );
    let timestamp = |ms| {
        let secs = ms / 1000;
        let (days, rem) = (secs / 86_400, secs % 86_400);
        format!(
            "{} {:02}:{:02}:{:02}",
            civil_date(days),
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        )
    };
    let mut tasks = Vec::new();
    for record in entries {
        let e = match record {
            AuditRecord::Task(task) => *task,
            AuditRecord::Pause(record) => {
                let text = match record.event {
                    PauseEvent::Pause => "Paused by its owner",
                    PauseEvent::Resume => "Resumed by its owner",
                };
                println!("{:<20} {text}", timestamp(record.ts_ms));
                continue;
            }
            AuditRecord::Control(record) => {
                let text = proofkin::agent::describe_control_status(
                    "This agent",
                    record.state,
                    &record.status,
                );
                let origin = record
                    .origin
                    .map_or_else(String::new, |origin| format!(" ({origin})"));
                println!(
                    "{:<20} {} asked: {text}{origin}",
                    timestamp(record.ts_ms),
                    record.requested_by
                );
                continue;
            }
            AuditRecord::StandIn(record) => {
                // Only the kind: the question itself stays in the stand-in's log.
                println!(
                    "{:<20} The stand-in decided a question: {}",
                    timestamp(record.ts_ms),
                    record.standin.name()
                );
                continue;
            }
            AuditRecord::MergeHold(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.text());
                continue;
            }
            AuditRecord::Limits(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PeerReview(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PeerApproval(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PeerAccount(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::KnowledgeShare(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::Conversation(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::ChatAction(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PlanPriority(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PlanWait(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PlanPause(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.text());
                continue;
            }
            AuditRecord::ChatToolAction(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PeerName(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::FixMain(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::OwnerMerge(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::InboxCall(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::ChatMemory(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::InboxRun(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::InboxAct(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::InboxDelete(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::WorkerEdit(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::BranchRemoved(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::InboxDone(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
        };
        if e.is_automatic_merge() {
            // Not a task: the boss merged a plan's pull request.
            println!(
                "{:<20} {}",
                timestamp(e.ts_ms),
                e.origin
                    .as_deref()
                    .unwrap_or("The boss merged a pull request.")
            );
            continue;
        }
        let access = e.access.map_or("-".to_owned(), |a| a.to_string());
        let outcome = serde_json::to_value(e.outcome)?;
        println!(
            "{:<20} {:<14} {:>5} {:<8} {:<16} {:<8} {:>8.1}  {} chars, sha256 {}{}{}{}{}",
            timestamp(e.ts_ms),
            e.peer,
            e.task_id,
            if e.team {
                "team".to_owned()
            } else {
                e.provider.to_string()
            },
            access,
            outcome.as_str().unwrap_or("?"),
            e.duration_ms as f64 / 1000.0,
            e.prompt_chars,
            &e.prompt_sha256[..12],
            Some(&e.images)
                .filter(|images| !images.is_empty())
                .map(|images| format!("\n{:>22}{}", "images: ", proofkin::images::describe(images)))
                .unwrap_or_default(),
            e.origin
                .as_deref()
                .map(|of| format!("\n{:>22}{of}", "part of: "))
                .unwrap_or_default(),
            e.error
                .as_deref()
                .map(|err| format!("\n{:>22}{err}", "error: "))
                .unwrap_or_default(),
            e.usage
                .as_ref()
                .map(|u| format!("\n{:>22}{}", "used: ", u.describe()))
                .unwrap_or_default(),
        );
        if let Some(note) = &e.approval_note {
            println!(
                "{:>22}{}: {note}",
                "delegate: ",
                e.model.as_deref().unwrap_or("default model")
            );
        }
        tasks.push(e);
    }
    let totals = proofkin::audit::usage_totals(&tasks);
    if !totals.is_empty() {
        println!("usage by peer and provider, as providers reported it:");
        for t in &totals {
            println!(
                "  {:<14} {:<8} {:>5} task{}  {}",
                t.peer,
                t.provider,
                t.tasks,
                if t.tasks == 1 { " " } else { "s" },
                t.usage.describe()
            );
        }
    }
    println!("log: {}", profile.audit_path().display());
    if let Some(next) = next {
        println!("older entries: add --before {next}");
    }
    export_status();
    Ok(())
}

/// `YYYY-MM-DD` for days since 1970-01-01 (proleptic Gregorian calendar).
fn civil_date(days: u64) -> String {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proofkin::audit::{MergeHoldEvent, MergeHoldFrom, MergeHoldRecord, PauseRecord};

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(11_016), "2000-02-29");
        assert_eq!(civil_date(20_772), "2026-11-15");
    }

    fn search(args: &[&str]) -> std::result::Result<AuditSearch, clap::Error> {
        let args = ["proofkin", "audit", "--profile", "alice"]
            .iter()
            .chain(args);
        match Cli::try_parse_from(args)?.command {
            Some(Command::Audit { search, .. }) => Ok(search),
            _ => unreachable!("proofkin audit parses as Command::Audit"),
        }
    }

    fn hold(ts_ms: u64, by: &str, from: Option<MergeHoldFrom>, step: &str) -> MergeHoldRecord {
        MergeHoldRecord {
            ts_ms,
            merge_hold: MergeHoldEvent::Hold,
            by: by.into(),
            from,
            run: Some("run-1".into()),
            step: Some(step.into()),
            pull: None,
            carried: None,
        }
    }

    fn steps(page: &proofkin::audit::search::Page) -> Vec<String> {
        page.records
            .iter()
            .map(|record| match record {
                AuditRecord::MergeHold(hold) => hold.step.clone().unwrap_or_default(),
                AuditRecord::Pause(_) => "pause".into(),
                other => panic!("not written by the test: {other:?}"),
            })
            .collect()
    }

    /// #2499: `proofkin audit`'s flags search, filter and page the log as `GET /api/audit`
    /// does: --search words, --kind, --by and --from lists, --since and --until times, and
    /// --before the cursor a page ended with, oldest first on each page as the command prints
    /// it; with no flags it still shows the newest 20.
    #[test]
    fn the_audit_flags_search_filter_and_page_back_through_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let log = AuditLog::new(path.clone());
        let (web, cli) = (Some(MergeHoldFrom::WebUi), Some(MergeHoldFrom::CommandLine));
        for i in 0..25u64 {
            let from = if i % 2 == 0 { web } else { cli };
            log.record_merge_hold(&hold(1_000 + i, "you", from, &format!("step-{i}")));
        }
        log.record_merge_hold(&hold(2_000, "lead", Some(MergeHoldFrom::Lead), "docs fix"));
        let pause = PauseRecord {
            ts_ms: 3_000,
            event: PauseEvent::Pause,
        };
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(&serde_json::to_string(&pause).unwrap());
        text.push('\n');
        std::fs::write(&path, text).unwrap();
        let now = chrono::DateTime::from_timestamp_millis(100_000).unwrap();
        let read = |args: &[&str]| search(args).unwrap().read(&path, now).unwrap();

        // No flags: the newest 20, oldest first, and a cursor to the older ones.
        let newest = read(&[]);
        assert_eq!(steps(&newest).len(), 20);
        assert_eq!(steps(&newest)[0], "step-7");
        assert_eq!(steps(&newest)[18..], ["docs fix", "pause"]);
        let older = read(&["--before", &newest.next.unwrap().to_string()]);
        let all: Vec<String> = (0..7).map(|i| format!("step-{i}")).collect();
        assert_eq!(steps(&older), all);
        assert_eq!(older.next, None);

        assert_eq!(steps(&read(&["--search", "DOCS fix"])), ["docs fix"]);
        assert_eq!(steps(&read(&["--kind", "pause"])), ["pause"]);
        assert_eq!(
            steps(&read(&["--by", "lead", "--from", "lead"])),
            ["docs fix"]
        );
        assert_eq!(
            steps(&read(&["--since", "1023", "--until", "2001"])),
            ["step-23", "step-24", "docs fix"]
        );

        // The filters keep through the pages --limit and --before make.
        let first = read(&["--kind", "merge_hold", "--from", "cli", "--limit", "5"]);
        assert_eq!(
            steps(&first),
            ["step-15", "step-17", "step-19", "step-21", "step-23"]
        );
        let cursor = first.next.unwrap().to_string();
        let args = ["--kind", "merge_hold", "--from", "cli", "--limit", "5"];
        let second = read(&[&args[..], &["--before", &cursor]].concat());
        assert_eq!(
            steps(&second),
            ["step-5", "step-7", "step-9", "step-11", "step-13"]
        );
    }

    /// #2499: a value `proofkin audit`'s search flags can't read is refused, naming the flag
    /// and what it takes, and the search flags don't go with --export.
    #[test]
    fn the_audit_flags_refuse_values_they_cant_read_and_dont_go_with_export() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let now = chrono::Utc::now();
        let refused = |args: &[&str]| {
            search(args)
                .unwrap()
                .read(&path, now)
                .unwrap_err()
                .to_string()
        };
        assert!(
            refused(&["--kind", "tasks"]).starts_with("--kind is one of task, merge, pause,"),
            "{}",
            refused(&["--kind", "tasks"])
        );
        assert!(refused(&["--by", "me"]).starts_with("--by is one of you, lead, boss, peer"));
        assert!(refused(&["--from", "email"]).starts_with("--from is one of web_ui, cli,"));
        assert!(refused(&["--since", "soon"]).starts_with("--since: "));
        assert!(refused(&["--until", "later"]).starts_with("--until: "));
        assert!(search(&["--before", "the start"]).is_err());
        assert!(search(&["--limit", "0"]).is_err());
        assert!(search(&["--kind", "task", "--export", "off"]).is_err());
        assert!(search(&["--before", "12", "--export", "off"]).is_err());
        assert!(search(&["--limit", "5", "--export", "off"]).is_ok());
    }
}
