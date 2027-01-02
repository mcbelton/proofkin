//! `proofkin repo notify`: a repository's messages in Teams and by mail that ask its code owners
//! for their approval (#4783). The rules and their words are [`proofkin::approval_messages`]'s,
//! as in the web UI's API: here are only the command's arguments, whom it takes them from, and
//! the question before messages are on, one is sent or a code owner is confirmed.

use anyhow::ensure;
use proofkin::approval_messages::desk::Last;
use proofkin::approval_messages::people;
use proofkin::approval_messages::settings::{
    ApprovalMessages, Change, Connections, Listed, Place, Setting, WorkIq, owners_only,
};
use proofkin::approval_messages::{self as messages, Changed, command};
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
    /// With on, set or test: whether messages also go by mail to the people who can approve and
    /// whose address you confirmed (proofkin repo notify people).
    #[arg(long, value_enum)]
    mail: Option<Switch>,
    /// With on, set or test: off, or after how many working hours without the approval one
    /// reminder follows a message: 1h to 40h.
    #[arg(long, value_name = "HOURS")]
    remind: Option<String>,
    /// With on, set or test: the working hours --remind counts: days, hours and, for another
    /// than this machine's, a time zone, such as "mon-fri 09:00-17:00 Europe/Berlin".
    #[arg(long, value_name = "DAYS FROM-TO [ZONE]")]
    working_hours: Option<String>,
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
and the exact text, and where mail is on for the repository, the mail and who gets it. One that
isn't ready is left out. The channel is the one in the repository's settings; its automatic
messages can stay off. The pull requests are only read.

With --send it shows the same, asks you in the terminal and, once you type yes, sends exactly
that, once. When anything in it changed meanwhile, it sends nothing and shows the message as it
is now. When only one of the post and the mail failed, asking again sends only that one. Only you
can send: never a model's step, a peer, an MCP tool or a digital worker.

While the profile runs with --ui, that agent does it: it knows its peers' repositories too.
--json prints what the web UI's API answers; with --send, the question stays on stderr. Exits
with 1 when none of the pull requests is ready, or the message wasn't sent or may not have been.

examples:
  proofkin repo notify ask https://github.com/acme/shop/pull/7 --profile alice
  proofkin repo notify ask https://github.com/acme/shop/pull/7 --send --profile alice")]
    Ask(AskArgs),
    /// Say who a code owner is, so that messages in Teams mention them and can go to them by mail.
    #[command(
        disable_help_subcommand = true,
        after_help = "\
People are kept once for the profile, for all its repositories, by their login on a host. Anyone
else is a plain name in the messages. An address must be a member's in the organization of your
Work IQ account; set looks it up there, shows whom it found and saves it once you type yes.
Without --mail, messages name them but don't mention them, and none go to them by mail. remove
deletes their address, also from the settings history. Only you can see, set and remove people:
never a model's step, a peer, an MCP tool or a digital worker.

examples:
  proofkin repo notify people list --repo acme/shop --profile alice
  proofkin repo notify people set ana-silva --name \"Ana Silva\" --mail ana@example.com --profile alice
  proofkin repo notify people remove ana-silva --profile alice"
    )]
    People {
        #[command(subcommand)]
        command: PeopleCommand,
    },
}

