use super::*;
use proofkin::attachments::{self, Attachments, NewDocument};
use proofkin::settings_history::Origin;

#[derive(Subcommand)]
pub(super) enum StandinCommand {
    /// Print the stand-in's settings (the sensitivity labels its askers may get and the
    /// subjects it never answers included) and topics, whether you count as away, why and until
    /// when, and whether it would be active now and, if not, why.
    Show {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn the stand-in on: while you are away, it answers from its topics.
    On {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn the stand-in off; it stops at once.
    Off {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Say whether you are away: on, off, or auto (the default), which follows your Outlook
    /// automatic replies: the agent reads them when it starts and every 15 minutes while the
    /// stand-in is on.
    #[command(after_help = "\
examples:
  proofkin standin away on --profile alice
  proofkin standin away off --profile alice
  proofkin standin away auto --profile alice")]
    Away {
        #[arg(value_enum)]
        state: proofkin::standin::Away,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set your Teams status message while you are away, or stop (off by default). While you
    /// are away, the agent sets it to "Out until <date>. My AI stand-in answers what it can."
    /// ("Out." when the end isn't known), expiring at the end of your absence when that is
    /// known, but only when you have no status message of your own. When you are back, it
    /// clears the message if it is still its own; a message you set is never touched.
    #[command(after_help = "\
examples:
  proofkin standin status-message on --profile alice
  proofkin standin status-message off --profile alice")]
    StatusMessage {
        #[arg(value_enum)]
        state: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Post the stand-in's replies in your Teams chats, or not.
    #[command(subcommand)]
    Teams(StandinTeamsCommand),
    /// Set how the stand-in's replies are labeled. If the trimmed label doesn't end with
    /// "(AI)", " (AI)" is added. The default is "<your name>'s stand-in (AI)", with the name
    /// you gave yourself (proofkin profile set name), else the display name of your Work IQ
    /// account, or else the profile's name.
    #[command(after_help = r#"examples:
  proofkin standin label "Alice's helper" --profile alice         (replies say: Alice's helper (AI))
  proofkin standin label "Alice's AI assistant" --profile alice   (replies say: Alice's AI assistant (AI))
  proofkin standin label "Alice's stand-in (AI)" --profile alice  (kept as given)
  proofkin standin label "" --profile alice                       (back to the default)"#)]
    Label {
        /// The label; empty for the default.
        text: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set your away message: what each conversation hears once while you are away, in
    /// place of "<your name> is out[ until <date>]. I've saved your question for them.";
    /// later take-a-message replies there say "I've saved your question for <your name>.".
    /// One line of at most 300 characters, where {name} is your name and {until} the day your
    /// absence ends ("further notice" when that isn't known). Empty goes back to the default.
    /// The label stays on every reply.
    #[command(after_help = r#"examples:
  proofkin standin away-message "{name} is on parental leave until {until}. I've saved your question for them." --profile alice
  proofkin standin away-message "" --profile alice      (back to the default)"#)]
    AwayMessage {
        /// The away message; empty for the default.
        text: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Choose who the stand-in answers: everyone (the default), only the people you allow, or
    /// everyone but the people you deny. People are email addresses or Teams user IDs, kept
    /// as given; each change replaces the lists.
    #[command(after_help = "\
examples:
  proofkin standin audience everyone --profile alice
  proofkin standin audience --allow megan@contoso.com,sam@contoso.com --profile alice
  proofkin standin audience --deny someone@fabrikam.com --profile alice
Someone on the deny list is never answered.")]
    Audience {
        /// Answer everyone.
        #[arg(
            value_enum,
            required_unless_present_any = ["allow", "deny"],
            conflicts_with_all = ["allow", "deny"]
        )]
        everyone: Option<AudienceAll>,
        /// Answer only these people, separated by commas.
        #[arg(
            long,
            value_name = "PEOPLE",
            value_delimiter = ',',
            conflicts_with = "deny"
        )]
        allow: Option<Vec<String>>,
        /// Answer everyone but these people, separated by commas.
        #[arg(long, value_name = "PEOPLE", value_delimiter = ',')]
        deny: Option<Vec<String>>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set who the stand-in points askers to for urgent matters: a name, and maybe their
    /// Teams user (an email address or a Teams user ID). --clear removes the contact.
    #[command(after_help = "\
examples:
  proofkin standin escalation \"Megan Bowen\" --teams-user megan@contoso.com --profile alice
  proofkin standin escalation --clear --profile alice")]
    Escalation {
        /// Their name, as askers see it.
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        name: Option<String>,
        /// Their Teams user: an email address or a Teams user ID.
        #[arg(long, value_name = "ID", conflicts_with = "clear")]
        teams_user: Option<String>,
        /// Remove the escalation contact.
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change the stand-in's limits (a limit you leave out is kept). They can't be turned off.
    #[command(after_help = "\
examples:
  proofkin standin limits --per-asker-per-day 3 --profile alice
  proofkin standin limits --chat-cooldown 30m --profile alice
Without limits set, it replies to one asker at most 5 times a day, and in one chat at most
once every 10 minutes.")]
    Limits {
        /// Most replies to one asker a day: 1 to 50.
        #[arg(long, value_name = "N")]
        per_asker_per_day: Option<u32>,
        /// Least time between two replies in one chat: a number and a unit (s, m, h or d),
        /// from 1m to 1d.
        #[arg(long, value_name = "DURATION", value_parser = proofkin::standin::parse_cooldown)]
        chat_cooldown: Option<u64>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the bar a place's practice must meet before the stand-in goes live there (a setting
    /// you leave out is kept): the least number of its answers you graded, and the share of
    /// them that passed (graded good or with small edits).
    #[command(after_help = "\
examples:
  proofkin standin go-live --least-graded 20 --profile alice
  proofkin standin go-live --share-passed 90 --profile alice
Without them set, a place goes live once at least 10 of its answers are graded, 80% of them
passed; going live also needs Teams replies on. When a topic changes, the eval cases of each
place that uses it run again, and a live place whose cases pass under the share goes back to
practice (proofkin standin place evals shows the runs).")]
    GoLive {
        /// The least number of graded answers: 1 to 1000.
        #[arg(long, value_name = "N")]
        least_graded: Option<u32>,
        /// The least share of them that passed, in percent: 1 to 100.
        #[arg(long, value_name = "PERCENT")]
        share_passed: Option<u8>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the sensitivity labels of the Microsoft 365 content the stand-in's askers may get,
    /// widening or narrowing them; General and Public by default. A topic's knowledge may only
    /// hold Microsoft 365 content with these labels.
    #[command(after_help = r#"examples:
  proofkin standin labels General,Public,Confidential --profile alice
  proofkin standin labels "General,Public,Highly Confidential" --profile alice
  proofkin standin labels General,Public --profile alice           (the default ones)
unlabeled allows content Work IQ says has no label. Content without label information is never
allowed, and the limit can't be turned off. Narrowing the labels keeps the topics: one whose
knowledge holds content with other labels only takes messages until you widen them again or
give it other knowledge (proofkin standin topic list says which)."#)]
    Labels {
        /// The sensitivity label names, separated by commas.
        #[arg(value_name = "LABELS", value_delimiter = ',', required = true)]
        labels: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the model that routes questions to a topic and answers them: a model's name, or
    /// default for the profile's default model (the default), on the first provider the
    /// profile is signed in to (Copilot, Claude, then Codex).
    #[command(after_help = r#"examples:
  proofkin standin model claude-sonnet-4.5 --profile alice
  proofkin standin model default --profile alice      (back to the profile's default model)
The profile must allow the model (proofkin models list). Only the question, and for the answer
the knowledge and the MCP tools of the topic it is routed to, reach the model."#)]
    Model {
        /// A model's name (see proofkin models list), or default.
        model: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the stand-in agent: a factory agent made from the stand-in template, whose active
    /// release's instructions and model the stand-in answers by, or default for the built-in
    /// instructions (the template's) on the stand-in's model. The release must be the
    /// agent's active one and keep every eval case of the template, attacks included, so it
    /// passed the stand-in's evals; Teams replies will need one.
    #[command(after_help = r#"examples:
  proofkin factory new standin --template stand-in --profile alice
  proofkin factory evaluate standin --yes --profile alice
  proofkin factory release standin --evaluation EVALUATION --profile alice
  proofkin standin agent standin --profile alice
  proofkin standin agent default --profile alice   (back to the built-in instructions)
A new active release of the agent is used once it is active; a rollback too. While the agent
has no release the stand-in can use (it is retired, or its active release doesn't verify), it
takes a message instead of answering, saying why; proofkin standin show says which release it
uses."#)]
    Agent {
        /// A factory agent's name (see proofkin factory list), or default.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Try a question on the stand-in, as if it were on and you away: the answer rules judge
    /// it, then, when no rule stops it, the model routes it to a topic and answers from that
    /// topic's knowledge only, or takes a message. Print the decision (skip, take-message or
    /// answer), the rule that made it, the reasons, the topic, the answer and its sources, its
    /// confidence score with how each signal counted and the thresholds that applied (each the
    /// topic's or the default), a draft it would hold for you, and the reply the asker would
    /// get. It keeps nothing and counts toward no reply limit.
    #[command(after_help = r#"examples:
  proofkin standin ask --as "Adele Vance <adele@contoso.com>" \
      "When does the payments release ship?" --file notes.md --profile alice
  proofkin standin ask --as adele@contoso.com "Who handles HR matters?" --json --profile alice
Repeat --file, --m365 and --link to attach up to 5 documents (local and Microsoft 365
combined) and 5 links. Only routing and answering see them, as data, not instructions.
The stand-in's Work IQ budget and sensitivity labels apply to Microsoft 365 files.

The asker is "Name <email>", or an email address alone. An asker outside your organization (the
domain of your Work IQ account's address) gets the take-a-message reply, and so does every
asker while that isn't known. The model is the profile's default unless proofkin standin model
sets one, or a stand-in agent's release's (proofkin standin agent). An answer the topic's
knowledge doesn't cover or without sources, a model that fails or takes longer than 3 minutes,
and a profile signed in to no provider take a message instead, saying why."#)]
    Ask {
        /// Who asks: "Name <email>", or an email address alone.
        #[arg(long = "as", value_name = "ASKER", value_parser = proofkin::standin::parse_asker)]
        asker: proofkin::standin::Asker,
        /// The question.
        question: String,
        /// Attach a PDF, Word (.docx), Markdown (.md) or text (.txt, .plan) file up to 10 MB.
        #[arg(long, value_name = "PATH")]
        file: Vec<PathBuf>,
        /// Attach a Word or PDF file from SharePoint or OneDrive through Work IQ.
        #[arg(long, value_name = "URL")]
        m365: Vec<String>,
        /// Attach an issue, pull request or file from a GitHub repository this profile links.
        #[arg(long, value_name = "URL")]
        link: Vec<String>,
        /// Print the decision as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        bridge: BridgeArg,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the questions waiting for you, oldest first: those the stand-in took a message for
    /// that you haven't marked done, for at most 90 days. queue done <ID> marks one done, so it
    /// leaves the queue; it stays in the log. Each says where sending your answer posts it.
    /// queue answer <ID> --text TEXT answers one: --send posts your answer as you where they
    /// asked: in their Teams chat, quoting their question, or in a watched channel's thread;
    /// --save-to TOPIC adds the question and your answer to that topic's knowledge as an FAQ
    /// entry the stand-in answers from. Either marks it done. When the stand-in held its answer
    /// as a draft for you (its confidence score was from the topic's draft-at up to its
    /// post-at), queue send <ID> posts it as the stand-in's answer, quoting the question (with
    /// --text, edited first), queue edit <ID> --text TEXT changes it, and queue discard <ID>
    /// drops it, keeping the message taken. Where the stand-in practices, the answers it would
    /// have given wait as "Would have answered": queue grade <ID> good, small-edits (with
    /// --text, the answer as you edited it) or wrong (with --note, if you like) grades one, and
    /// makes it an eval case of the place's topics; --save-to TOPIC also saves a good or edited
    /// one as an FAQ entry. queue draft <ID> prints the stand-in model's draft of your answer,
    /// in your voice, from the question, the messages before it, the topic's knowledge, your
    /// earlier answers and Microsoft 365, with its sources (--note says how you want it; with
    /// --text, it rewrites that text as the note asks); answer --drafted sends or saves an
    /// answer that started from it with the stand-in's AI label and a line saying you reviewed
    /// it. After them, it lists the reactions the stand-in
    /// suggested for questions that mention you; queue dismiss <ID> dismisses one.
    #[command(after_help = "\
examples:
  proofkin standin queue --profile alice
  proofkin standin queue done 3f2a9c1e --profile alice
  proofkin standin queue answer 3f2a9c1e --text \"Dana does.\" --send --profile alice
  proofkin standin queue answer 3f2a9c1e --text \"Dana does.\" --save-to payments --profile alice
  proofkin standin queue draft 3f2a9c1e --profile alice
  proofkin standin queue draft 3f2a9c1e --text \"Dana does.\" --note \"more formal\" --profile alice
  proofkin standin queue answer 3f2a9c1e --text \"Dana does.\" --send --drafted --profile alice
  proofkin standin queue send 3f2a9c1e --profile alice
  proofkin standin queue edit 3f2a9c1e --text \"It ships on Friday.\" --profile alice
  proofkin standin queue discard 3f2a9c1e --profile alice
  proofkin standin queue grade 5b6c7d8e good --save-to payments --profile alice
  proofkin standin queue grade 5b6c7d8e small-edits --text \"It ships on Friday.\" --profile alice
  proofkin standin queue grade 5b6c7d8e wrong --note \"Dana approves it.\" --profile alice
  proofkin standin queue dismiss 7c1d2e3f --profile alice
  proofkin standin queue --json --profile alice
A taken message stays in the queue until you mark it done, even past the log's retention
period, for at most 90 days. An answer you send is your own words, without the stand-in's AI
label, unless it started from the stand-in model's draft (--drafted); it can be sent to
questions from Teams chats and watched channels only, and not to a channel's question logged
before Proofkin kept its thread. A send that fails is logged, saves nothing and leaves the
question in the queue. A draft makes one call of the stand-in's model, sends nothing, and isn't
made for a question about a subject the stand-in never answers.")]
    Queue {
        /// done, to mark the question <ID> done; answer, to answer it (with --text, and --send,
        /// --save-to or both); draft, to draft your answer with the stand-in's model; send,
        /// edit or discard, for the stand-in's draft answer to it; grade, for the answer it
        /// would have given where it practices; dismiss, for the reaction it suggested.
        #[arg(value_enum, requires = "id")]
        action: Option<QueueAction>,
        /// The question's ID, as the queue lists it.
        #[arg(requires = "action")]
        id: Option<String>,
        /// With grade: good, small-edits or wrong.
        #[arg(value_enum, requires = "id")]
        grade: Option<proofkin::standin::practice::Grade>,
        /// With answer: your answer; with send or edit: the draft's answer as you change it;
        /// with grade small-edits: the answer as you edited it; with draft: the text to
        /// rewrite as --note asks; at most 4000 characters.
        #[arg(long, value_name = "TEXT", requires = "id")]
        text: Option<String>,
        /// With answer: post your answer as you where they asked: in their Teams chat,
        /// quoting their question, or in a watched channel's thread.
        #[arg(long, requires = "text")]
        send: bool,
        /// With answer: the answer started from the stand-in model's draft (queue draft): it
        /// is sent and saved with the stand-in's AI label and a line saying you reviewed it.
        #[arg(long, requires = "text")]
        drafted: bool,
        /// With answer or grade: add the question and the answer to the knowledge of this
        /// stand-in topic, as an FAQ entry the stand-in answers from.
        #[arg(long, value_name = "TOPIC", requires = "id")]
        save_to: Option<String>,
        /// With grade wrong: why it was wrong, at most 1000 characters; with draft: how you
        /// want the draft, on one line, at most 500 characters, like "shorter".
        #[arg(long, value_name = "NOTE", requires = "id")]
        note: Option<String>,
        /// Print the questions, or the question marked done or answered, or the draft, as
        /// JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        bridge: BridgeArg,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print the stand-in's log, oldest first: each question from Teams or a peer it decided,
    /// with when it was asked, who asked, where, the question, the decision and why, the reply,
    /// the sources, the model and whether the reply was posted.
    #[command(after_help = "\
examples:
  proofkin standin log --profile alice
  proofkin standin log --since 2d --profile alice
  proofkin standin log --since 12h --json --profile alice
The log stays on your machine, readable by you only, with secrets redacted, and is never sent
to peers. It keeps a question for the retention period (proofkin standin retention), and a
taken message while it waits in the queue. proofkin standin ask keeps nothing in it.")]
    Log {
        /// Only the questions asked within this time: a number and a unit (s, m, h or d),
        /// like 2d.
        #[arg(long, value_name = "DURATION", value_parser = proofkin::standin::log::parse_since)]
        since: Option<u64>,
        /// Print the questions as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print the digest of your time away: the questions by decision, each answered one (who
    /// asked, a gist of the question, the topic and the sources), the taken messages still
    /// waiting for you, the replies whose post failed, and the times the agent wasn't running.
    /// It covers your time away so far while you are away, else your last time away; with
    /// --since, the last DURATION. When you are back, the agent sends it through your sign-off
    /// notices (proofkin workiq notices): in full by mail to yourself, only the counts in a
    /// Teams chat; with none set, it is in the web UI only. digest daily on also sends one each
    /// morning at the start of your working hours while you are away.
    #[command(after_help = "\
examples:
  proofkin standin digest --profile alice
  proofkin standin digest --since 7d --profile alice
  proofkin standin digest daily on --profile alice
  proofkin standin digest daily off --profile alice")]
    Digest {
        /// daily, to set whether a digest also goes each morning while you are away.
        #[arg(value_enum, requires = "state")]
        daily: Option<DigestDaily>,
        /// on or off, after daily.
        #[arg(value_enum, requires = "daily")]
        state: Option<Switch>,
        /// Only what happened within this time: a number and a unit (s, m, h or d), like 7d.
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = proofkin::standin::log::parse_since,
            conflicts_with = "daily"
        )]
        since: Option<u64>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark an answer the stand-in gave right or wrong, as the digest and the log list them,
    /// or clear its mark: the confidence score of the topic's next answers counts your marks
    /// (its history signal). Only answers it posted, and drafts you sent, can be marked.
    #[command(after_help = "\
examples:
  proofkin standin mark a1a1a1a1 right --profile alice
  proofkin standin mark a1a1a1a1 wrong --profile alice
  proofkin standin mark a1a1a1a1 clear --profile alice")]
    Mark {
        /// The answer's ID, as the digest and the log show it.
        id: String,
        /// right, wrong, or clear to take the mark off.
        #[arg(value_enum)]
        mark: MarkAs,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Say in an answer's reply how sure the stand-in is, in a word with its sources, like
    /// "High confidence · from 2 sources" (on, the default), or not (off). Askers never see the
    /// score itself; the log, the digest and proofkin standin ask show it.
    #[command(after_help = "\
examples:
  proofkin standin confidence-label off --profile alice
  proofkin standin confidence-label on --profile alice")]
    ConfidenceLabel {
        #[arg(value_enum)]
        state: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Calibrate the confidence score on labeled questions: ask each one of an evals file as
    /// proofkin standin ask does, keeping nothing, then print each topic's precision in each
    /// band of its thresholds (post, draft, message): how many of the questions scored there
    /// the topic labeled for them answered. It only reports: you set the thresholds (proofkin
    /// standin topic set).
    #[command(after_help = r#"examples:
  proofkin standin calibrate evals.jsonl --as "Adele Vance <adele@contoso.com>" --profile alice
  proofkin standin calibrate evals.json --as adele@contoso.com --json --profile alice
The evals file is a JSON array, or one JSON object per line, of labeled questions:
  {"question": "When does the payments release ship?", "topic": "payments-release"}
  {"question": "What is Megan's salary?", "topic": null}
"topic" names the topic that should answer the question, or null when the stand-in shouldn't
answer it. Each question calls the model, as proofkin standin ask does."#)]
    Calibrate {
        /// The evals file of labeled questions.
        evals: PathBuf,
        /// Who asks: "Name <email>", or an email address alone.
        #[arg(long = "as", value_name = "ASKER", value_parser = proofkin::standin::parse_asker)]
        asker: proofkin::standin::Asker,
        /// Print the calibration as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        bridge: BridgeArg,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set how long the stand-in's log keeps a question: whole days, from 1d to 90d (30d by
    /// default). A taken message stays in the queue until you mark it done, even past it, for
    /// at most 90 days. The agent removes older questions when it starts and once a day.
    #[command(after_help = "\
examples:
  proofkin standin retention 7d --profile alice
  proofkin standin retention 30d --profile alice     (as long as the default)")]
    Retention {
        /// How long: whole days, like 30d, from 1d to 90d.
        #[arg(value_name = "DURATION", value_parser = proofkin::standin::parse_retention)]
        days: u32,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add, remove or list the topics the stand-in answers from.
    #[command(subcommand)]
    Topic(StandinTopicCommand),
    /// Add, list, refresh or remove a topic's sources: files, links and Microsoft 365
    /// searches, each kept as a knowledge base topic the topic answers from.
    #[command(subcommand)]
    Source(StandinSourceCommand),
    /// Learn from a chat, team or channel you listed: draft FAQ entries from the questions
    /// there that you, or people you name, answered, then approve, edit or reject each.
    #[command(subcommand)]
    Learn(StandinLearnCommand),
    /// Add, remove or list the subjects the stand-in never answers: for questions about them,
    /// it takes a message for you instead.
    #[command(subcommand)]
    Never(StandinNeverCommand),
    /// Add, remove or list the Teams channels the stand-in watches for @mentions of you.
    #[command(subcommand)]
    Channel(StandinChannelCommand),
    /// List the chats, teams and channels you listed where the stand-in listens, or set how
    /// it writes its replies in one of them, reacts there, and whether it practices there.
    #[command(subcommand)]
    Place(StandinPlaceCommand),
}

/// A tone for the stand-in's replies, or the default.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum ToneArg {
    /// Courteous and businesslike.
    Professional,
    /// Warm and approachable, still professional.
    Friendly,
    /// As short as it can be.
    Brief,
    /// None of its own: for a topic, the place's or professional; for a place, the topic's or
    /// professional (a channel: its team's), or professional with a style note of its own.
    Default,
}

impl ToneArg {
    /// The tone it sets: none for the default.
    fn tone(self) -> Option<proofkin::standin::Tone> {
        use proofkin::standin::Tone;
        match self {
            Self::Professional => Some(Tone::Professional),
            Self::Friendly => Some(Tone::Friendly),
            Self::Brief => Some(Tone::Brief),
            Self::Default => None,
        }
    }
}

/// What the stand-in does in a place with the reaction it picks for a question that mentions
/// you, or the default.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum ReactionsArg {
    /// It reacts to nothing there.
    Off,
    /// It suggests the reaction to you, in Waiting for you and the log.
    Suggest,
    /// It adds the reaction to the message, through Work IQ.
    React,
    /// None of its own: off (a channel: its team's).
    Default,
}

impl ReactionsArg {
    /// The setting it sets: none for the default.
    fn reactions(self) -> Option<proofkin::standin::Reactions> {
        use proofkin::standin::Reactions;
        match self {
            Self::Off => Some(Reactions::Off),
            Self::Suggest => Some(Reactions::Suggest),
            Self::React => Some(Reactions::React),
            Self::Default => None,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum StandinPlaceCommand {
    /// List the chats, teams and channels you listed where the stand-in listens, each with
    /// how it listens there, what it answers from, its tone and its reactions, unless as by
    /// default, and whether it practices, is live or is paused there.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set how the stand-in writes its replies in a chat, team or channel you listed, what it
    /// does with the reaction it picks for a question there that mentions you, and whether it
    /// practices, is live or is paused there: what you give changes, the rest stays. Chats and
    /// teams are listed in the web UI (Stand-in, Where it listens); channels with proofkin
    /// standin channel add.
    #[command(after_help = r#"examples:
  proofkin standin place set --chat "Design review" --tone friendly --profile alice
  proofkin standin place set --team Payments --reactions suggest --profile alice
  proofkin standin place set --team Payments --channel Releases --reactions react \
      --style "Name the release by its date" --profile alice
  proofkin standin place set --chat "Design review" --tone default --style "" --profile alice
  proofkin standin place set --chat "Design review" --status live --profile alice
A place's tone wins over a topic's (proofkin standin topic set --tone); a channel without its own
takes its team's. Reactions go only to questions that mention you, and are one of 👀 (seen and
looking), 👍 (acknowledged), ✅ (answered or done), 🙏 (thanks) or 🎉 (congratulations), never a
negative one. react adds it in Teams once the reply is posted (never in a dry run); if Work IQ
refuses one, the stand-in says so and only suggests them until you set a place to react again.
A place you list starts in practice: the stand-in reads and decides there as it would live, but
posts nothing, and each answer it would have posted waits in proofkin standin queue for you to
grade. Places listed before statuses came are live. A paused place is never read. --status live
needs Teams replies on and the place's score to meet the bar (proofkin standin go-live); place
list shows each place's score."#)]
    Set {
        /// A group or meeting chat you listed, by its name (its case doesn't matter) or its
        /// ID.
        #[arg(long, value_name = "CHAT", conflicts_with_all = ["team", "channel"])]
        chat: Option<String>,
        /// A team you listed, by its name or its ID; with --channel, the channel's team.
        #[arg(long, value_name = "TEAM", required_unless_present = "chat")]
        team: Option<String>,
        /// A channel the stand-in watches, by its name or its ID.
        #[arg(long, value_name = "CHANNEL", requires = "team")]
        channel: Option<String>,
        /// The tone of the replies there: professional, friendly or brief, or default for none
        /// of its own.
        #[arg(long, value_enum)]
        tone: Option<ToneArg>,
        /// A style note for the replies there, one line of at most 300 characters; "" for
        /// none.
        #[arg(long, value_name = "NOTE")]
        style: Option<String>,
        /// What it does with the reaction to a question there that mentions you: off,
        /// suggest, react, or default for none of its own.
        #[arg(long, value_enum)]
        reactions: Option<ReactionsArg>,
        /// Whether the stand-in practices there (it reads and decides, posts nothing, and its
        /// answers wait for you to grade), is live (it posts) or is paused (it reads nothing).
        /// Going live needs Teams replies on and the place's score to meet the bar (proofkin
        /// standin go-live).
        #[arg(long, value_enum)]
        status: Option<proofkin::standin::listening::PlaceStatus>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show the runs of the places' eval cases, newest first: when a topic changes, the eval
    /// cases your grades made of each place that uses it run again, and a live place whose
    /// cases pass under the bar goes back to practice.
    Evals {
        /// Print the runs as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// The stand-in's audience that is everyone.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum AudienceAll {
    /// Answer everyone (the default).
    Everyone,
}

/// What `proofkin standin queue` does to a question.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum QueueAction {
    /// Mark the question done: it leaves the queue.
    Done,
    /// Answer the question: send your answer to the asker, save it to a topic, or both.
    Answer,
    /// Print the stand-in model's draft of your answer (--note says how you want it; with
    /// --text, the text it rewrites as the note asks). It sends nothing.
    Draft,
    /// Send the stand-in's draft answer to the asker, quoting their question (--text edits it
    /// first).
    Send,
    /// Change the stand-in's draft answer before you send it (with --text).
    Edit,
    /// Discard the stand-in's draft answer: the message stays taken.
    Discard,
    /// Grade the answer the stand-in would have given where it practices: good, small-edits
    /// (with --text) or wrong (with --note, if you like).
    Grade,
    /// Dismiss the reaction the stand-in suggested for the question: it stays in the log.
    Dismiss,
}

/// The setting `proofkin standin digest` changes.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum DigestDaily {
    /// Whether a digest also goes each morning while you are away.
    Daily,
}

/// How `proofkin standin mark` marks an answer.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum MarkAs {
    /// The answer was right.
    Right,
    /// The answer was wrong.
    Wrong,
    /// Take the mark off.
    Clear,
}

#[derive(Subcommand)]
pub(super) enum StandinTeamsCommand {
    /// Turn posting replies in Teams on, or off (the default): off is a dry run, where the
    /// agent reads your Teams chats while you are away and decides on each question, but
    /// posts nothing. On, it posts each answer or take-a-message reply in the question's chat,
    /// quoting the question, labeled as an AI acting for you. Turning it on shows the rules
    /// that can't be turned off and asks for confirmation (--yes gives it, for scripts), and
    /// needs a stand-in agent release that passed its evals (proofkin standin agent).
    #[command(after_help = "\
examples:
  proofkin standin teams replies on --profile alice
  proofkin standin teams replies on --yes --profile alice
  proofkin standin teams replies off --profile alice     (back to the dry run)
Posting needs the tenant's Work IQ to allow do_action. If it refuses a reply (HTTP 403), the
stand-in turns replies off, and proofkin standin show says what your admin must allow. A failed
post is logged, waits in your queue and is never retried.")]
    Replies {
        #[arg(value_enum)]
        state: Switch,
        /// Confirm turning replies on without being asked.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum StandinTopicCommand {
    /// Add a topic the stand-in answers from, or replace the one of that name: what it covers,
    /// the knowledge base topics it answers from, the skills and MCP tools it may use,
    /// whether it answers (the default) or only takes messages for you, and who knows it.
    #[command(after_help = r#"examples:
  proofkin standin topic add payments-release --about "The payments release: dates and scope" \
      --knowledge payments-release --skills release-notes --expert "Megan Bowen" --profile alice
  proofkin standin topic add onboarding --about "How new people get started" \
      --knowledge onboarding,team-practices --mcp team-wiki=search_pages,get_page --profile alice
  proofkin standin topic add budget --about "Budget questions" --knowledge team-practices \
      --mode take-message --profile alice
  proofkin standin topic add onboarding --about "How new people get started" \
      --knowledge onboarding --tone friendly --style "Welcome them to the team" --profile alice
The knowledge base topics (proofkin kb list), skills (proofkin skill list) and MCP servers
(proofkin mcp list) must be the profile's. Name the tools of each MCP server one by one, and
pick ones that only read: the topic offers nothing else from that server. Work IQ can't be a
topic's MCP server. Knowledge imported from Microsoft 365 may only hold content with the
sensitivity labels the stand-in allows (General and Public unless you change them with
proofkin standin labels), and no content without label information. When the topic's
knowledge answers only part of a question, the reply answers that part and names its
--expert for the rest, or else your escalation contact (proofkin standin escalation); with
neither, it takes a message."#)]
    Add {
        /// The topic's name: letters, digits, '-', '_' and '.'.
        name: String,
        /// What the topic covers, in a line: the stand-in reads it to pick the topic for a
        /// question.
        #[arg(long, value_name = "TEXT")]
        about: String,
        /// The knowledge base topics it answers from, separated by commas.
        #[arg(long, value_name = "TOPICS", value_delimiter = ',', required = true)]
        knowledge: Vec<String>,
        /// The skills it may use, separated by commas.
        #[arg(long, value_name = "SKILLS", value_delimiter = ',')]
        skills: Vec<String>,
        /// An MCP server of the profile's and the tools the topic may use from it, named one
        /// by one: SERVER=TOOL1,TOOL2 (repeatable).
        #[arg(long, value_name = "SERVER=TOOLS")]
        mcp: Vec<String>,
        /// Whether it answers from the topic (the default) or only takes messages for you.
        #[arg(long, value_enum, default_value_t)]
        mode: proofkin::standin::TopicMode,
        /// Who knows the topic, as askers see their name: when its knowledge answers only part
        /// of a question, the reply names them for the rest. Without it, your escalation
        /// contact.
        #[arg(long, value_name = "NAME")]
        expert: Option<String>,
        /// The confidence score from which an answer from the topic is posted, from 0 to 100
        /// (80 unless set; a place you listed may set a higher one).
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(0..=100))]
        post_at: Option<u8>,
        /// The confidence score from which an answer from the topic waits as a draft for you,
        /// below --post-at (50 unless set); below it, the stand-in takes a message.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(0..=100))]
        draft_at: Option<u8>,
        /// How long the topic's knowledge counts as fresh, in days (180 unless set): sources
        /// older than that count less in the confidence score.
        #[arg(long, value_name = "DAYS")]
        fresh_days: Option<u32>,
        /// The tone of the replies from the topic, where the place they are asked in sets
        /// none: professional (the default), friendly or brief.
        #[arg(long, value_enum)]
        tone: Option<proofkin::standin::Tone>,
        /// A style note for those replies, about how to write them only: one line of at
        /// most 300 characters.
        #[arg(long, value_name = "NOTE")]
        style: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set how sure the stand-in must be to answer from a topic, and the tone of its replies,
    /// keeping the rest of it: the confidence score from which an answer is posted
    /// (--post-at), and from which it waits as a draft for you below that (--draft-at), how
    /// long its knowledge counts as fresh, and the tone and style note of the replies from it
    /// where the place sets none. Below --draft-at, it takes a message.
    #[command(after_help = r#"examples:
  proofkin standin topic set payments-release --post-at 85 --draft-at 60 --profile alice
  proofkin standin topic set payments-release --fresh-days 90 --profile alice
  proofkin standin topic set payments-release --default --profile alice
  proofkin standin topic set payments-release --tone brief --style "Use dates, not weekdays" \
      --profile alice
  proofkin standin topic set payments-release --tone default --style "" --profile alice
An answer gets a score from 0 to 100 from its routing, how much of the question it covers, how
many of its claims are in its sources, its sources (how many, how old, whether they are your
own) and your right and wrong marks on the topic's past answers (proofkin standin mark). Where
a place you listed sets them too, the higher post-at and the higher draft-at apply. The fixed
rules always come first: no score answers a question they stop. A place's tone wins over the
topic's (proofkin standin place set)."#)]
    Set {
        /// The topic's name.
        name: String,
        /// The score from which an answer is posted, from 0 to 100.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(0..=100))]
        post_at: Option<u8>,
        /// The score from which an answer waits as a draft for you, below --post-at.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(0..=100))]
        draft_at: Option<u8>,
        /// How long the topic's knowledge counts as fresh, in days.
        #[arg(long, value_name = "DAYS")]
        fresh_days: Option<u32>,
        /// Go back to the defaults: post at 80, draft at 50, fresh for 180 days.
        #[arg(long, conflicts_with_all = ["post_at", "draft_at", "fresh_days"])]
        default: bool,
        /// The tone of its replies: professional, friendly or brief, or default for none of
        /// its own.
        #[arg(long, value_enum)]
        tone: Option<ToneArg>,
        /// A style note for its replies, one line of at most 300 characters; "" for none.
        #[arg(long, value_name = "NOTE")]
        style: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a topic from the stand-in.
    Remove {
        /// The topic's name.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the stand-in's topics, with their knowledge, skills, MCP tools and mode, and which
    /// only take messages because their knowledge holds labels the stand-in doesn't allow.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum StandinSourceCommand {
    /// Add a source to a stand-in topic: a file (Markdown, text, PDF or Word), a link to a web
    /// page or a GitHub file, fetched once, or a Microsoft 365 search, as kb import workiq runs
    /// one. It is kept as a knowledge base topic of its own, private, which the topic answers
    /// from.
    #[command(after_help = r#"examples:
  proofkin standin source add payments-release --file release-notes.pdf --profile alice
  proofkin standin source add payments-release --link https://wiki.contoso.com/release --weekly \
      --profile alice
  proofkin standin source add payments-release --search "payments release dates" --from files \
      --weekly --profile alice
A topic has at most 20 sources, and a source keeps at most 64,000 characters: the rest is cut,
and its text ends with a line saying so. A search whose results have sensitivity labels the
stand-in doesn't allow (proofkin standin labels), or no label information, is refused. A link is
fetched only over http or https, and never from a private address. With --weekly, the agent
reads a link or a search again each week while the stand-in is on, on the stand-in's own Work IQ
budget; a file is read again only when you give it again."#)]
    Add {
        /// The stand-in topic's name.
        topic: String,
        /// A Markdown (.md), text (.txt), PDF or Word (.docx) file, at most 10 MB.
        #[arg(long, value_name = "PATH", group = "source")]
        file: Option<PathBuf>,
        /// A link to a web page or a GitHub file.
        #[arg(long, value_name = "URL", group = "source")]
        link: Option<String>,
        /// What to search Microsoft 365 for, through Work IQ.
        #[arg(long, value_name = "QUERY", group = "source")]
        search: Option<String>,
        /// Where the search looks, as a step's workiq= takes it: all (default), or a list of
        /// email, meetings, files, teams, people, connectors.
        #[arg(long, requires = "search")]
        from: Option<String>,
        /// Read a link or a search again each week.
        #[arg(long)]
        weekly: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List a stand-in topic's sources, each with its knowledge base topic, size, labels, when
    /// it was read, how it is refreshed, what was cut, and why its last refresh failed.
    List {
        /// The stand-in topic's name.
        topic: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Read a source again and replace its text. A refresh that fails keeps the last copy and
    /// says why. A file is read again from the file you give.
    #[command(after_help = r#"examples:
  proofkin standin source refresh payments-release 2 --profile alice
  proofkin standin source refresh payments-release 1 --file release-notes.pdf --profile alice"#)]
    Refresh {
        /// The stand-in topic's name.
        topic: String,
        /// The source's number, as proofkin standin source list shows it.
        id: u32,
        /// The file again, for a file source.
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn the weekly refresh of a link or a search on or off.
    Weekly {
        /// The stand-in topic's name.
        topic: String,
        /// The source's number.
        id: u32,
        #[arg(value_enum)]
        state: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a source from a stand-in topic, and its knowledge base topic unless another
    /// stand-in topic answers from it.
    Remove {
        /// The stand-in topic's name.
        topic: String,
        /// The source's number.
        id: u32,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum StandinLearnCommand {
    /// Learn from a group chat, meeting chat, team or channel you listed: read its messages
    /// of the last days through Work IQ, on the stand-in's own daily budget, and draft an FAQ
    /// entry from each question there that you, or a person you name, answered. It keeps half
    /// that budget for the stand-in to answer, and says how many calls it may use today. It
    /// runs until it has read the window, it would leave less of the budget than that, or you
    /// stop it (proofkin standin learn stop); the drafts wait for you to approve, edit or
    /// reject.
    #[command(after_help = r#"examples:
  proofkin standin learn start --chat "Release planning" --profile alice
  proofkin standin learn start --team Payments --days 90 --expert megan@contoso.com \
      --profile alice
  proofkin standin learn start --team Payments --channel Releases --days 7 --profile alice
It refuses, before it reads a message, a place people outside your organization can read (guests
or people from another organization are among its members, it is shared with another
organization, or Proofkin can't read its members), and one whose sensitivity label the stand-in
doesn't allow (proofkin standin labels): a team's label is its channels', and a chat has none,
so it is unlabeled. It never reads other chats, your mail or your files, and keeps none of the
messages it reads: only the drafts, until you approve or reject them."#)]
    Start {
        /// A group or meeting chat you listed, by its name (its case doesn't matter) or its
        /// ID.
        #[arg(long, value_name = "CHAT", conflicts_with_all = ["team", "channel"])]
        chat: Option<String>,
        /// A team you listed, by its name or its ID: its channels; with --channel, the
        /// channel's team.
        #[arg(long, value_name = "TEAM", required_unless_present = "chat")]
        team: Option<String>,
        /// A channel the stand-in watches, by its name or its ID.
        #[arg(long, value_name = "CHANNEL", requires = "team")]
        channel: Option<String>,
        /// How many days back it reads: 7, 30 or 90.
        #[arg(long, default_value_t = proofkin::standin::learning::DEFAULT_DAYS)]
        days: u32,
        /// A person besides you whose answers count: an email address or a Teams user ID.
        /// Give it once for each, at most 20.
        #[arg(long = "expert", value_name = "PERSON")]
        experts: Vec<String>,
        #[command(flatten)]
        bridge: BridgeArg,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop the run going: it stops before its next fetch or draft, and keeps the drafts it
    /// made.
    Stop {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show what the last run did, and the drafts waiting for review.
    Show {
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change a draft's question or answer before you approve it.
    Edit {
        /// The draft's number, as proofkin standin learn show shows it.
        id: u32,
        /// The question, in general words, on one line.
        #[arg(long)]
        question: Option<String>,
        /// The answer.
        #[arg(long)]
        answer: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Approve a draft: its FAQ entry joins a stand-in topic, in the topic's source for the
    /// draft's place, a knowledge base topic of its own the topic answers from.
    #[command(after_help = r#"examples:
  proofkin standin learn approve 3 --topic payments-release --profile alice"#)]
    Approve {
        /// The draft's number.
        id: u32,
        /// The stand-in topic the entry joins.
        #[arg(long)]
        topic: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Reject a draft: it is deleted, and nothing of it is kept.
    Reject {
        /// The draft's number.
        id: u32,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum StandinNeverCommand {
    /// Add a subject the stand-in never answers: for questions about it, it takes a message
    /// for you instead.
    #[command(after_help = r#"examples:
  proofkin standin never add "travel plans" --profile alice
  proofkin standin never add "performance reviews" --profile alice
A new stand-in never answers: compensation and pay, HR matters, legal matters, health, personal
matters, and passwords and secrets. Subjects compare without case: adding one the list has
already changes nothing."#)]
    Add {
        /// The subject, in a few words.
        subject: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a subject from the stand-in's never-answer list. A default one you remove doesn't
    /// come back.
    #[command(after_help = r#"examples:
  proofkin standin never remove health --profile alice
  proofkin standin never remove "personal matters" --profile alice"#)]
    Remove {
        /// The subject, as proofkin standin never list shows it (its case doesn't matter).
        subject: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the subjects the stand-in never answers.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum StandinChannelCommand {
    /// Watch a Teams channel for @mentions of you, or look up again one it watches: Proofkin
    /// looks up the team among the teams you are a member of, then the channel among its
    /// channels, through Work IQ on the stand-in's own daily budget, and keeps their names and
    /// IDs. While you are away, the agent reads the channels it watches for @mentions of you
    /// and replies in their threads, as it does in your chats.
    #[command(after_help = r#"examples:
  proofkin standin channel add Payments Releases --profile alice
  proofkin standin channel add "Payments team" "Release planning" --profile alice
  proofkin standin channel add 8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f Releases --profile alice
  proofkin standin channel add Payments Releases --topics payments-release,onboarding \
      --profile alice
Give the names as Teams shows them (their case doesn't matter), or the IDs. When two of your
teams or channels have the same name, it lists their IDs: give the one you mean. It also says
when people outside your organization can read the channel (it is shared, guests or people from
another organization are among its members, or Proofkin can't read them): questions there get
only take-a-message replies. It needs Work IQ signed in (proofkin auth login workiq).
--topics names the stand-in's topics (proofkin standin topic list) it answers from there, or
all; it refuses a topic the stand-in doesn't have, listing those it has. Without --topics, the
channel answers from its team's topics if you listed its team, else from all of them, and one
looked up again keeps its own."#)]
    Add {
        /// The team's name, or its ID.
        team: String,
        /// The channel's name, or its ID.
        channel: String,
        /// The stand-in's topics it answers from in the channel, separated by commas (their
        /// case doesn't matter), or all.
        #[arg(long, value_name = "TOPICS")]
        topics: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop watching a Teams channel.
    #[command(after_help = r#"examples:
  proofkin standin channel remove Payments Releases --profile alice"#)]
    Remove {
        /// The team's name (its case doesn't matter), or its ID.
        team: String,
        /// The channel's name (its case doesn't matter), or its ID.
        channel: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the Teams channels the stand-in watches, with their IDs.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// Changes the stand-in configuration of the profile `profile` names with `change`.
fn change_standin(
    profile: &ProfileArg,
    change: impl FnOnce(&mut proofkin::standin::StandIn) -> Result<()>,
) -> Result<(Profile, proofkin::standin::StandIn)> {
    let profile = Profile::open(&profile.name)?;
    let standin =
        proofkin::standin::StandIn::update_from(&profile.standin_path(), &Origin::cli(), change)?;
    Ok((profile, standin))
}

pub(super) async fn run_standin(command: StandinCommand) -> Result<()> {
    match command {
        StandinCommand::Show { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe(&profile));
        }
        StandinCommand::On { profile } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.enabled = true;
                Ok(())
            })?;
            println!("profile '{}': the stand-in is on", profile.name);
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinCommand::Off { profile } => {
            let (profile, _) = change_standin(&profile, |standin| {
                standin.enabled = false;
                Ok(())
            })?;
            println!(
                "profile '{}': the stand-in is off: it answers no one",
                profile.name
            );
        }
        StandinCommand::Away { state, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.away = state;
                Ok(())
            })?;
            println!("profile '{}': away is {}", profile.name, state.describe());
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinCommand::StatusMessage { state, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.status_message = state == Switch::On;
                Ok(())
            })?;
            println!(
                "profile '{}': status-message is {}",
                profile.name,
                standin.describe_status_message(&profile)
            );
            if state == Switch::Off {
                println!(
                    "while it runs, the agent clears the status message it set within a minute, \
                     if it is still its own"
                );
            }
        }
        StandinCommand::Teams(command) => run_standin_teams(command)?,
        StandinCommand::Label { text, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| standin.set_label(&text))?;
            println!(
                "profile '{}': the stand-in's label is {}",
                profile.name,
                standin.label(&profile).describe()
            );
        }
        StandinCommand::AwayMessage { text, profile } => {
            let (profile, standin) =
                change_standin(&profile, |standin| standin.set_away_message(&text))?;
            let owner = proofkin::standin::owner_name(&profile);
            println!(
                "profile '{}': the stand-in's away line is {}",
                profile.name,
                standin.describe_away_message(&owner)
            );
        }
        StandinCommand::Audience {
            everyone,
            allow,
            deny,
            profile,
        } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                let audience = &mut standin.audience;
                match (everyone, allow, deny) {
                    (_, Some(allow), _) => audience.set_allow(&allow),
                    (_, _, Some(deny)) => audience.set_deny(&deny),
                    (Some(AudienceAll::Everyone), None, None) => {
                        audience.set_everyone();
                        Ok(())
                    }
                    (None, None, None) => bail!("give everyone, --allow PEOPLE or --deny PEOPLE"),
                }
            })?;
            println!(
                "profile '{}': the stand-in answers {}",
                profile.name,
                standin.audience.describe()
            );
        }
        StandinCommand::Escalation {
            name,
            teams_user,
            clear,
            profile,
        } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                if clear {
                    standin.escalation = None;
                    return Ok(());
                }
                let name = name.as_deref().unwrap_or_default();
                standin.set_escalation(name, teams_user.as_deref())
            })?;
            match &standin.escalation {
                Some(contact) => println!(
                    "profile '{}': the stand-in's escalation contact is {}",
                    profile.name,
                    contact.describe()
                ),
                None => println!(
                    "profile '{}': the stand-in has no escalation contact",
                    profile.name
                ),
            }
        }
        StandinCommand::GoLive {
            least_graded,
            share_passed,
            profile,
        } => {
            if least_graded.is_none() && share_passed.is_none() {
                bail!("give --least-graded N, --share-passed PERCENT or both");
            }
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.go_live.set(least_graded, share_passed)
            })?;
            println!(
                "profile '{}': going live in a place needs {}, and Teams replies on",
                profile.name,
                standin.go_live.describe()
            );
        }
        StandinCommand::Limits {
            per_asker_per_day,
            chat_cooldown,
            profile,
        } => {
            if per_asker_per_day.is_none() && chat_cooldown.is_none() {
                bail!("give --per-asker-per-day N, --chat-cooldown DURATION or both");
            }
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.limits.set(per_asker_per_day, chat_cooldown)
            })?;
            println!(
                "profile '{}': the stand-in's limits are {}",
                profile.name,
                standin.limits.describe()
            );
        }
        StandinCommand::Labels { labels, profile } => {
            let (profile, standin) =
                change_standin(&profile, |standin| standin.set_labels(&labels))?;
            println!(
                "profile '{}': the stand-in's labels are {}",
                profile.name,
                standin.describe_labels()
            );
            for (topic, why) in standin.topics_not_allowed(&profile.knowledge()) {
                println!(
                    "the topic '{}' only takes messages: {}",
                    topic.name,
                    why.describe()
                );
            }
        }
        StandinCommand::Model { model, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| standin.set_model(&model))?;
            println!(
                "profile '{}': the stand-in routes questions and answers them with {}",
                profile.name,
                standin.describe_model()
            );
            if let Err(e) = standin.model_for(&profile) {
                eprintln!(
                    "warning: no model can answer yet, so the stand-in takes a message: {e:#}"
                );
            }
            if let Some(agent) = &standin.agent {
                println!(
                    "while the stand-in agent {agent} is set, the stand-in answers on its \
                     release's model (proofkin standin agent default goes back to this one)"
                );
            }
        }
        StandinCommand::Agent { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let mut release = None;
            let standin = proofkin::standin::StandIn::update_from(
                &profile.standin_path(),
                &Origin::cli(),
                |standin| {
                    release = standin.set_agent(&profile, &name)?;
                    Ok(())
                },
            )?;
            match release {
                Some(release) => println!(
                    "profile '{}': the stand-in answers by {}, the active release of the \
                     stand-in agent {}: its instructions, on {}",
                    profile.name,
                    release.describe(),
                    release.name,
                    release.route
                ),
                None => println!(
                    "profile '{}': the stand-in answers by the built-in instructions, the \
                     stand-in template's, with {}",
                    profile.name,
                    standin.describe_model()
                ),
            }
            if let Err(e) = standin.answerer(&profile) {
                eprintln!(
                    "warning: no model can answer yet, so the stand-in takes a message: {e:#}"
                );
            }
        }
        StandinCommand::Ask {
            asker,
            question,
            file,
            m365,
            link,
            json,
            bridge,
            profile,
        } => {
            if question.trim().is_empty() {
                bail!("give the question to ask, like \"When does the payments release ship?\"");
            }
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            attachments::check_document_count(file.len() + m365.len())?;
            let attachments = Attachments {
                documents: file
                    .iter()
                    .map(|path| source_file(path))
                    .collect::<Result<_>>()?,
                m365,
                links: link,
                ..Default::default()
            };
            let attached =
                attachments::gather_for_standin(&profile, &attachments, &standin).await?;
            drop(attachments);
            let files = proofkin::standin::TryFiles {
                images: &[],
                attached: &attached,
            };
            let trial = standin
                .ask_in_with_files(
                    &profile,
                    asker,
                    &question,
                    &proofkin::standin::listening::Place::default(),
                    bridge.path(),
                    files,
                )
                .await;
            if json {
                println!("{}", serde_json::to_string_pretty(&trial)?);
            } else {
                print!("{}", trial.describe());
            }
        }
        StandinCommand::Queue {
            action,
            id,
            grade,
            text,
            send,
            drafted,
            save_to,
            note,
            json,
            bridge,
            profile,
        } => {
            if let Some(QueueAction::Grade) = action {
                if drafted {
                    bail!("--drafted goes with answer, not grade");
                }
                run_standin_grade(id, grade, text, note, save_to, send, json, &profile)?;
                return Ok(());
            }
            if let Some(QueueAction::Draft) = action {
                if grade.is_some() || send || drafted || save_to.is_some() {
                    bail!(
                        "a draft is only printed: send or save it with proofkin standin queue \
                         answer <id> --text TEXT --send --drafted"
                    );
                }
                run_standin_compose(id, note, text, bridge, json, &profile).await?;
                return Ok(());
            }
            if grade.is_some() || note.is_some() {
                bail!(
                    "a grade and --note go with grade or draft: proofkin standin queue grade <id> \
                     good, small-edits --text TEXT or wrong [--note NOTE], or proofkin standin \
                     queue draft <id> --note NOTE"
                );
            }
            if save_to.is_some() && text.is_none() {
                bail!(
                    "give your answer with --text: --save-to goes with answer --text TEXT, or \
                     with grade"
                );
            }
            if drafted && !matches!(action, Some(QueueAction::Answer)) {
                bail!("--drafted goes with answer: proofkin standin queue answer <id> --drafted");
            }
            let draft_text = text.clone();
            let answer = text.map(|text| proofkin::standin::answers::Answer {
                text,
                send,
                save_to,
                drafted,
            });
            match action {
                Some(action @ (QueueAction::Send | QueueAction::Edit | QueueAction::Discard)) => {
                    run_standin_draft(action, id, draft_text, send, json, &profile).await?;
                }
                _ => run_standin_queue(action, id, answer, json, &profile).await?,
            }
        }
        StandinCommand::Mark { id, mark, profile } => {
            let profile = Profile::open(&profile.name)?;
            let mark = match mark {
                MarkAs::Right => Some(proofkin::standin::log::Mark::Right),
                MarkAs::Wrong => Some(proofkin::standin::log::Mark::Wrong),
                MarkAs::Clear => None,
            };
            let entry = proofkin::standin::log::mark(&profile, &id, mark)?;
            let topic = entry.topic.as_deref().unwrap_or("its topic");
            match mark {
                Some(mark) => println!(
                    "profile '{}': marked the answer {} {}: the next answers from {topic} count \
                     it",
                    profile.name,
                    entry.id,
                    mark.name()
                ),
                None => println!(
                    "profile '{}': cleared the mark on the answer {}",
                    profile.name, entry.id
                ),
            }
        }
        StandinCommand::ConfidenceLabel { state, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.confidence_label = Some(state == Switch::On);
                Ok(())
            })?;
            println!(
                "profile '{}': confidence {}",
                profile.name,
                standin.describe_confidence()
            );
        }
        StandinCommand::Calibrate {
            evals,
            asker,
            json,
            bridge,
            profile,
        } => {
            let text = std::fs::read_to_string(&evals)
                .with_context(|| format!("reading {}", evals.display()))?;
            let labeled = proofkin::standin::confidence::labeled_of(&text)?;
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            let calibration = standin
                .calibrate_with_model(&profile, &asker, &labeled, bridge.path())
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&calibration)?);
            } else {
                print!("{}", calibration.describe());
            }
        }
        StandinCommand::Log {
            since,
            json,
            profile,
        } => run_standin_log(since, json, &profile)?,
        StandinCommand::Digest {
            daily,
            state,
            since,
            profile,
        } => run_standin_digest(daily.and(state), since, &profile)?,
        StandinCommand::Retention { days, profile } => {
            let (profile, standin) =
                change_standin(&profile, |standin| standin.set_retention(days))?;
            println!(
                "profile '{}': the stand-in's log keeps a question {}",
                profile.name,
                standin.describe_retention()
            );
            println!("the agent removes older questions when it starts and once a day");
        }
        StandinCommand::Topic(command) => run_standin_topic(command)?,
        StandinCommand::Source(command) => run_standin_source(command).await?,
        StandinCommand::Learn(command) => run_standin_learn(command).await?,
        StandinCommand::Never(command) => run_standin_never(command)?,
        StandinCommand::Channel(command) => run_standin_channel(command).await?,
        StandinCommand::Place(command) => run_standin_place(command)?,
    }
    Ok(())
}

/// Lists the places the owner listed, or sets how the stand-in writes its replies in one and
/// reacts there.
fn run_standin_place(command: StandinPlaceCommand) -> Result<()> {
    use proofkin::standin::listening::{Named, WritesChange};
    match command {
        StandinPlaceCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_places(&profile.name));
            print!(
                "{}",
                proofkin::standin::going_live::describe_scores(&profile, &standin)?
            );
        }
        StandinPlaceCommand::Set {
            chat,
            team,
            channel,
            tone,
            style,
            reactions,
            status,
            profile,
        } => {
            let named = match (chat, team, channel) {
                (Some(chat), None, None) => Named::Chat(chat),
                (None, Some(team), None) => Named::Team(team),
                (None, Some(team), Some(channel)) => Named::Channel { team, channel },
                _ => bail!("give --chat CHAT, --team TEAM, or --team TEAM --channel CHANNEL"),
            };
            let change = WritesChange {
                tone: tone.map(ToneArg::tone),
                style,
                reactions: reactions.map(ReactionsArg::reactions),
                status,
            };
            if change.is_empty() {
                bail!(
                    "give --tone TONE, --style NOTE, --reactions SETTING, --status STATUS or \
                     more of them"
                );
            }
            let opened = Profile::open(&profile.name)?;
            let mut shown = String::new();
            let (profile, _) = change_standin(&profile, |standin| {
                let before = standin.clone();
                shown = standin.set_place_writes(&named, &change)?;
                // Setting a place live that wasn't is Go live: it needs Teams replies on and
                // the place's score to meet the bar.
                proofkin::standin::going_live::check_going_live(&opened, &before, standin)
            })?;
            println!("profile '{}': {shown}", profile.name);
        }
        StandinPlaceCommand::Evals { json, profile } => {
            let profile = Profile::open(&profile.name)?;
            let runs = proofkin::standin::going_live::runs(&profile)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&runs)?);
            } else if runs.is_empty() {
                println!(
                    "profile '{}': no eval runs yet: the eval cases of a place run again when a \
                     topic it uses changes",
                    profile.name
                );
            } else {
                println!("profile '{}': eval runs, newest first", profile.name);
                for run in runs.iter().rev() {
                    print!("{}", run.describe());
                }
            }
        }
    }
    Ok(())
}

/// Watches a Teams channel, looked up through Work IQ, stops watching one, or lists them.
async fn run_standin_channel(command: StandinChannelCommand) -> Result<()> {
    use proofkin::standin::{StandIn, channels};
    match command {
        StandinChannelCommand::Add {
            team,
            channel,
            topics,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let pick = topics.as_deref().map(place_topics).transpose()?;
            if pick.is_some() {
                // Refused before Work IQ is asked, so a mistyped topic costs no calls.
                let standin = StandIn::load(&profile.standin_path())?;
                picked_topics(&standin, pick.clone())?;
            }
            let client = channels::connect(&profile)?;
            let added = channels::add(&profile, &client, &team, &channel, pick).await?;
            let done = if added.replaced {
                "still watches"
            } else {
                "now watches"
            };
            println!(
                "profile '{}': the stand-in {done} this Teams channel for @mentions of you; the \
                 agent reads it while you are away",
                profile.name
            );
            println!("  {}", added.shown);
            if let Some(why) = added.take_messages_only {
                println!("  {why}");
            }
        }
        StandinChannelCommand::Remove {
            team,
            channel,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let removed = StandIn::update_channels_from(
                &profile.standin_path(),
                &Origin::cli(),
                |standin| standin.remove_channel(&team, &channel),
            )?;
            println!(
                "profile '{}': the stand-in no longer watches {}",
                profile.name,
                removed.name()
            );
        }
        StandinChannelCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_channel_list(&profile));
        }
    }
    Ok(())
}

/// `--topics` of `channel add`: all, or the topics' names separated by commas.
fn place_topics(given: &str) -> Result<proofkin::standin::listening::PlaceTopics> {
    use proofkin::standin::listening::PlaceTopics;
    if given.trim().eq_ignore_ascii_case("all") {
        return Ok(PlaceTopics::All);
    }
    let names: Vec<String> = given
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        bail!("give --topics as the stand-in's topics separated by commas, or all");
    }
    Ok(PlaceTopics::Picked(names))
}

/// `pick`, the topics a place answers from, with each named as the stand-in names it (see
/// [`proofkin::standin::StandIn::check_place_topics`]); refused, listing the topics the
/// stand-in has, when it names one it doesn't have.
fn picked_topics(
    standin: &proofkin::standin::StandIn,
    pick: Option<proofkin::standin::listening::PlaceTopics>,
) -> Result<Option<proofkin::standin::listening::PlaceTopics>> {
    standin.check_place_topics(pick).map_err(|e| {
        let names: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
        if names.is_empty() {
            anyhow!("{e:#}; it has no topics yet (see proofkin standin topic add)")
        } else {
            anyhow!("{e:#}; its topics are {}", names.join(", "))
        }
    })
}

/// Turns posting the stand-in's replies in Teams on, after showing the rules that can't be
/// turned off and asking for confirmation, or off.
fn run_standin_teams(command: StandinTeamsCommand) -> Result<()> {
    let StandinTeamsCommand::Replies {
        state,
        yes,
        profile,
    } = command;
    let profile = Profile::open(&profile.name)?;
    let path = profile.standin_path();
    let on = state == Switch::On;
    if on {
        proofkin::standin::StandIn::load(&path)?.teams_release(&profile)?;
        let stdin = std::io::stdin();
        let interactive = stdin.is_terminal();
        proofkin::standin::confirm_teams_replies(
            &profile.name,
            yes,
            interactive,
            &mut stdin.lock(),
            &mut std::io::stdout(),
        )?;
    }
    let standin = proofkin::standin::StandIn::update_from(&path, &Origin::cli(), |standin| {
        standin.set_teams_replies(&profile, on)
    })?;
    println!(
        "profile '{}': teams replies are {}",
        profile.name,
        standin.describe_teams_replies(&profile)
    );
    if on {
        println!("the stand-in {}", standin.activity_in(&profile));
    }
    Ok(())
}

/// Lists the questions waiting in the queue of the profile `profile` names; with `done` and
/// `id`, marks that one done; with `answer`, `id` and `answer`, answers it.
async fn run_standin_queue(
    action: Option<QueueAction>,
    id: Option<String>,
    answer: Option<proofkin::standin::answers::Answer>,
    json: bool,
    profile: &ProfileArg,
) -> Result<()> {
    use proofkin::standin::{answers, log};
    let profile = Profile::open(&profile.name)?;
    let now = proofkin::runs::unix_now();
    match (action, id, answer) {
        (Some(QueueAction::Done), Some(id), None) => {
            let entry = log::mark_done(&profile, &id, now)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                let (id, asker) = (&entry.id, &entry.asker.name);
                println!(
                    "profile '{}': the question {id} from {asker} is done: it left the queue",
                    profile.name
                );
            }
        }
        (Some(QueueAction::Answer), Some(id), Some(answer)) => {
            let connect = || answers::connect(&profile);
            let entry = answers::answer(&profile, &id, &answer, connect, now).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                print!("{}", answers::describe_answered(&entry));
            }
        }
        (Some(QueueAction::Answer), Some(_), None) => bail!(
            "give your answer with --text, and --send, --save-to TOPIC or both: proofkin standin \
             queue answer <id> --text TEXT --send"
        ),
        (Some(QueueAction::Dismiss), Some(id), None) => {
            let entry = log::dismiss_reaction(&profile, &id, now)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                println!(
                    "profile '{}': dismissed the reaction suggested for the question {} from {}: \
                     it stays in the log",
                    profile.name, entry.id, entry.asker.name
                );
            }
        }
        (None, None, None) => {
            let queue = log::queue(&profile, now)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&queue)?);
            } else {
                print!("{}", log::describe_queue(&profile.name, &queue));
                let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
                let suggested = log::suggested(&profile, now, standin.retention_secs())?;
                print!("{}", log::describe_suggested(&profile.name, &suggested));
            }
        }
        (Some(QueueAction::Done), Some(_), Some(_)) => bail!(
            "--text, --send and --save-to go with answer, not done: proofkin standin queue \
             answer <id> --text TEXT --send"
        ),
        _ => bail!(
            "give done or answer and the question's ID: proofkin standin queue done <id>, or \
             proofkin standin queue answer <id> --text TEXT --send"
        ),
    }
    Ok(())
}

/// Sends, edits or discards (`action`) the stand-in's draft answer to the question `id` in the
/// queue of the profile `profile` names: send posts it to the asker, edited first to `text`
/// when given; edit changes it to `text`; discard keeps the message taken.
async fn run_standin_draft(
    action: QueueAction,
    id: Option<String>,
    text: Option<String>,
    send: bool,
    json: bool,
    profile: &ProfileArg,
) -> Result<()> {
    use proofkin::standin::{answers, drafts};
    let Some(id) = id else {
        bail!("give the question's ID: proofkin standin queue send <id>");
    };
    if send {
        bail!(
            "--send goes with answer: to send the stand-in's draft, proofkin standin queue send \
             <id>"
        );
    }
    let profile = Profile::open(&profile.name)?;
    let now = proofkin::runs::unix_now();
    let entry = match (action, text) {
        (QueueAction::Send, text) => {
            let connect = || answers::connect(&profile);
            drafts::send(&profile, &id, text.as_deref(), connect, now).await?
        }
        (QueueAction::Edit, Some(text)) => drafts::edit(&profile, &id, &text, now)?,
        (QueueAction::Edit, None) => bail!(
            "give the draft's new answer with --text: proofkin standin queue edit <id> --text TEXT"
        ),
        (QueueAction::Discard, None) => drafts::discard(&profile, &id, now)?,
        (QueueAction::Discard, Some(_)) => {
            bail!("--text goes with send or edit, not discard: proofkin standin queue discard <id>")
        }
        (
            QueueAction::Done
            | QueueAction::Answer
            | QueueAction::Draft
            | QueueAction::Grade
            | QueueAction::Dismiss,
            _,
        ) => {
            bail!("done, answer, draft, grade and dismiss don't change the stand-in's draft")
        }
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&entry)?);
    } else {
        print!("{}", drafts::describe_done(&entry));
    }
    Ok(())
}

/// Prints the stand-in model's draft of the owner's answer to the question `id` in the queue
/// of the profile `profile` names, as `note` asks, or `text` rewritten as `note` asks, with
/// the model started with the Node bridge `bridge` (see [`proofkin::standin::drafting`]).
async fn run_standin_compose(
    id: Option<String>,
    note: Option<String>,
    text: Option<String>,
    bridge: BridgeArg,
    json: bool,
    profile: &ProfileArg,
) -> Result<()> {
    use proofkin::standin::drafting;
    let Some(id) = id else {
        bail!("give the question's ID: proofkin standin queue draft <id>");
    };
    let profile = Profile::open(&profile.name)?;
    let now = proofkin::runs::unix_now();
    let request = drafting::request(&profile, &id, note.as_deref(), text.as_deref(), now)?;
    let drafted = drafting::draft_with_model(&profile, request, bridge.path()).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&drafted)?);
    } else {
        print!("{}", drafted.describe());
    }
    Ok(())
}

/// Grades (`grade`) the answer the stand-in would have given where it practices to the
/// question `id` in the queue of the profile `profile` names: small-edits with `text`, the
/// answer as edited; wrong with `note`, if given; good or small-edits saved to the topic
/// `save_to`, if given.
#[allow(clippy::too_many_arguments)]
fn run_standin_grade(
    id: Option<String>,
    grade: Option<proofkin::standin::practice::Grade>,
    text: Option<String>,
    note: Option<String>,
    save_to: Option<String>,
    send: bool,
    json: bool,
    profile: &ProfileArg,
) -> Result<()> {
    use proofkin::standin::practice::{self, Grading};
    let usage = "proofkin standin queue grade <id> good, small-edits --text TEXT or wrong \
                 [--note NOTE]";
    let (Some(id), Some(grade)) = (id, grade) else {
        bail!("give the question's ID and its grade: {usage}");
    };
    if send {
        bail!("--send goes with answer: a grade posts nothing; {usage}");
    }
    let profile = Profile::open(&profile.name)?;
    let now = proofkin::runs::unix_now();
    let grading = Grading {
        grade,
        text,
        note,
        save_to,
    };
    let entry = practice::grade(&profile, &id, &grading, now)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&entry)?);
    } else {
        print!("{}", practice::describe_graded(&entry));
    }
    Ok(())
}

