use super::*;

#[derive(Subcommand)]
pub(super) enum WorkiqCommand {
    /// Print today's Work IQ calls against the budgets (from the profile's audit file).
    Usage {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the declarative agents Work IQ offers this profile's account: their names and the
    /// ids `agent=` takes on a `@workiq` step in a plan.
    Agents {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Check the Work IQ connection step by step (discovery, sign-in, token, tools, one small
    /// retrieve) and stop at the first failure, saying what fixes it and who can do that.
    /// The last step is one real call, counted in the audit and against the budget.
    Doctor {
        /// Print each check's name, result and fix as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change how many Work IQ calls this profile may make (a limit you leave out is kept).
    #[command(after_help = "\
examples:
  proofkin workiq budget --per-day 500 --profile alice
  proofkin workiq budget --per-run 40 --profile alice
Without a budget, 200 calls a day and 25 calls per run are allowed. A call over a budget
is not sent; it fails and is recorded as refused in workiq-audit.jsonl.")]
    Budget {
        /// Most calls a day (the local date).
        #[arg(long)]
        per_day: Option<u32>,
        /// Most calls in one run.
        #[arg(long)]
        per_run: Option<u32>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Allow Microsoft 365 changes, or stop them. On, a plan's `@workiq apply=STEP` step makes
    /// the changes step STEP proposed, once you signed them off (`approve @me`), and a digital
    /// worker's task for you may make changes in a folder whose `workiq` server was added with
    /// `--changes`, each one once you sign it off. Off (the default), neither makes any.
    #[command(after_help = "\
examples:
  proofkin workiq changes on --profile alice
  proofkin workiq changes on --wait 10m --profile alice
  proofkin workiq changes off --profile alice
A plan proposes changes in one step, you sign them off, and a later step makes exactly
those, once and in order:
  draft @worker:app mcp=workiq Draft the replies to this week's open escalations
  ok after draft approve @me Send these replies?
  send after ok @workiq apply=draft
In a digital worker's task for you (chat, Run task, the REPL, MCP or A2A), with the folder's
server added with `proofkin mcp add app workiq --workiq --changes`, each change its model
asks for waits for your sign-off of exactly that change, under Waiting for your approval,
for up to --wait; without your approval nothing is changed. Plan steps' tasks and peers'
tasks never get the change tools.
Your tenant's policy still applies on top: it may deny a change.")]
    Changes {
        #[arg(value_enum)]
        state: Switch,
        /// How long a change in a digital worker's task for you waits for your sign-off, in
        /// awake time: 1 to 10 minutes, as 5m or 5 (default: 5m, or the wait set before).
        #[arg(long, value_name = "MINUTES", value_parser = WorkIqChanges::parse_wait)]
        wait: Option<u32>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Also tell you in Microsoft 365 when a sign-off waits for you, or stop that: by mail to
    /// your Work IQ account's own address, or in a Teams chat you are a member of. A notice
    /// says which sign-off waits and how to answer it (in the web UI, or with /approve in the
    /// agent's terminal), never what you are asked to sign off. Off by default.
    #[command(after_help = "\
examples:
  proofkin workiq notices mail --profile alice
  proofkin workiq notices teams --list --profile alice
  proofkin workiq notices teams --chat 19:abc123@thread.v2 --profile alice
  proofkin workiq notices off --profile alice
A notice is sent for a plan's `approve @me` step (one that shows Microsoft 365 changes too)
and for each change a digital worker's task for you holds for your sign-off. It holds the
sign-off's title, the run and step (or the task's number), the agent's name and how to
answer, never the change's content, recipients or body, nor any step's result. It is sent
once, in the background, with your Work IQ account, through the audit (purpose notice,
counted against the budgets); one that fails is told in the activity and isn't sent again,
and the sign-off still waits. You still answer it in Proofkin.
Mail goes to the signed-in account's own address and isn't kept in Sent Items. Before
keeping a Teams chat, Proofkin checks you are a member of it. Teams' chat with yourself
(48:notes) isn't in the Microsoft Graph reference, so it isn't offered.
A digital worker that uses your Work IQ uses your setting: its notices come to you.")]
    Notices {
        /// Where notices go: off (the default), mail, or teams (with --chat).
        #[arg(value_enum)]
        to: NoticeTarget,
        /// The Teams chat notices go to, by its id (as --list shows it).
        #[arg(long, value_name = "ID")]
        chat: Option<String>,
        /// List your recent Teams chats to choose from, and change nothing.
        #[arg(long)]
        list: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Check, live, that Proofkin's writes through Work IQ work on your own surfaces: send a
    /// mail to your account's own address, post a message in a Teams chat you name, and set
    /// and then clear your Teams status message. Each write is read back, then cleaned up
    /// where Work IQ can; the report says what it couldn't clean up.
    #[command(after_help = "\
examples:
  proofkin workiq check-writes --account you@contoso.com --mail --status --profile alice
  proofkin workiq check-writes --account you@contoso.com --chat 19:abc123@thread.v2 --json
scripts/live_workiq.py runs it only with PROOFKIN_LIVE_WORKIQ_WRITES=1 (docs/work-iq.md).
--account must be the profile's own Work IQ account. The mail goes only to its own address
and is deleted once read back; the Teams message goes only to the chat you name (choose one
with only you in it: anyone in it sees the message) once Microsoft Graph says you are a
member of it, and is deleted once read back; the status message is set only while you have
none of your own, expires by itself after 15 minutes, and is cleared once read back.
Every call is in workiq-audit.jsonl: the mail and the message count toward the profile's
budgets (purpose notice), the status message toward the stand-in's own (purpose stand-in),
the read-backs and clean-ups as your command. Exits with 1 unless every write was
written, read back and cleaned up.

  proofkin workiq check-writes --account you@contoso.com --channel Payments/Releases --profile alice
--channel checks one Teams channel of yours instead, on its own: whether your tenant's Work IQ
policy lets a message through there, which only a real post shows. It first says exactly what
it will post, where and as whom, and posts that one message only once you type yes. Then it
says what Work IQ answered: posted, refused and why, or no clear answer (look in the channel;
it doesn't try again). The message stays in the channel until you delete it. Only you can run
it, at a terminal: never a model's step, a peer or an MCP tool. Its calls count toward the
profile's budget (purpose command). Exits with 1 unless the message was posted.")]
    CheckWrites {
        /// The profile's Work IQ account, as a check that it is the one you mean.
        #[arg(long, value_name = "EMAIL")]
        account: String,
        /// Send a mail to the account's own address.
        #[arg(long)]
        mail: bool,
        /// Post a message in this Teams chat, by its id (`proofkin workiq notices teams
        /// --list` shows yours).
        #[arg(long, value_name = "ID")]
        chat: Option<String>,
        /// Set and then clear your Teams status message.
        #[arg(long)]
        status: bool,
        /// Post one message in this Teams channel, once you said yes to it: `TEAM/CHANNEL`, by
        /// their names or IDs, or the channel's ID.
        #[arg(
            long,
            value_name = "TEAM/CHANNEL",
            conflicts_with_all = ["mail", "chat", "status"]
        )]
        channel: Option<String>,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// Where sign-off notices go.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum NoticeTarget {
    Off,
    Mail,
    Teams,
}

/// Refuses the check of a channel to anyone but the owner at this machine: to what a model
/// runs, and without a terminal to show the message and ask on (a plan's step, a check, an MCP
/// server).
fn only_the_owner_at_a_terminal() -> Result<()> {
    let refused = if proofkin::profile::run_by_a_model() {
        "a model's step can't run this check"
    } else if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        "there is no terminal to show you the message and ask on"
    } else {
        return Ok(());
    };
    bail!(
        "nothing was posted: {refused}; only you may post in a channel to check it: run it \
         yourself, in a terminal"
    )
}

/// Shows the owner the one message the check posts in `channel`, posts it once they typed yes,
/// and says what Work IQ answered. What it asks goes to stderr, so `json` stays alone on stdout.
async fn check_channel(
    profile: &Profile,
    account: &proofkin::profile::WorkIqAccount,
    channel: &str,
    json: bool,
) -> Result<()> {
    use proofkin::workiq::channel_refusals;
    use proofkin::workiq::write_check::ChannelCheck;
    let client = proofkin::workiq::context::client_for_profile(profile)?;
    let check = ChannelCheck::prepare(&client, channel, &account.upn).await?;
    eprint!(
        "{}Post it? Type yes to post it: ",
        check.preview().describe()
    );
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !answer.trim().eq_ignore_ascii_case("yes") {
        bail!("nothing was posted");
    }
    let report = check.post(&client).await;
    if let Err(e) = channel_refusals::keep(profile, account, &report) {
        eprintln!("note: couldn't keep the answer for messages to code owners: {e:#}");
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", report.describe());
    }
    if !report.posted() {
        std::process::exit(1);
    }
    Ok(())
}

pub(super) async fn run_workiq(command: WorkiqCommand) -> Result<()> {
    use proofkin::workiq::audit::{Audit, set_budget};
    match command {
        WorkiqCommand::Usage { profile } => {
            let profile = Profile::open(&profile.name)?;
            let report = Audit::for_profile(&profile).report()?;
            print!("{}", report.describe(&profile.name));
        }
        WorkiqCommand::Agents { profile } => {
            let profile = Profile::open(&profile.name)?;
            let client = proofkin::workiq::context::client_for_profile(&profile)?;
            print!(
                "{}",
                proofkin::workiq::context::agents_listing(&client).await?
            );
        }
        WorkiqCommand::Doctor { json, profile } => {
            let profile = Profile::open(&profile.name)?;
            let report = proofkin::workiq::doctor::Doctor::new(&profile).run().await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report.to_json())?);
            } else {
                print!("{}", report.describe());
            }
            if !report.passed() {
                std::process::exit(1);
            }
        }
        WorkiqCommand::Budget {
            per_day,
            per_run,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let budget = set_budget(&mut profile, per_day, per_run)?;
            println!(
                "profile '{}': Work IQ budget is {} calls a day and {} calls per run",
                profile.name,
                budget.per_day(),
                budget.per_run()
            );
        }
        WorkiqCommand::Changes {
            state,
            wait,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let on = state == Switch::On;
            if !on && wait.is_some() {
                bail!("--wait is for `proofkin workiq changes on`");
            }
            // Turned on again without --wait, it keeps the wait set before.
            let kept = profile
                .config
                .workiq_changes
                .as_ref()
                .and_then(|c| c.wait_minutes);
            profile.config.workiq_changes = on.then(|| WorkIqChanges {
                wait_minutes: wait.or(kept),
            });
            profile.save()?;
            if let Some(changes) = &profile.config.workiq_changes {
                println!(
                    "profile '{}': Microsoft 365 changes are on: a plan's @workiq apply=STEP step makes the changes step STEP proposed, once you sign them off, and a digital worker's task for you, in a folder whose workiq server has --changes, makes each change it asks for once you sign it off, waiting up to {} minute{} for you",
                    profile.name,
                    changes.wait_minutes(),
                    if changes.wait_minutes() == 1 { "" } else { "s" }
                );
            } else {
                println!(
                    "profile '{}': Microsoft 365 changes are off: plans and digital workers' tasks make none",
                    profile.name
                );
            }
        }
        WorkiqCommand::Notices {
            to,
            chat,
            list,
            profile,
        } => {
            use proofkin::profile::WorkIqNotices;
            use proofkin::workiq::notice;
            let mut profile = Profile::open(&profile.name)?;
            let holder = profile.workiq_profile()?;
            if holder.name != profile.name {
                bail!(
                    "'{}' uses '{}''s Work IQ account, so its sign-off notices go where '{}''s go; set them with: proofkin workiq notices off|mail|teams --profile {}",
                    profile.name,
                    holder.name,
                    holder.name,
                    holder.name
                );
            }
            if to != NoticeTarget::Teams && (chat.is_some() || list) {
                bail!("--chat and --list are for `proofkin workiq notices teams`");
            }
            let setting = match (to, chat) {
                (NoticeTarget::Off, _) => None,
                (NoticeTarget::Mail, _) => {
                    let (_, account) = profile.workiq_account()?;
                    if !account.upn.contains('@') {
                        bail!(
                            "notices by mail go to the Work IQ account's own address, and Proofkin doesn't know it for this sign-in ({}); sign in with your account (for Microsoft's CLI: proofkin auth login workiq --cli --account you@example.com --profile {}), or send notices to Teams: proofkin workiq notices teams --chat <id> --profile {}",
                            account.upn,
                            profile.name,
                            profile.name
                        );
                    }
                    Some(WorkIqNotices::Mail)
                }
                (NoticeTarget::Teams, Some(_)) if list => {
                    bail!("give --chat <id> or --list, not both");
                }
                (NoticeTarget::Teams, None) if list => {
                    let client = proofkin::workiq::context::client_for_profile(&profile)?;
                    let chats = notice::list_chats(&client).await?;
                    if chats.is_empty() {
                        println!(
                            "Microsoft Graph lists no Teams chats of yours that notices can go to"
                        );
                    } else {
                        println!(
                            "your recent Teams chats (id, type, topic); choose one with: proofkin workiq notices teams --chat <id> --profile {}",
                            profile.name
                        );
                        for chat in chats {
                            println!("  {}", chat.describe());
                        }
                    }
                    return Ok(());
                }
                (NoticeTarget::Teams, None) => {
                    bail!(
                        "give the Teams chat notices go to with --chat <id>; list yours with: proofkin workiq notices teams --list --profile {}",
                        profile.name
                    );
                }
                (NoticeTarget::Teams, Some(id)) => {
                    notice::check_chat_id(&id).map_err(|e| anyhow!(e))?;
                    let client = proofkin::workiq::context::client_for_profile(&profile)?;
                    notice::check_chat(&client, &id).await?;
                    Some(WorkIqNotices::Teams { chat: id })
                }
            };
            profile.config.workiq_notices = setting;
            profile.save()?;
            match &profile.config.workiq_notices {
                Some(setting) => {
                    let (_, account) = profile.workiq_account()?;
                    println!(
                        "profile '{}': sign-off notices go {}: each sign-off that waits for you is also told there, once (which one and how to answer it, never what you sign off); you still answer it in Proofkin",
                        profile.name,
                        setting.describe(&account.upn)
                    );
                }
                None => println!(
                    "profile '{}': sign-off notices are off: a sign-off that waits for you shows only in Proofkin",
                    profile.name
                ),
            }
        }
        WorkiqCommand::CheckWrites {
            account,
            mail,
            chat,
            status,
            channel,
            json,
            profile,
        } => {
            use proofkin::workiq::write_check::WriteCheck;
            if channel.is_some() {
                only_the_owner_at_a_terminal()?;
            }
            let profile = Profile::open(&profile.name)?;
            let (holder, signed_in) = profile.workiq_account()?;
            if holder.name != profile.name {
                bail!(
                    "'{}' uses '{}''s Work IQ account; check its writes with --profile {}",
                    profile.name,
                    holder.name,
                    holder.name
                );
            }
            if !signed_in.upn.eq_ignore_ascii_case(account.trim()) {
                bail!(
                    "profile '{}' is signed in to Work IQ as {}, not {}; the check writes only with the account you name",
                    profile.name,
                    signed_in.upn,
                    account.trim()
                );
            }
            if let Some(channel) = channel {
                return check_channel(&profile, &signed_in, &channel, json).await;
            }
            let check = WriteCheck {
                mail,
                chat,
                status,
                ..WriteCheck::default()
            };
            let client = proofkin::workiq::context::client_for_profile(&profile)?;
            let report = check.run(Arc::new(client), &signed_in.upn).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report.describe());
            }
            if !report.passed() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
