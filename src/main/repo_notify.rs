//! `proofkin repo notify`: a repository's messages in Teams that ask its code owners for their
//! approval (#4783). The rules and their words are [`proofkin::approval_messages`]'s, as in
//! the web UI's API: here are only the command's arguments, whom it takes them from, and the
//! question before messages are on or one is sent.

use anyhow::ensure;
use proofkin::approval_messages::command;
use proofkin::approval_messages::desk::Last;
use proofkin::approval_messages::settings::{
    ApprovalMessages, Change, Connections, Listed, Place, Setting, WorkIq, owners_only,
};
use proofkin::approval_messages::{self as messages, Changed};
use proofkin::github::RepoStore;
use proofkin::project::ProjectStore;
use proofkin::repo_account::RepoRef;
use proofkin::settings_history::Origin;
use serde_json::{Value, json};

use super::*;

/// The arguments of `proofkin repo notify`.
#[derive(ClapArgs)]
#[command(
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    disable_help_subcommand = true
)]
pub(super) struct NotifyArgs {
    #[command(subcommand)]
    command: Option<NotifyCommand>,
    /// on, set, off, reset or test; without it, shows what is set and the last messages.
    #[arg(value_enum)]
    setting: Option<NotifySetting>,
    /// With reset: the value to give its default again.
    #[arg(value_enum, required_if_eq("setting", "reset"))]
    value: Option<NotifyValue>,
    /// With on, set or test: the Teams channel messages go to, by its team's name and its own,
    /// or their IDs.
    #[arg(long, value_name = "TEAM/CHANNEL")]
    channel: Option<String>,
    /// With on, set or test: whether each message mentions the whole channel.
    #[arg(long, value_enum)]
    mention_channel: Option<Switch>,
    /// The repository: its folder name on this profile, or owner/name (with its host, or as a
    /// URL, when several hosts have it). One that only a digital worker or a peer has works
    /// too.
    #[arg(long, required_unless_present = "project", conflicts_with = "project")]
    repo: Option<String>,
    /// Each of this project's repositories instead (proofkin project list).
    #[arg(long, value_name = "NAME")]
    project: Option<String>,
    /// Print it as JSON, in the web UI's words.
    #[arg(long)]
    json: bool,
    /// Agent profile (identity) to sign in.
    // Not ProfileArg, whose name must be there also when `ask` has the profile.
    #[arg(long, required = true)]
    profile: Option<String>,
}

#[derive(Subcommand)]
enum NotifyCommand {
    /// Show the message that asks for the approval of open pull requests, also ones Proofkin
    /// didn't open, and with --send, send it once you said yes.
    #[command(after_help = "\
It shows which of the pull requests aren't ready and why, whom the message asks, the channel
and the exact text. One that isn't ready is left out. The channel is the one in the
repository's settings; its automatic messages can stay off. The pull requests are only read.

With --send it shows the same, asks you in the terminal and, once you type yes, posts exactly
that, once. When anything in it changed meanwhile, it posts nothing and shows the message as it
is now. Only you can send: never a model's step, a peer, an MCP tool or a digital worker.

While the profile runs with --ui, that agent does it: it knows its peers' repositories too.
--json prints what the web UI's API answers; with --send, the question stays on stderr. Exits
with 1 when none of the pull requests is ready, or the message wasn't sent or may not have been.

examples:
  proofkin repo notify ask https://github.com/acme/shop/pull/7 --profile alice
  proofkin repo notify ask https://github.com/acme/shop/pull/7 --send --profile alice")]
    Ask(AskArgs),
}

/// The arguments of `proofkin repo notify ask`.
#[derive(ClapArgs)]
struct AskArgs {
    /// The addresses of open pull requests, all of one repository: 10 at most.
    #[arg(required = true, value_name = "URL")]
    links: Vec<String>,
    /// Send the message it shows, once you typed yes.
    #[arg(long)]
    send: bool,
    /// Print it as JSON, in the web UI's words.
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    profile: ProfileArg,
}

/// What `proofkin repo notify` does.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum NotifySetting {
    /// Turn messages on, once you said yes to what is sent, where and as whom.
    On,
    /// Change only the values given.
    Set,
    /// Turn messages off, keeping the channel.
    Off,
    /// Give one value its default again.
    Reset,
    /// Mail a made-up message to yourself alone.
    Test,
}

/// A value `proofkin repo notify reset` resets.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum NotifyValue {
    On,
    Channel,
    MentionChannel,
}

impl From<NotifyValue> for Setting {
    fn from(value: NotifyValue) -> Self {
        match value {
            NotifyValue::On => Self::On,
            NotifyValue::Channel => Self::Channel,
            NotifyValue::MentionChannel => Self::MentionChannel,
        }
    }
}