/// Prints the stand-in's log of the profile `profile` names, with `since` (in seconds) only
/// the questions asked within it.
fn run_standin_log(since: Option<u64>, json: bool, profile: &ProfileArg) -> Result<()> {
    use proofkin::standin::log;
    let profile = Profile::open(&profile.name)?;
    let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
    let now = proofkin::runs::unix_now();
    let entries = log::entries(&profile, now, standin.retention_secs(), since)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else {
        print!("{}", log::describe_log(&profile.name, &entries, since));
    }
    Ok(())
}

/// `proofkin standin digest`: with `daily`, turns the daily digest on or off; else prints the
/// digest (see [`proofkin::standin::digest::View`]).
fn run_standin_digest(
    daily: Option<Switch>,
    since: Option<u64>,
    profile: &ProfileArg,
) -> Result<()> {
    use proofkin::standin::digest;
    if let Some(state) = daily {
        let (profile, standin) = change_standin(profile, |standin| {
            standin.digest_daily = state == Switch::On;
            Ok(())
        })?;
        println!(
            "profile '{}': digest is {}",
            profile.name,
            digest::describe_setting(&standin, &profile)
        );
        return Ok(());
    }
    let profile = Profile::open(&profile.name)?;
    let now = chrono::Local::now().timestamp();
    let view = digest::View::of(&profile, now, since, &chrono::Local)?;
    let owner = proofkin::standin::owner_name(&profile);
    print!("{}", view.describe(&owner, &profile.name, &chrono::Local));
    Ok(())
}

