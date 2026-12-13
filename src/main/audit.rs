use super::*;

pub(super) fn run_audit(
    profile: &str,
    limit: usize,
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
    let entries = AuditLog::read_records(&profile.audit_path(), limit)?;
    if json {
        for entry in &entries {
            println!("{}", serde_json::to_string(entry)?);
        }
        return Ok(());
    }
    if entries.is_empty() {
        println!("profile '{}': no peer tasks recorded yet", profile.name);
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

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(11_016), "2000-02-29");
        assert_eq!(civil_date(20_772), "2026-11-15");
    }
}
