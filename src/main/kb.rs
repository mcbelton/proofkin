use super::*;

#[derive(Subcommand)]
pub(super) enum KbCommand {
    /// List topics (troubleshooting guides are marked).
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print a topic.
    Show {
        topic: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add or replace a topic from a Markdown file (`-` for stdin).
    Add {
        topic: String,
        file: PathBuf,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a topic, or one lesson from plan-lessons.
    Remove {
        topic: String,
        /// The id shown after lesson: in the output of kb show plan-lessons.
        #[arg(long, value_name = "ID")]
        lesson: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Topics containing all the words.
    Search {
        #[arg(required = true)]
        words: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Learn from how things ran: write the ops report (health, incidents, tasks,
    /// runs) into the topic `ops-summary`, for the learn playbook and context=all.
    Learn {
        #[arg(long, default_value_t = 168)]
        hours: u64,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Keep content from elsewhere as a topic.
    #[command(subcommand)]
    Import(KbImportCommand),
    /// Planning lessons (plan-lessons): list them with their counts, say which help, pin
    /// them, or add your own.
    #[command(subcommand)]
    Lesson(KbLessonCommand),
}

#[derive(Subcommand)]
pub(super) enum KbLessonCommand {
    /// Each lesson with its id, how often later runs confirmed and contradicted it, your
    /// feedback, and whether the plan drafter reads it.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add a lesson in your own words (one line, at most 300 characters).
    Add {
        #[arg(required = true)]
        words: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark a lesson useful: the drafter reads it even if later runs contradict it.
    Useful {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark a lesson not useful: the drafter stops reading it (and it is unpinned).
    NotUseful {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Take back Useful or Not useful, so later runs' counts decide again.
    Unmark {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Pin a lesson: the drafter always reads it, before the others.
    Pin {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Unpin a lesson.
    Unpin {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum KbImportCommand {
    /// Search Microsoft 365 through Work IQ and keep what it cites as a topic, marked with
    /// the results' sensitivity labels, for a step's context=. Nothing is written when
    /// every result was withheld.
    Workiq {
        topic: String,
        /// What to look for.
        #[arg(long)]
        query: String,
        /// Where to look, as a step's workiq= takes it: all (default), or a list of email,
        /// meetings, files, teams, people, connectors.
        #[arg(long)]
        from: Option<String>,
        /// Overwrite the topic if it exists.
        #[arg(long)]
        replace: bool,
        /// Characters of result text to keep, from 1000 to 64000 (default 16000). Text
        /// past it is cut, and the topic ends with a line saying so.
        #[arg(long, default_value_t = proofkin::workiq::content::DEFAULT_CAP)]
        max_chars: usize,
        /// Keep at most this many results, the most relevant ones (default: all).
        #[arg(long)]
        max_results: Option<usize>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

pub(super) async fn run_kb(command: KbCommand) -> Result<()> {
    match command {
        KbCommand::Import(KbImportCommand::Workiq {
            topic,
            query,
            from,
            replace,
            max_chars,
            max_results,
            profile,
        }) => {
            let profile = Profile::open(&profile.name)?;
            let work = proofkin::workiq::context::ClientWork::for_profile(&profile)?;
            let keep = proofkin::workiq::import::Keep {
                chars: max_chars,
                results: max_results,
            };
            let done = proofkin::workiq::import::import_knowledge_keeping(
                &work,
                &profile.knowledge(),
                &topic,
                &query,
                from.as_deref(),
                replace,
                keep,
            )
            .await?;
            if let Some(note) = done.fallback_note {
                println!("{note}");
            }
            println!(
                "profile '{}': saved topic {} from Work IQ: {} result(s) kept ({}), {} withheld",
                profile.name,
                done.topic,
                done.kept,
                done.labels.join(", "),
                done.withheld
            );
            if done.not_asked > 0 {
                println!(
                    "{} less relevant result(s) left out: you asked for {}",
                    done.not_asked,
                    max_results.unwrap_or_default()
                );
            }
            if let Some(cut) = done.cut {
                println!("{cut}");
            }
        }
        KbCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let topics = profile.knowledge().list();
            if topics.is_empty() {
                println!(
                    "profile '{}' has no knowledge yet: run the discover playbook, or kb add",
                    profile.name
                );
            }
            for t in topics {
                let kind = match &t.tsg {
                    Some(g) => format!(
                        "TSG ({}, fix: {}{})",
                        g.status,
                        g.fix,
                        g.monitor
                            .as_ref()
                            .map(|m| format!(", monitor {m}"))
                            .unwrap_or_default()
                    ),
                    None if t.cut => format!("{} chars, cut", t.chars),
                    None => format!("{} chars", t.chars),
                };
                println!("  {:<28} {kind}", t.name);
            }
        }
        KbCommand::Show { topic, profile } => {
            print!(
                "{}",
                Profile::open(&profile.name)?.knowledge().read(&topic)?
            )
        }
        KbCommand::Add {
            topic,
            file,
            profile,
        } => {
            let text = if file.as_os_str() == "-" {
                let mut text = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
                text
            } else {
                std::fs::read_to_string(&file)
                    .with_context(|| format!("reading {}", file.display()))?
            };
            let profile = Profile::open(&profile.name)?;
            profile.knowledge().write(&topic, &text, "added by hand")?;
            println!("profile '{}': saved topic {topic}", profile.name);
        }
        KbCommand::Remove {
            topic,
            lesson,
            profile,
        } => {
            let kb = Profile::open(&profile.name)?.knowledge();
            if let Some(id) = lesson {
                if topic != proofkin::retro::TOPIC {
                    bail!("--lesson is for the plan-lessons topic");
                }
                if !proofkin::retro::remove(&kb, &id)? {
                    bail!("there is no lesson '{id}' in plan-lessons");
                }
            } else if !kb.remove(&topic)? {
                bail!("there is no topic '{topic}'");
            }
        }
        KbCommand::Search { words, profile } => {
            for topic in Profile::open(&profile.name)?
                .knowledge()
                .search(&words.join(" "))
            {
                println!("  {topic}");
            }
        }
        KbCommand::Lesson(command) => run_kb_lesson(command)?,
        KbCommand::Learn { hours, profile } => {
            let profile = Profile::open(&profile.name)?;
            let report = ops_report(&profile, hours)?;
            profile.knowledge().write(
                "ops-summary",
                &report,
                &format!("ops report of the last {hours} hours"),
            )?;
            println!(
                "profile '{}': wrote topic ops-summary ({} chars); analyze it with the learn playbook",
                profile.name,
                report.chars().count()
            );
        }
    }
    Ok(())
}

/// `proofkin kb lesson`: the owner's view of plan-lessons and their say on each lesson.
fn run_kb_lesson(command: KbLessonCommand) -> Result<()> {
    use proofkin::retro::{self, Change, Feedback, Reading};
    let (profile, id, change, done) = match command {
        KbLessonCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let text = profile.knowledge().read(retro::TOPIC).unwrap_or_default();
            let listed = retro::listed(&text);
            if listed.is_empty() {
                println!(
                    "profile '{}' has no planning lessons yet: add one with kb lesson add",
                    profile.name
                );
            }
            for (lesson, reading) in listed {
                let origin = if lesson.by_owner {
                    format!("added by you, {} UTC", lesson.date)
                } else {
                    format!("run {}, {} UTC", lesson.run, lesson.date)
                };
                let feedback = match lesson.feedback {
                    Some(Feedback::Useful) => ", useful",
                    Some(Feedback::NotUseful) => ", not useful",
                    None => "",
                };
                let pinned = if lesson.pinned { ", pinned" } else { "" };
                let reading = match reading {
                    Reading::Reads => "the drafter reads it",
                    Reading::Pinned => "the drafter reads it first",
                    Reading::NotUseful => "the drafter doesn't read it: not useful",
                    Reading::Contradicted => {
                        "the drafter doesn't read it: contradicted more often than confirmed"
                    }
                    Reading::BeyondLimit => {
                        "the drafter doesn't read it: not among the 20 it reads"
                    }
                };
                println!("{}  {}", lesson.id, lesson.text);
                println!(
                    "    confirmed {}, contradicted {}{feedback}{pinned}; {reading} ({origin})",
                    lesson.confirmed, lesson.contradicted
                );
            }
            return Ok(());
        }
        KbLessonCommand::Add { words, profile } => {
            let profile = Profile::open(&profile.name)?;
            let text = words.join(" ");
            match retro::add(&profile.knowledge(), &text, proofkin::runs::unix_now())? {
                Ok(id) => println!("profile '{}': added lesson {id}", profile.name),
                Err(why) => bail!("{why}"),
            }
            return Ok(());
        }
        KbLessonCommand::Useful { id, profile } => (
            profile,
            id,
            Change::Feedback(Some(Feedback::Useful)),
            "is marked useful",
        ),
        KbLessonCommand::NotUseful { id, profile } => (
            profile,
            id,
            Change::Feedback(Some(Feedback::NotUseful)),
            "is marked not useful: the drafter no longer reads it",
        ),
        KbLessonCommand::Unmark { id, profile } => (
            profile,
            id,
            Change::Feedback(None),
            "is neither useful nor not useful now",
        ),
        KbLessonCommand::Pin { id, profile } => (
            profile,
            id,
            Change::Pinned(true),
            "is pinned: the drafter always reads it",
        ),
        KbLessonCommand::Unpin { id, profile } => {
            (profile, id, Change::Pinned(false), "is no longer pinned")
        }
    };
    let profile = Profile::open(&profile.name)?;
    if !retro::change(&profile.knowledge(), &id, change)? {
        bail!("there is no lesson '{id}' in plan-lessons");
    }
    println!("profile '{}': lesson {id} {done}", profile.name);
    Ok(())
}