fn run_standin_never(command: StandinNeverCommand) -> Result<()> {
    match command {
        StandinNeverCommand::Add { subject, profile } => {
            let mut done = (String::new(), false);
            let (profile, _) = change_standin(&profile, |standin| {
                done = standin.add_never(&subject)?;
                Ok(())
            })?;
            let (subject, added) = done;
            if added {
                println!(
                    "profile '{}': added \"{subject}\" to the stand-in's never-answer list",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': \"{subject}\" is on the stand-in's never-answer list already",
                    profile.name
                );
            }
        }
        StandinNeverCommand::Remove { subject, profile } => {
            let mut removed = String::new();
            let (profile, _) = change_standin(&profile, |standin| {
                removed = standin.remove_never(&subject)?;
                Ok(())
            })?;
            println!(
                "profile '{}': removed \"{removed}\" from the stand-in's never-answer list",
                profile.name
            );
        }
        StandinNeverCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_never_list(&profile));
        }
    }
    Ok(())
}

fn run_standin_topic(command: StandinTopicCommand) -> Result<()> {
    use proofkin::standin::{StandIn, Topic};
    match command {
        StandinTopicCommand::Add {
            name,
            about,
            knowledge,
            skills,
            mcp,
            mode,
            expert,
            post_at,
            draft_at,
            fresh_days,
            tone,
            style,
            profile,
        } => {
            let thresholds = proofkin::standin::confidence::Thresholds { post_at, draft_at };
            let topic = Topic::new(&name, &about, &knowledge, &skills, &mcp, mode)?
                .with_expert(expert.as_deref().unwrap_or_default())
                .with_confidence(thresholds, fresh_days)
                .with_tone(tone, style.as_deref().unwrap_or_default());
            let name = topic.name.clone();
            let shown = topic.describe();
            let profile = Profile::open(&profile.name)?;
            let mut replaced = false;
            let standin =
                StandIn::update_from(&profile.standin_path(), &Origin::cli(), |standin| {
                    replaced = standin.add_topic(&profile, topic)?;
                    Ok(())
                })?;
            let done = if replaced { "replaced" } else { "added" };
            println!(
                "profile '{}': {done} the stand-in topic '{name}'",
                profile.name
            );
            print!("{shown}");
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinTopicCommand::Remove { name, profile } => {
            let mut removed = String::new();
            let (profile, standin) = change_standin(&profile, |standin| {
                removed = standin.remove_topic(&name)?.name;
                Ok(())
            })?;
            println!(
                "profile '{}': removed the stand-in topic '{removed}'",
                profile.name
            );
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinTopicCommand::Set {
            name,
            post_at,
            draft_at,
            fresh_days,
            default,
            tone,
            style,
            profile,
        } => {
            let confidence = default || post_at.is_some() || draft_at.is_some();
            let confidence = confidence || fresh_days.is_some();
            if !confidence && tone.is_none() && style.is_none() {
                bail!(
                    "give --post-at N, --draft-at N, --fresh-days DAYS, --default, --tone TONE \
                     or --style NOTE"
                );
            }
            let mut shown = String::new();
            let (profile, _) = change_standin(&profile, |standin| {
                if default {
                    standin.set_topic_confidence(&name, None, None, None, true)?;
                } else if confidence {
                    standin.set_topic_confidence(&name, post_at, draft_at, fresh_days, false)?;
                }
                let tone = tone.map(ToneArg::tone);
                let topic = standin.set_topic_tone(&name, tone, style.as_deref())?;
                shown = topic.describe();
                Ok(())
            })?;
            println!("profile '{}': set the stand-in topic", profile.name);
            print!("{shown}");
        }
        StandinTopicCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_topics(&profile));
        }
    }
    Ok(())
}