#[derive(Subcommand)]
enum PeopleCommand {
    /// Show the people you confirmed, and with --repo, how far its code owners are.
    List {
        /// Also how many people in this repository's CODEOWNERS are confirmed, and which have
        /// no address. Named as for proofkin repo notify.
        #[arg(long)]
        repo: Option<String>,
        /// Print it as JSON, in the web UI's words.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Save who a login is, once you said yes, in place of who it was.
    Set {
        /// Their login (on Azure Repos, their sign-in address).
        login: String,
        /// The host their login is on.
        #[arg(long, default_value = "github.com")]
        host: String,
        /// Their name, as messages show it.
        #[arg(long)]
        name: String,
        /// Their address in your organization.
        #[arg(long, value_name = "ADDRESS")]
        mail: Option<String>,
        /// Print it as JSON, in the web UI's words.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a person and delete their address, also from the settings history.
    Remove {
        /// Their login.
        login: String,
        /// The host their login is on.
        #[arg(long, default_value = "github.com")]
        host: String,
        /// Print it as JSON, in the web UI's words.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

impl PeopleCommand {
    fn profile(&self) -> &str {
        match self {
            Self::List { profile, .. }
            | Self::Set { profile, .. }
            | Self::Remove { profile, .. } => &profile.name,
        }
    }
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
    Mail,
    Remind,
    WorkingHours,
}

/// The values of [`NotifyValue`], for a refusal.
const VALUES: &str = "on, channel, mention-channel, mail, remind or working-hours";

impl From<NotifyValue> for Setting {
    fn from(value: NotifyValue) -> Self {
        match value {
            NotifyValue::On => Self::On,
            NotifyValue::Channel => Self::Channel,
            NotifyValue::MentionChannel => Self::MentionChannel,
            NotifyValue::Mail => Self::Mail,
            NotifyValue::Remind => Self::Remind,
            NotifyValue::WorkingHours => Self::WorkingHours,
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
        let switched = |to: Option<Switch>| to.map(|to| Some(to == Switch::On));
        let given = Change {
            on: None,
            channel: self
                .channel
                .as_deref()
                .map(|text| Some(messages::channel_of(text))),
            mention_channel: switched(self.mention_channel),
            mail: switched(self.mail),
            remind: self.remind.clone().map(Some),
            working_hours: self.working_hours.clone().map(Some),
        };
        let nothing_given = given == Change::default();
        let action = match (self.setting, self.value) {
            (Some(NotifySetting::Reset), Some(value)) => {
                Action::Change(Change::reset(value.into()))
            }
            (Some(NotifySetting::Reset), None) => {
                bail!("reset needs the value to reset: {VALUES}")
            }
            (_, Some(_)) => bail!("only reset takes {VALUES}"),
            (Some(NotifySetting::On), None) => {
                return Ok(Action::On(Change {
                    on: Some(Some(true)),
                    ..given
                }));
            }
            (Some(NotifySetting::Set), None) => {
                ensure!(
                    !nothing_given,
                    "say what to set: --channel, --mention-channel, --mail, --remind, \
                     --working-hours or several of them"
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
            "--channel, --mention-channel, --mail, --remind and --working-hours go with on, set \
             or test"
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
    match args.command.take() {
        Some(NotifyCommand::Ask(args)) => return run_ask(args).await,
        Some(NotifyCommand::People { command }) => return run_people(command).await,
        None => {}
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

/// `proofkin repo notify ask`: only `--send` is the owner's alone, as the rest sends nothing. Anyone
/// else sees the message and whom a mail names, not their addresses.
async fn run_ask(args: AskArgs) -> Result<()> {
    let profile = Profile::open(&args.profile.name)?;
    let owner = only_the_owner(&profile);
    let hide_addresses = owner.is_err();
    if args.send {
        owner?;
        at_a_terminal(CANT_SEND)?;
    }
    let mut agree = |shown: &str| ask(&format!("{shown}\nSend exactly this?"), CANT_SEND);
    let said = command::run(&profile, &args.links, args.send, hide_addresses, &mut agree).await?;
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

/// `proofkin repo notify people`: the owner's alone, as it shows addresses. `list` needs no
/// terminal.
async fn run_people(command: PeopleCommand) -> Result<()> {
    let profile = Profile::open(command.profile())?;
    only_the_owner(&profile)?;
    let mut connections = Connections::default();
    match &command {
        PeopleCommand::List { repo: None, .. } => {}
        PeopleCommand::List { .. } => {
            let running = proofkin::ui::approval_connections_in_running_ui(&profile).await?;
            connections = match running {
                Some(connections) => connections,
                None => Connections::of(&profile, &[])?,
            };
        }
        PeopleCommand::Set { .. } | PeopleCommand::Remove { .. } => {
            at_a_terminal(CANT_CHANGE_PEOPLE)?;
        }
    }
    let mut agree = |says: &str| ask(&format!("{says}\nIs that right?"), CANT_CHANGE_PEOPLE);
    let answer = people(&profile, &connections, command, &mut agree).await?;
    answer.give();
    Ok(())
}

/// Does `command`, asking with `ask` whether a person is who it found before it saves them.
async fn people(
    profile: &Profile,
    connections: &Connections,
    command: PeopleCommand,
    ask: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<Answer> {
    let (json, shown, text) = match command {
        PeopleCommand::List { repo, json, .. } => {
            let repo = match repo {
                Some(text) => {
                    let saved = ApprovalMessages::load(profile)?;
                    Some(repo_named(&text, &saved, profile, connections)?)
                }
                None => None,
            };
            let listing = people::list(profile, repo.as_ref()).await?;
            (json, json!(listing), listing.describe())
        }
        PeopleCommand::Set {
            login,
            host,
            name,
            mail,
            json,
            ..
        } => {
            let given = people::Given {
                host,
                login,
                name,
                address: mail,
            };
            let checked = people::check(profile, &given).await?;
            if !ask(&checked.says)? {
                bail!("nothing was changed");
            }
            let saved = people::save(profile, checked, &Origin::cli())?;
            (json, json!(saved), saved.describe())
        }
        PeopleCommand::Remove {
            login, host, json, ..
        } => {
            let removed = people::remove(profile, &host, &login, &Origin::cli())?;
            let text = format!(
                "removed {} on {}, and deleted their address",
                removed.login, removed.host
            );
            (json, people::removed_json(&removed), text)
        }
    };
    Ok(Answer {
        text: match json {
            true => serde_json::to_string_pretty(&shown)?,
            false => text,
        },
        notes: Vec::new(),
        ok: true,
    })
}

/// Refuses what changes the settings, shows addresses or sends a message or a test to anyone but the
/// owner: to
/// what a model runs, a peer's task and an MCP server of its among them, and to a digital worker.
fn only_the_owner(profile: &Profile) -> Result<()> {
    ensure!(
        !proofkin::profile::run_by_a_model(),
        "nothing was changed or sent: a model's step can't change messages to code owners, see or \
         change who those are, test them or send one; only you may: run it yourself, in a terminal"
    );
    owners_only(profile)
}

const CANT_CHANGE: &str = "nothing was changed: there is no terminal to ask you on, and only you \
                           may turn on or change messages to code owners: run it yourself, in a \
                           terminal, or use Settings in the web UI (off works without a terminal)";
const CANT_CHANGE_PEOPLE: &str = "nothing was changed: there is no terminal to ask you on, and \
                                  only you may say who a code owner is or remove them: run it \
                                  yourself, in a terminal";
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

/// The repository `text` names: a folder of `profile` linked to it, or one that `connections` or
/// the settings `saved` know.
fn repo_named(
    text: &str,
    saved: &ApprovalMessages,
    profile: &Profile,
    connections: &Connections,
) -> Result<RepoRef> {
    match RepoStore::load(&profile.repos_path())?.get(text) {
        Ok(linked) => Ok(RepoRef {
            host: linked.host.to_ascii_lowercase(),
            slug: linked.slug.clone(),
        }),
        Err(_) => saved.find(connections, text),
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
            return Ok(Self {
                repos: vec![repo_named(text, &saved, profile, connections)?],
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

    /// Runs `people` with `given`, answering `yes` to its question, and gives what it asked.
    async fn run_people(
        profile: &Profile,
        given: &[&str],
        yes: bool,
    ) -> (Result<Answer>, Option<String>) {
        let args = args(&[&["people"], given].concat()).unwrap();
        let Some(NotifyCommand::People { command }) = args.command else {
            panic!("it isn't people");
        };
        let mut asked = None;
        let mut ask = |question: &str| {
            asked = Some(question.to_owned());
            Ok(yes)
        };
        let answer = people(profile, &Connections::default(), command, &mut ask).await;
        (answer, asked)
    }

    async fn people_listed(profile: &Profile) -> Value {
        let (listed, _) = run_people(profile, &["list", "--json"], false).await;
        serde_json::from_str::<Value>(&listed.unwrap().text).unwrap()["people"].clone()
    }

    fn people_saved(profile: &Profile) -> Option<String> {
        std::fs::read_to_string(people::People::path(profile)).ok()
    }

    /// #4783: one login is another person on each host, each saved only once the owner said yes
    /// to whom the directory found.
    #[tokio::test]
    async fn the_same_login_on_two_hosts_is_two_people_each_confirmed_by_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        let ana = [
            "set",
            "sam",
            "--name",
            "Ana Silva",
            "--mail",
            "ana@contoso.example",
        ];
        let (declined, asked) = run_people(&profile, &ana, false).await;
        assert_eq!(error(declined), "nothing was changed");
        let asked = asked.unwrap();
        let says = "sam on github.com is Ana Silva, with the address ana@contoso.example: Ana \
                    Silva in your organization's directory.";
        assert!(asked.contains(says), "{asked}");
        assert_eq!(people_saved(&profile), None);

        let ben = [
            "set",
            "@Sam",
            "--host",
            "corp.ghe.com",
            "--name",
            "Ben Okafor",
        ];
        for given in [&ana[..], &ben] {
            run_people(&profile, given, true).await.0.unwrap();
        }
        let person = |host: &str, login: &str, name: &str, address: Option<&str>| {
            let why_not =
                address.map_or(json!("no address is confirmed for them"), |_| json!(null));
            json!({ "host": host, "login": login, "name": name, "address": address,
                "mentioned": address.is_some(), "why_not": why_not })
        };
        let address = Some("ana@contoso.example");
        assert_eq!(
            people_listed(&profile).await,
            json!([
                person("corp.ghe.com", "Sam", "Ben Okafor", None),
                person("github.com", "sam", "Ana Silva", address),
            ])
        );
    }

    /// #4783: an address the organization's directory has no member with is refused, a guest's
    /// too, and so is every address while the directory can't be asked. Nothing is asked of the
    /// owner then, and nothing saved.
    #[tokio::test]
    async fn an_address_outside_the_organization_is_refused_and_nothing_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = signed_in(dir.path());
        let set = |mail| ["set", "gil", "--name", "Gil Park", "--mail", mail];
        for (mail, why) in [
            ("gil@fabrikam.example", "isn't the address of a member"),
            ("nobody@contoso.example", "isn't the address of a member"),
            ("gil", "isn't an email address"),
        ] {
            let (refused, asked) = run_people(&profile, &set(mail), true).await;
            let refused = error(refused);
            assert!(refused.contains(why), "{mail}: {refused}");
            assert_eq!(asked, None, "{mail}");
        }
        profile.config.workiq = None;
        profile.save().unwrap();
        let signed_out = run_people(&profile, &set("ana@contoso.example"), true).await;
        assert!(signed_out.0.is_err() && signed_out.1.is_none());
        assert_eq!(people_saved(&profile), None);
    }

    /// #4783: removing a person deletes every address they had, also from the settings history,
    /// which still says that they were removed.
    #[tokio::test]
    async fn a_removed_persons_address_is_gone_also_from_the_settings_history() {
        let dir = tempfile::tempdir().unwrap();
        let profile = signed_in(dir.path());
        for mail in ["ben@contoso.example", "ana@contoso.example"] {
            let set = ["set", "sam", "--name", "Sam", "--mail", mail];
            run_people(&profile, &set, true).await.0.unwrap();
        }
        let history = || {
            let path = proofkin::settings_history::History::path(&profile.dir);
            std::fs::read_to_string(path).unwrap()
        };
        let both = ["ben@contoso.example", "ana@contoso.example"];
        assert!(both.iter().all(|mail| history().contains(mail)));

        let (removed, _) = run_people(&profile, &["remove", "SAM"], true).await;
        assert!(
            removed
                .unwrap()
                .text
                .starts_with("removed sam on github.com")
        );
        let (kept, history) = (people_saved(&profile).unwrap(), history());
        for text in [&kept, &history] {
            assert!(!text.contains("contoso.example"), "{text}");
        }
        assert!(history.contains("approval_people.github.com/sam"));
        assert_eq!(people_listed(&profile).await, json!([]));
        let again = error(run_people(&profile, &["remove", "sam"], true).await.0);
        assert!(again.contains("no one is confirmed for sam"), "{again}");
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
        let set = action(&with(&["set", "--mail", "on"])).unwrap();
        let expected = Change {
            mail: Some(Some(true)),
            ..Change::default()
        };
        assert_eq!(set, Action::Change(expected));
        let hours = "mon-thu 08:00-16:30 Europe/Berlin";
        let given = with(&["set", "--remind", "8h", "--working-hours", hours]);
        let expected = Change {
            remind: Some(Some("8h".into())),
            working_hours: Some(Some(hours.into())),
            ..Change::default()
        };
        assert_eq!(action(&given).unwrap(), Action::Change(expected));
        for (value, setting) in [
            ("mention-channel", Setting::MentionChannel),
            ("mail", Setting::Mail),
            ("remind", Setting::Remind),
            ("working-hours", Setting::WorkingHours),
        ] {
            let reset = action(&with(&["reset", value])).unwrap();
            assert_eq!(reset, Action::Change(Change::reset(setting)));
        }
        for (given, why) in [
            (vec!["set"], "say what to set"),
            (vec!["off", "on"], "only reset takes"),
            (vec!["off", "--channel", "A/B"], "go with on, set or test"),
            (vec!["off", "--remind", "8h"], "go with on, set or test"),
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
            (
                set(&["--mail", "on"]),
                "will send mail as Ada Example (ada@contoso.example), without asking you about \
                 each.",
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
            set(&["--mail", "off"]),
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
        changed(&["set", "--remind", "8h"]).await;
        changed(&["set", "--working-hours", "mon-thu 8:00-16:30"]).await;
        let set = listed();
        let reminder = (&set["remind"], &set["working_hours"]);
        assert_eq!(
            reminder,
            (&json!("8h"), &json!("mon-thu 08:00-16:30")),
            "{set}"
        );
        let before = saved(&profile);
        let wrong = ["set", "--remind", "41h", "--repo", "acme/web"];
        let refused = error(run(&profile, &web, &wrong, false).await.0);
        assert!(refused.contains("1h to 40h"), "{refused}");
        assert_eq!(saved(&profile), before);

        let on = ["on", "--repo", "acme/web"];
        assert!(run(&profile, &web, &on, true).await.0.unwrap().ok);
        let reset = ["reset", "mention-channel"];
        assert_eq!(changed(&reset).await, ["set", "set", "default"]);
        let before = saved(&profile);
        let reset = ["reset", "channel", "--repo", "acme/web"];
        let refused = error(run(&profile, &web, &reset, false).await.0);
        assert!(
            refused.contains("need a Teams channel or mail while they are on"),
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