/// What the arguments ask for.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Show,
    /// Turn messages on, which always asks first.
    On(Change),
    /// Any other change, which asks only when messages would reach more with it.
    Change(Change),
    Test(Change),
}

impl NotifyArgs {
    /// Whether only someone at a terminal may do it: turning messages on, and changing a value.
    /// Turning them off is what a script of the owner's may need, and a test only reaches them.
    fn needs_a_terminal(&self) -> bool {
        use NotifySetting::{On, Reset, Set};
        matches!(self.setting, Some(On | Set | Reset))
    }

    fn action(&self) -> Result<Action> {
        let given = Change {
            on: None,
            channel: self
                .channel
                .as_deref()
                .map(|text| Some(messages::channel_of(text))),
            mention_channel: self.mention_channel.map(|to| Some(to == Switch::On)),
        };
        let nothing_given = given == Change::default();
        let action = match (self.setting, self.value) {
            (Some(NotifySetting::Reset), Some(value)) => {
                Action::Change(Change::reset(value.into()))
            }
            (Some(NotifySetting::Reset), None) => {
                bail!("reset needs the value to reset: on, channel or mention-channel")
            }
            (_, Some(_)) => bail!("only reset takes on, channel or mention-channel"),
            (Some(NotifySetting::On), None) => {
                return Ok(Action::On(Change {
                    on: Some(Some(true)),
                    ..given
                }));
            }
            (Some(NotifySetting::Set), None) => {
                ensure!(
                    !nothing_given,
                    "say what to set: --channel, --mention-channel or both"
                );
                return Ok(Action::Change(given));
            }
            (Some(NotifySetting::Test), None) => {
                ensure!(
                    self.project.is_none(),
                    "test takes one repository: name it with --repo"
                );
                return Ok(Action::Test(given));
            }
            (Some(NotifySetting::Off), None) => Action::Change(Change {
                on: Some(Some(false)),
                ..Change::default()
            }),
            (None, None) => Action::Show,
        };
        ensure!(
            nothing_given,
            "--channel and --mention-channel go with on, set or test"
        );
        Ok(action)
    }
}

/// What the command says, and whether it exits with 0.
struct Answer {
    /// For stdout: the text or the JSON alone.
    text: String,
    /// For stderr.
    notes: Vec<String>,
    ok: bool,
}

impl Answer {
    /// Prints it, and ends the process with 1 unless it is ok.
    fn give(&self) {
        for note in &self.notes {
            eprintln!("note: {note}");
        }
        println!("{}", self.text.trim_end());
        if !self.ok {
            std::process::exit(1);
        }
    }
}

pub(super) async fn run_notify(mut args: NotifyArgs) -> Result<()> {
    if let Some(NotifyCommand::Ask(args)) = args.command.take() {
        return run_ask(args).await;
    }
    let action = args.action()?;
    let profile = args.profile.as_deref().context("name your --profile")?;
    let profile = Profile::open(profile)?;
    if action != Action::Show {
        only_the_owner(&profile)?;
    }
    if args.needs_a_terminal() {
        at_a_terminal(CANT_CHANGE)?;
    }
    let running = proofkin::ui::approval_connections_in_running_ui(&profile).await?;
    let peers_known = running.is_some();
    let connections = match running {
        Some(connections) => connections,
        None => Connections::of(&profile, &[])?,
    };
    let chosen = Chosen::of(&args, &profile, &connections);
    let unsure = chosen
        .as_ref()
        .map_or(true, |chosen| chosen.unplaced(&connections));
    if unsure && !peers_known && !connections.offline.is_empty() {
        eprintln!(
            "note: '{}' isn't running with --ui, so which repositories its peers have isn't known",
            profile.name
        );
    }
    let mut agree = |question: &str| ask(&format!("{question}Is that right?"), CANT_CHANGE);
    let chosen = chosen?;
    let answer = notify(&args, action, &profile, &connections, chosen, &mut agree).await?;
    answer.give();
    Ok(())
}

/// `proofkin repo notify ask`: only `--send` is the owner's alone, as the rest sends nothing.
async fn run_ask(args: AskArgs) -> Result<()> {
    let profile = Profile::open(&args.profile.name)?;
    if args.send {
        only_the_owner(&profile)?;
        at_a_terminal(CANT_SEND)?;
    }
    let mut agree = |shown: &str| ask(&format!("{shown}\nSend exactly this?"), CANT_SEND);
    let said = command::run(&profile, &args.links, args.send, &mut agree).await?;
    let text = match args.json {
        true => serde_json::to_string_pretty(&said.json)?,
        false => said.text,
    };
    let answer = Answer {
        text,
        notes: Vec::new(),
        ok: said.ok,
    };
    answer.give();
    Ok(())
}