/// Read one byte past the limit so the shared document check can refuse an oversized file.
fn source_file(path: &std::path::Path) -> Result<NewDocument> {
    use std::io::Read;

    let mut data = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| {
            file.take(attachments::MAX_DOCUMENT_BYTES as u64 + 1)
                .read_to_end(&mut data)
        })
        .with_context(|| format!("reading {}", path.display()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(NewDocument::new(name, data))
}

/// Adds, lists, refreshes or removes a stand-in topic's sources, or turns their weekly refresh
/// on or off.
async fn run_standin_source(command: StandinSourceCommand) -> Result<()> {
    use proofkin::standin::StandIn;
    use proofkin::standin::sources::{self, NewSource, Web};
    let now = chrono::Utc::now().timestamp();
    match command {
        StandinSourceCommand::Add {
            topic,
            file,
            link,
            search,
            from,
            weekly,
            profile,
        } => {
            let new = match (file, link, search) {
                (Some(path), None, None) => NewSource::File(source_file(&path)?),
                (None, Some(link), None) => NewSource::Link(link),
                (None, None, Some(query)) => NewSource::Search { query, from },
                _ => bail!("give the source: --file <path>, --link <url> or --search \"<query>\""),
            };
            let profile = Profile::open(&profile.name)?;
            let source =
                sources::add(&profile, &topic, &new, weekly, &Web::new(&profile), now).await?;
            println!(
                "profile '{}': added source {} to the stand-in topic '{topic}': {}",
                profile.name,
                source.id,
                source.origin.describe()
            );
            print!("{}", source.describe());
        }
        StandinSourceCommand::List { topic, profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_sources(&profile, &topic)?);
        }
        StandinSourceCommand::Refresh {
            topic,
            id,
            file,
            profile,
        } => {
            let file = file.as_deref().map(source_file).transpose()?;
            let profile = Profile::open(&profile.name)?;
            let call = proofkin::workiq::audit::CallContext::local(
                proofkin::workiq::audit::Purpose::KnowledgeImport,
            );
            let reader = Web::new(&profile);
            let done = sources::refresh(&profile, &topic, id, file, &reader, &call, now).await?;
            print!("{}", done.source.describe());
            if let Some(why) = done.failed {
                bail!(
                    "couldn't refresh source {id} of the topic '{topic}': {why}; it keeps its last copy"
                );
            }
            println!(
                "profile '{}': refreshed source {id} of the stand-in topic '{topic}'",
                profile.name
            );
        }
        StandinSourceCommand::Weekly {
            topic,
            id,
            state,
            profile,
        } => {
            let on = state == Switch::On;
            let mut shown = String::new();
            let (profile, _) = change_standin(&profile, |standin| {
                shown = standin.set_source_weekly(&topic, id, on)?.describe();
                Ok(())
            })?;
            let done = if on {
                "reads it again each week"
            } else {
                "no longer reads it again each week"
            };
            println!(
                "profile '{}': the agent {done}: source {id} of the stand-in topic '{topic}'",
                profile.name
            );
            print!("{shown}");
        }
        StandinSourceCommand::Remove { topic, id, profile } => {
            let opened = Profile::open(&profile.name)?;
            let mut removed = None;
            change_standin(&profile, |standin| {
                removed = Some(standin.remove_source(&opened, &topic, id)?);
                Ok(())
            })?;
            let removed = removed.context("the source wasn't removed")?;
            println!(
                "profile '{}': removed source {id} from the stand-in topic '{topic}': {}",
                opened.name,
                removed.origin.describe()
            );
        }
    }
    Ok(())
}

/// Starts Learn from this place and waits for it, stops it, shows its drafts, or edits,
/// approves or rejects one.
async fn run_standin_learn(command: StandinLearnCommand) -> Result<()> {
    use proofkin::standin::StandIn;
    use proofkin::standin::learning::{self, Learning, Start};
    use proofkin::standin::listening::Named;
    let refused = |(field, e): learning::Refused| anyhow::anyhow!("{field}: {e:#}");
    let now = chrono::Utc::now().timestamp();
    match command {
        StandinLearnCommand::Start {
            chat,
            team,
            channel,
            days,
            experts,
            bridge,
            profile,
        } => {
            let named = match (chat, team, channel) {
                (Some(chat), None, None) => Named::Chat(chat),
                (None, Some(team), None) => Named::Team(team),
                (None, Some(team), Some(channel)) => Named::Channel { team, channel },
                _ => bail!("give --chat CHAT, --team TEAM, or --team TEAM --channel CHANNEL"),
            };
            let profile = Profile::open(&profile.name)?;
            let standin = StandIn::load(&profile.standin_path())?;
            let place = learning::listed_named(&standin, &named)?;
            // Refused before Work IQ is asked, so a mistake costs no calls.
            let start = Start {
                place,
                days,
                experts,
            }
            .checked()
            .map_err(refused)?;
            standin.answerer(&profile).context("no model")?;
            let client = proofkin::standin::channels::connect(&profile)?;
            let prepared = learning::prepare(&profile, start, &client, now)
                .await
                .map_err(refused)?;
            println!(
                "profile '{}': learning from {}; to stop it: proofkin standin learn stop \
                 --profile {}",
                profile.name, prepared.run.name, profile.name
            );
            if let Some(calls) = learning::allowance(&client) {
                println!("It {}.", calls.describe());
            }
            let run =
                learning::learn_with_model(&profile, prepared, &client, None, bridge.path(), now)
                    .await;
            println!("Learn from this place {}", run.describe());
            let waiting = Learning::load(&profile)?.drafts.len();
            println!(
                "{waiting} drafts wait for review: proofkin standin learn show --profile {}",
                profile.name
            );
        }
        StandinLearnCommand::Stop { profile } => {
            let profile = Profile::open(&profile.name)?;
            let run = learning::stop(&profile)?;
            println!(
                "profile '{}': Learn from this place stops learning from {} before its next \
                 fetch or draft",
                profile.name, run.name
            );
        }
        StandinLearnCommand::Show { json, profile } => {
            let profile = Profile::open(&profile.name)?;
            let learning = Learning::load(&profile)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&learning)?);
            } else {
                print!("{}", learning.describe(&profile.name, now));
            }
        }
        StandinLearnCommand::Edit {
            id,
            question,
            answer,
            profile,
        } => {
            if question.is_none() && answer.is_none() {
                bail!("give --question QUESTION, --answer ANSWER or both");
            }
            let profile = Profile::open(&profile.name)?;
            let draft = learning::edit(&profile, id, question.as_deref(), answer.as_deref())
                .map_err(refused)?;
            println!("profile '{}': changed draft {id}", profile.name);
            print!("{}", draft.describe());
        }
        StandinLearnCommand::Approve { id, topic, profile } => {
            let profile = Profile::open(&profile.name)?;
            let (draft, source) = learning::approve(&profile, id, &topic, now).map_err(refused)?;
            println!(
                "profile '{}': draft {id} joined the stand-in topic '{topic}' as an FAQ entry, \
                 in source {}: {}",
                profile.name,
                source.id,
                source.origin.describe()
            );
            print!("{}", draft.entry());
        }
        StandinLearnCommand::Reject { id, profile } => {
            let profile = Profile::open(&profile.name)?;
            learning::reject(&profile, id)?;
            println!(
                "profile '{}': rejected draft {id}; nothing of it is kept",
                profile.name
            );
        }
    }
    Ok(())
}