/// Refuses what changes the settings or sends a message or a test to anyone but the owner: to
/// what a model runs, a peer's task and an MCP server of its among them, and to a digital worker.
fn only_the_owner(profile: &Profile) -> Result<()> {
    ensure!(
        !proofkin::profile::run_by_a_model(),
        "nothing was changed or sent: a model's step can't change messages to code owners, test \
         them or send one; only you may: run it yourself, in a terminal"
    );
    owners_only(profile)
}

const CANT_CHANGE: &str = "nothing was changed: there is no terminal to ask you on, and only you \
                           may turn on or change messages to code owners: run it yourself, in a \
                           terminal, or use Settings in the web UI (off works without a terminal)";
const CANT_SEND: &str = "nothing was sent: there is no terminal to ask you on, and only you may \
                         send a message to code owners: run it yourself, in a terminal (without \
                         --send, it shows the message)";

/// Refuses with `cant` to send a message, to turn messages on or to change a value where the
/// owner can't be asked: a check, a repository's hook and an MCP server have no terminal, and a
/// model could unset the variable [`only_the_owner`] reads.
fn at_a_terminal(cant: &'static str) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        cant
    );
    Ok(())
}

/// Asks the owner `question` on stderr, so that JSON stays alone on stdout.
fn ask(question: &str, cant: &'static str) -> Result<bool> {
    at_a_terminal(cant)?;
    eprint!("{question} Type yes to agree: ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().eq_ignore_ascii_case("yes"))
}

/// Does `action` for the repositories `chosen`, asking with `ask` before messages reach more
/// than they do.
async fn notify(
    args: &NotifyArgs,
    action: Action,
    profile: &Profile,
    connections: &Connections,
    chosen: Chosen,
    ask: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<Answer> {
    let Chosen { repos, missing } = chosen;
    let mut notes: Vec<String> = missing
        .iter()
        .map(|repo| format!("{repo} is left out: it isn't connected and has no settings"))
        .collect();
    let (change, always) = match action {
        Action::Show => {
            if let Err(e) = owners_only(profile) {
                notes.push(format!("{e:#}"));
            }
            let saved = ApprovalMessages::load(profile)?;
            let workiq = WorkIq::of(profile, None);
            let listed: Vec<Listed> = repos
                .iter()
                .map(|repo| Listed::of(saved.of(repo), connections, &workiq))
                .collect();
            let (last, unread) = Last::read(profile);
            notes.extend(unread);
            let shown = |listed: &Listed| {
                let mut shown = listed.to_json();
                shown["messages"] = last.to_json(&listed.settings.repo).into();
                shown
            };
            let said = |listed: &Listed| listed.describe() + &last.describe(&listed.settings.repo);
            let text = match args.json {
                true => args.as_json(listed.iter().map(shown).collect(), &missing)?,
                false => listed.iter().map(said).collect(),
            };
            let ok = !listed.iter().any(Listed::stopped);
            return Ok(Answer { text, notes, ok });
        }
        Action::Test(change) => {
            let report = messages::send_test(profile, connections, &repos[0], change).await?;
            let text = match args.json {
                true => serde_json::to_string_pretty(&report)?,
                false => report.line.clone(),
            };
            let ok = report.sent();
            return Ok(Answer { text, notes, ok });
        }
        Action::On(change) => (change, true),
        Action::Change(change) => (change, false),
    };
    let prepared = messages::prepare(profile, connections, &repos, &change).await?;
    let asks = always || prepared.reaches_more();
    let effects = match asks {
        true => prepared.effects(profile)?,
        false => Vec::new(),
    };
    if asks && !ask(&format!("{}\n", effects.join("\n")))? {
        bail!("nothing was changed");
    }
    let changed = prepared.save(profile, connections, &Origin::cli(), &effects)?;
    let listed: Vec<Listed> = changed
        .iter()
        .map(|changed| changed.listed(profile, connections))
        .collect();
    let text = if args.json {
        let shown = changed
            .iter()
            .map(|changed| changed.to_json(profile, connections))
            .collect();
        args.as_json(shown, &missing)?
    } else {
        let mut text: String = listed.iter().map(Listed::describe).collect();
        // The question said these already.
        if !asks {
            text += &to_know(&changed);
        }
        text
    };
    let ok = !listed.iter().any(Listed::stopped);
    Ok(Answer { text, notes, ok })
}

/// What the owner should know of the channels in `changed`, each once.
fn to_know(changed: &[Changed]) -> String {
    let warnings = changed.iter().flat_map(|changed| &changed.warnings);
    let unknown = changed.iter().find_map(|changed| changed.unknown);
    let mut lines: Vec<String> = Vec::new();
    for line in warnings
        .map(|warning| format!("Warning: {warning}\n"))
        .chain(unknown.map(|unknown| format!("{unknown}\n")))
    {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines.concat()
}

impl NotifyArgs {
    /// The JSON of the repositories `shown`: the one `--repo` names as the web UI's API gives
    /// it, a project's in a list with those that are `missing`.
    fn as_json(&self, mut shown: Vec<Value>, missing: &[String]) -> Result<String> {
        let json = match &self.project {
            Some(project) => json!({ "project": project, "repos": shown, "missing": missing }),
            None => shown.remove(0),
        };
        Ok(serde_json::to_string_pretty(&json)?)
    }
}

/// The repositories the command is for.
struct Chosen {
    repos: Vec<RepoRef>,
    /// The project's repositories that aren't connected and have no settings.
    missing: Vec<String>,
}

impl Chosen {
    /// Those `args` name that `connections` or the settings of `profile` know: `--repo` also by
    /// the folder of `profile` linked to it. Turning on or setting a project's needs them all.
    fn of(args: &NotifyArgs, profile: &Profile, connections: &Connections) -> Result<Self> {
        let saved = ApprovalMessages::load(profile)?;
        let Some(project) = &args.project else {
            let text = args
                .repo
                .as_deref()
                .context("name a repository with --repo")?;
            let repo = match RepoStore::load(&profile.repos_path())?.get(text) {
                Ok(linked) => RepoRef {
                    host: linked.host.to_ascii_lowercase(),
                    slug: linked.slug.clone(),
                },
                Err(_) => saved.find(connections, text)?,
            };
            return Ok(Self {
                repos: vec![repo],
                missing: Vec::new(),
            });
        };
        let projects = ProjectStore::load(&profile.projects_path())?;
        let mut chosen = Self {
            repos: Vec::new(),
            missing: Vec::new(),
        };
        let mut why = Vec::new();
        for text in &projects.find(project)?.repos {
            match saved.find(connections, text) {
                Ok(repo) if chosen.repos.contains(&repo) => {}
                Ok(repo) => chosen.repos.push(repo),
                Err(e) if saved.matching(connections, text).is_empty() => {
                    chosen.missing.push(text.clone());
                    why.push(format!("{e:#}"));
                }
                Err(e) => return Err(e.context(format!("project {project}"))),
            }
        }
        let needs_all = matches!(args.setting, Some(NotifySetting::On | NotifySetting::Set));
        if chosen.repos.is_empty() || (needs_all && !chosen.missing.is_empty()) {
            bail!("project {project}: {}", why.join("; "));
        }
        Ok(chosen)
    }

    /// Whether no folder that `connections` knows is connected to one of them.
    fn unplaced(&self, connections: &Connections) -> bool {
        let nowhere =
            |repo: &RepoRef| matches!(connections.place(repo), Place::NotConnected { .. });
        !self.missing.is_empty() || self.repos.iter().any(nowhere)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use proofkin::approval_messages::settings::Folder;
    use proofkin::profile::{WorkIqAccount, WorkIqConnection};
    use proofkin::project::Project;

    use super::*;

    fn args(given: &[&str]) -> std::result::Result<NotifyArgs, clap::Error> {
        let given = [
            &["proofkin", "repo", "notify"],
            given,
            &["--profile", "ada"],
        ]
        .concat();
        match Cli::try_parse_from(given)?.command {
            Some(Command::Repo(RepoCommand::Notify(args))) => Ok(*args),
            _ => panic!("another command"),
        }
    }

    fn folders(repos: &[(&str, &str)]) -> Connections {
        let folder = |(host, slug): &(&str, &str)| Folder {
            repo: RepoRef {
                host: (*host).to_owned(),
                slug: (*slug).to_owned(),
            },
            agent: "ada".into(),
            pull_requests: true,
        };
        Connections {
            folders: repos.iter().map(folder).collect(),
            offline: Vec::new(),
        }
    }

    /// Ada's profile in `dir`, signed in to the fake Work IQ of tests/workiq_cli.rs.
    fn signed_in(dir: &Path) -> Profile {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/workiq_cli_mcp.py"
        );
        let shown = dir.display();
        let program = if cfg!(windows) {
            let path = dir.join("workiq.cmd");
            let text = format!("@python \"{script}\" \"{shown}\" owner %*\r\n");
            std::fs::write(&path, text).unwrap();
            path
        } else {
            let path = dir.join("workiq");
            let text = format!("#!/bin/sh\nexec python3 '{script}' '{shown}' owner \"$@\"\n");
            std::fs::write(&path, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        };
        let mut profile = Profile::open_in(&dir.join("profiles"), "ada").unwrap();
        profile.config.workiq = Some(WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: Some("ada@contoso.example".into()),
                program: Some(program),
            },
            upn: "ada@contoso.example".into(),
            display_name: "Ada Example".into(),
            tenant_id: "tenant".into(),
            added: 0,
        });
        profile.save().unwrap();
        profile
    }

    /// Runs the command with `given`, answering `yes` to its question, and gives what it asked.
    async fn run(
        profile: &Profile,
        connections: &Connections,
        given: &[&str],
        yes: bool,
    ) -> (Result<Answer>, Option<String>) {
        let args = args(given).unwrap();
        let mut asked = None;
        let mut ask = |question: &str| {
            assert!(asked.is_none(), "it asked twice");
            asked = Some(question.to_owned());
            Ok(yes)
        };
        let answer = async {
            let action = args.action()?;
            let chosen = Chosen::of(&args, profile, connections)?;
            notify(&args, action, profile, connections, chosen, &mut ask).await
        }
        .await;
        (answer, asked)
    }

    fn saved(profile: &Profile) -> Option<String> {
        std::fs::read_to_string(ApprovalMessages::path(profile)).ok()
    }

    fn error(answer: Result<Answer>) -> String {
        format!("{:#}", answer.err().expect("it was refused"))
    }

    #[test]
    fn repo_notify_takes_each_value_only_where_it_belongs() {
        let action = |given: &[&str]| args(given).unwrap().action();
        let repo = ["--repo", "acme/web"];
        let with = |given: &[&'static str]| [given, &repo].concat();
        assert_eq!(action(&repo).unwrap(), Action::Show);
        let set = action(&with(&["set", "--mention-channel", "off"])).unwrap();
        let expected = Change {
            mention_channel: Some(Some(false)),
            ..Change::default()
        };
        assert_eq!(set, Action::Change(expected));
        let reset = action(&with(&["reset", "mention-channel"])).unwrap();
        let expected = Change::reset(Setting::MentionChannel);
        assert_eq!(reset, Action::Change(expected));
        for (given, why) in [
            (vec!["set"], "say what to set"),
            (vec!["off", "on"], "only reset takes"),
            (vec!["off", "--channel", "A/B"], "go with on, set or test"),
            (vec!["--channel", "A/B"], "go with on, set or test"),
        ] {
            let error = action(&with(&given)).unwrap_err().to_string();
            assert!(error.contains(why), "{given:?}: {error}");
        }
        let test = action(&["test", "--project", "shop"]).unwrap_err();
        assert!(test.to_string().contains("one repository"), "{test}");
        for wrong in [
            &["on"][..],
            &["on", "--repo", "acme/web", "--project", "shop"],
            &["reset", "--repo", "acme/web"],
        ] {
            assert!(args(wrong).is_err(), "{wrong:?}");
        }
    }

    /// #4783: `ask` takes the links of pull requests and no setting, and the settings none of
    /// its values, so that `--send` is never taken for a change of them.
    #[test]
    fn repo_notify_ask_takes_links_and_send_and_no_setting() {
        let link = "https://github.com/acme/web/pull/7";
        let asked = args(&["ask", link, link, "--send", "--json"]).unwrap();
        let Some(NotifyCommand::Ask(asked)) = asked.command else {
            panic!("it isn't ask");
        };
        assert_eq!(asked.links, [link, link]);
        assert!(asked.send && asked.json);
        assert_eq!(asked.profile.name, "ada");
        let shown = args(&["ask", link]).unwrap();
        assert!(matches!(shown.command, Some(NotifyCommand::Ask(shown)) if !shown.send));
        for wrong in [
            &["ask"][..],
            &["ask", "--send"],
            &["ask", link, "--repo", "acme/web"],
            &["ask", link, "--channel", "A/B"],
            &["--repo", "acme/web", "--send"],
            &["on", "--repo", "acme/web", "--send"],
        ] {
            assert!(args(wrong).is_err(), "{wrong:?}");
        }
        let bare = ["proofkin", "repo", "notify", "--repo", "acme/web"];
        assert!(Cli::try_parse_from(bare).is_err(), "it needs a --profile");
    }

    /// #4783: on says what is sent, where and as whom, and saves only after a yes. While
    /// messages are on, set asks the same before they go to another channel or mention the
    /// whole one, and asks nothing for a change that reaches no one new.
    #[tokio::test]
    async fn messages_reach_more_people_only_once_the_owner_said_yes_to_whom_and_as_whom() {
        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        let web = folders(&[("github.com", "acme/web")]);
        let on = [
            "on",
            "--repo",
            "acme/web",
            "--channel",
            "payments/general",
            "--json",
        ];
        let (declined, asked) = run(&profile, &web, &on, false).await;
        assert_eq!(error(declined), "nothing was changed");
        assert_eq!(saved(&profile), None);
        let asked = asked.unwrap();
        for part in [
            "Pull requests in github.com/acme/web will post in Payments/General as Ada Example \
             (ada@contoso.example), without asking you about each.\n",
            "Each message asks a pull request's code owners for their approval",
            "isn't known until a message is posted",
        ] {
            assert!(asked.contains(part), "{part}: {asked}");
        }
        // How to find out is a command that Proofkin takes as it is printed.
        let check = asked.split('`').nth(1).unwrap();
        assert!(check.contains("check-writes"), "{asked}");
        let taken = Cli::try_parse_from(check.split(' '));
        assert!(taken.is_ok(), "{check}: {:?}", taken.err());

        let (accepted, _) = run(&profile, &web, &on, true).await;
        let accepted = accepted.unwrap();
        assert!(accepted.ok, "{}", accepted.text);
        let json: Value = serde_json::from_str(&accepted.text).unwrap();
        assert_eq!((&json["on"], &json["sends"]), (&json!(true), &json!(true)));
        assert_eq!(json["channel"]["channel_id"], "19:paygeneral@thread.tacv2");

        let set = |given: &[&'static str]| [&["set", "--repo", "acme/web"], given].concat();
        let before = saved(&profile);
        for (given, part) in [
            (
                set(&["--channel", "Payments/Releases"]),
                "Warning: Payments/Releases: people outside your organization can read",
            ),
            (
                set(&["--mention-channel", "on"]),
                "without asking you about each. Each message mentions the whole channel",
            ),
        ] {
            let (declined, asked) = run(&profile, &web, &given, false).await;
            assert_eq!(error(declined), "nothing was changed", "{given:?}");
            let asked = asked.unwrap();
            assert!(asked.contains(part), "{part}: {asked}");
            assert_eq!(saved(&profile), before, "{given:?}");
        }
        for given in [
            set(&["--channel", "Payments/General"]),
            set(&["--mention-channel", "off"]),
            vec!["off", "--repo", "acme/web"],
        ] {
            let (answer, asked) = run(&profile, &web, &given, false).await;
            assert!(answer.unwrap().ok, "{given:?}");
            assert_eq!(asked, None, "{given:?}");
        }
        assert!(!dir.path().join("writes.jsonl").exists());
    }

    /// #4783: without an action, the command shows the repository's last messages, newest first,
    /// with their pull requests and how each ended, and none of another repository's.
    #[tokio::test]
    async fn repo_notify_shows_the_last_messages_of_the_repository_and_how_each_ended() {
        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        let web = folders(&[("github.com", "acme/web")]);
        let sending = |id: &str, slug: &str, at_ms: i64, number: u64| {
            json!({
                "event": "sending", "id": id, "at_ms": at_ms, "to": "Payments/General",
                "repo": { "host": "github.com", "slug": slug },
                "pulls": [{ "number": number, "head": "a", "people": ["alice"],
                    "url": format!("https://github.com/{slug}/pull/{number}") }],
            })
        };
        let ended = json!({ "event": "ended", "id": "one", "outcome": {
            "result": "sent", "link": "https://teams.microsoft.com/l/message/1" } });
        let log = [
            sending("one", "acme/web", 1_750_000_000_000, 7),
            ended,
            sending("two", "acme/web", 1_750_020_000_000, 8),
            sending("three", "acme/api", 1_750_030_000_000, 9),
        ]
        .map(|line| format!("{line}\n"))
        .concat();
        let path = profile.dir.join(proofkin::approval_messages::outbox::FILE);
        std::fs::write(path, log).unwrap();

        let (shown, _) = run(&profile, &web, &["--repo", "acme/web"], true).await;
        let text = shown.unwrap().text;
        let last = text.split("last messages:").nth(1).expect(&text);
        let lines: Vec<&str> = last.trim().lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].contains("#8: May have been sent"), "{text}");
        assert!(
            lines[1].ends_with("#7: Sent: asked alice for approval in Payments/General."),
            "{text}"
        );

        let (shown, _) = run(&profile, &web, &["--repo", "acme/web", "--json"], true).await;
        let json: Value = serde_json::from_str(&shown.unwrap().text).unwrap();
        let messages = &json["messages"];
        assert_eq!(messages[1]["state"], "sent", "{json}");
        assert_eq!(messages[1]["pulls"][0]["number"], 7, "{json}");
        assert_eq!(messages[0]["state"], "may-have-been-sent", "{json}");
        assert!(messages[2].is_null(), "{json}");
        assert!(!dir.path().join("log.txt").exists(), "Work IQ was started");
    }

    /// #4783: set changes only the values it is given and reset one, keeping the others, and
    /// both print the repository as the web UI's API lists it. The channel stays while messages
    /// need it.
    #[tokio::test]
    async fn set_changes_only_what_it_is_given_and_reset_one_value_in_the_apis_words() {
        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        let web = folders(&[("github.com", "acme/web")]);
        // As `GET /api/approval-messages` lists the repository.
        let listed = || {
            let saved = ApprovalMessages::load(&profile).unwrap();
            let workiq = WorkIq::of(&profile, None);
            saved.listed(&web, &workiq)[0].to_json()
        };
        let changed = async |given: &[&str]| {
            let given = [given, &["--repo", "acme/web", "--json"]].concat();
            let (answer, asked) = run(&profile, &web, &given, false).await;
            assert_eq!(asked, None, "{given:?}");
            let mut json: Value = serde_json::from_str(&answer.unwrap().text).unwrap();
            let shown = json.as_object_mut().unwrap();
            assert_eq!(shown.remove("warnings"), Some(json!([])), "{given:?}");
            assert!(shown.remove("unknown").is_some(), "{given:?}");
            assert_eq!(json, listed(), "{given:?}");
            let source = |name: &str| json["origins"][name]["source"].as_str().unwrap().to_owned();
            [source("on"), source("channel"), source("mention_channel")]
        };
        let channel = ["set", "--channel", "Payments/General"];
        assert_eq!(changed(&channel).await, ["default", "set", "default"]);
        let mention = ["set", "--mention-channel", "on"];
        assert_eq!(changed(&mention).await, ["default", "set", "set"]);
        assert_eq!(listed()["channel_shown"], "Payments/General");

        let on = ["on", "--repo", "acme/web"];
        assert!(run(&profile, &web, &on, true).await.0.unwrap().ok);
        let reset = ["reset", "mention-channel"];
        assert_eq!(changed(&reset).await, ["set", "set", "default"]);
        let before = saved(&profile);
        let reset = ["reset", "channel", "--repo", "acme/web"];
        let refused = error(run(&profile, &web, &reset, false).await.0);
        assert!(
            refused.contains("need a Teams channel while they are on"),
            "{refused}"
        );
        assert_eq!(saved(&profile), before);
        assert_eq!(
            changed(&["reset", "on"]).await,
            ["default", "set", "default"]
        );
        assert_eq!(changed(&["reset", "channel"]).await, ["default"; 3]);
    }

    /// #4783: once a policy refused the check of a channel, the command shows that messages in
    /// it are stopped and exits with 1, for that account and that channel alone, until a check
    /// posts there. A check without a clear answer changes neither.
    #[tokio::test]
    async fn a_refused_channel_check_makes_the_command_exit_with_1_until_one_posts() {
        use proofkin::workiq::channel_refusals;
        use proofkin::workiq::context::client_for_profile;
        use proofkin::workiq::write_check::ChannelCheck;

        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        let repos = folders(&[("github.com", "acme/web"), ("github.com", "acme/api")]);
        for (repo, channel) in [
            ("acme/web", "Payments/Releases"),
            ("acme/api", "Payments/General"),
        ] {
            let on = ["on", "--repo", repo, "--channel", channel];
            assert!(run(&profile, &repos, &on, true).await.0.unwrap().ok);
        }
        // The fake Work IQ answers as the file named `answer` in its folder says, else it posts.
        let check = async |answer: Option<&str>| {
            let (holder, account) = profile.workiq_account().unwrap();
            let client = client_for_profile(&profile).unwrap();
            let check = ChannelCheck::prepare(&client, "Payments/Releases", &account.upn)
                .await
                .unwrap();
            let marker = answer.map(|name| dir.path().join(name));
            if let Some(marker) = &marker {
                std::fs::write(marker, "").unwrap();
            }
            let report = check.post(&client).await;
            if let Some(marker) = &marker {
                std::fs::remove_file(marker).unwrap();
            }
            assert_eq!(report.posted(), answer.is_none(), "{}", report.describe());
            channel_refusals::keep(&holder, &account, &report).unwrap();
        };
        let ok = async |profile: &Profile, repo: &str| {
            let (shown, _) = run(profile, &repos, &["--repo", repo], false).await;
            let shown = shown.unwrap();
            let refused = shown.text.contains("Work IQ refused the last message");
            assert_eq!(refused, !shown.ok, "{}", shown.text);
            shown.ok
        };

        check(Some("no-answer")).await;
        assert!(ok(&profile, "acme/web").await);
        check(Some("refuse")).await;
        check(Some("no-answer")).await;
        assert!(!ok(&profile, "acme/web").await);
        assert!(ok(&profile, "acme/api").await);
        let mut other = profile.clone();
        other.config.workiq.as_mut().unwrap().upn = "bob@contoso.example".into();
        assert!(ok(&other, "acme/web").await);
        // The question says the refusal, not that a message would tell.
        let on = ["on", "--repo", "acme/web", "--channel", "Payments/Releases"];
        let question = run(&profile, &repos, &on, false).await.1.unwrap();
        let refusal = "Nothing is sent there now: Work IQ refused the last message in this channel";
        assert!(question.contains(refusal), "{question}");
        let why = "Blocked by the tenant's Work IQ MCP policy";
        assert!(question.contains(why), "{question}");
        assert!(!question.contains("isn't known until"), "{question}");

        check(None).await;
        assert!(ok(&profile, "acme/web").await);
        let question = run(&profile, &repos, &on, false).await.1.unwrap();
        assert!(question.contains("isn't known until"), "{question}");
        assert!(!question.contains("Nothing is sent there"), "{question}");
    }

    /// #4783: a line of the log of sent messages that can't be read hides those, and says so,
    /// but not the settings, also as JSON.
    #[tokio::test]
    async fn an_unreadable_log_of_sent_messages_still_shows_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        let web = folders(&[("github.com", "acme/web")]);
        let set = ["set", "--repo", "acme/web", "--channel", "Payments/General"];
        assert!(run(&profile, &web, &set, true).await.0.unwrap().ok);
        let path = profile.dir.join(proofkin::approval_messages::outbox::FILE);
        std::fs::write(path, "{\"event\": \"from a newer release\"}\n{}\n").unwrap();

        for json in [false, true] {
            let given = ["--repo", "acme/web", "--json"];
            let given = &given[..if json { 3 } else { 2 }];
            let shown = run(&profile, &web, given, true).await.0.unwrap();
            assert!(shown.ok);
            assert!(shown.text.contains("Payments/General"), "{}", shown.text);
            assert!(!shown.text.contains("last messages:"), "{}", shown.text);
            assert_eq!(shown.notes.len(), 1, "{:?}", shown.notes);
            let note = &shown.notes[0];
            assert!(
                note.contains("the messages sent to code owners can't be read: line 1 of"),
                "{note}"
            );
        }
    }

    /// #4783: a project's repositories are turned on with one question, all or none. One that
    /// isn't connected stops that by name, and off leaves it out and says so.
    #[tokio::test]
    async fn a_projects_repositories_get_messages_all_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        let repos = ["acme/web".to_owned(), "acme/api".to_owned()];
        ProjectStore::update(&profile.projects_path(), |store| {
            store.projects = vec![Project::new("shop", &repos, &[], None)?];
            Ok(())
        })
        .unwrap();
        let on = |channel| ["on", "--project", "shop", "--channel", channel];
        let web = ("github.com", "acme/web");
        let (alone, both) = (folders(&[web]), folders(&[web, ("github.com", "acme/api")]));

        let (refused, asked) = run(&profile, &alone, &on("Payments/General"), true).await;
        let refused = error(refused);
        assert!(
            refused.starts_with("project shop: “acme/api”: it isn't connected"),
            "{refused}"
        );
        assert_eq!(asked, None);
        let (refused, _) = run(&profile, &both, &on("Platform/Leads"), true).await;
        let refused = error(refused);
        assert!(refused.contains("you aren't a member of it"), "{refused}");
        let hosts = folders(&[
            web,
            ("corp.ghe.com", "acme/web"),
            ("github.com", "acme/api"),
        ]);
        let (refused, _) = run(&profile, &hosts, &on("Payments/General"), true).await;
        let refused = error(refused);
        assert!(
            refused.contains("as corp.ghe.com/acme/web or github.com/acme/web"),
            "{refused}"
        );
        assert_eq!(saved(&profile), None);

        let (on, asked) = run(&profile, &both, &on("Payments/General"), true).await;
        let on = on.unwrap();
        assert!(on.ok, "{}", on.text);
        assert_eq!(on.text.matches("On, in Payments/General").count(), 2);
        let asked = asked.unwrap();
        for repo in ["web", "api"] {
            let line = format!("Pull requests in github.com/acme/{repo} will post in Payments/");
            assert!(asked.contains(&line), "{asked}");
        }

        let other = tempfile::tempdir().unwrap();
        let fresh = Profile::open_in(other.path(), "ada").unwrap();
        std::fs::create_dir_all(&fresh.dir).unwrap();
        std::fs::copy(profile.projects_path(), fresh.projects_path()).unwrap();
        let off = ["off", "--project", "shop", "--json"];
        let (off, _) = run(&fresh, &alone, &off, false).await;
        let off = off.unwrap();
        let json: Value = serde_json::from_str(&off.text).unwrap();
        assert_eq!(json["repos"].as_array().unwrap().len(), 1, "{json}");
        assert_eq!(json["missing"], json!(["acme/api"]));
        assert!(off.notes[0].starts_with("acme/api is left out"));
    }
}
