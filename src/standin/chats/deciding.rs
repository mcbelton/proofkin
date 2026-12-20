//! Deciding on the questions the watcher finds, and posting the stand-in's replies: in
//! the question's chat, quoting it, or in its thread in a watched channel, written for Teams
//! when the writing step wrote them; and adding the reaction a question that mentions the
//! owner gets where its place reacts automatically.

use super::*;
use crate::standin::reactions::{self, Emoji, Reacted, Reaction, Reactions};

/// What posts the stand-in's replies: the watcher's Work IQ connection, which records its
/// calls on the stand-in's own budget, and its clock.
pub struct Poster<'a> {
    /// The connection to Work IQ, once there is one.
    pub client: Option<&'a Client>,
    pub clock: &'a dyn Clock,
    /// When Outlook last confirmed that automatic replies go to everyone outside the tenant,
    /// if that was the result of the latest read.
    pub(super) external_allowed_at: Option<i64>,
}

/// Decides on the questions a poll found.
#[async_trait::async_trait]
pub trait Decide: Send + Sync {
    /// Decides on `questions`, oldest first, to the owner whose Teams user ID is `owner`, away
    /// as `absence` says, posting the replies with `poster` while Teams replies are on. When it
    /// fails, the checkpoints stay where they were, so the next poll reads the questions
    /// again: it must decide each question once all the same.
    async fn decide(
        &self,
        owner: &str,
        questions: &[Asked],
        absence: &Absence,
        poster: &Poster<'_>,
    ) -> Result<()>;
}

/// The agent's [`Decide`]: the stand-in of a profile, which decides each question once and
/// logs it, posting its reply in the question's chat while Teams replies are on, or else as a
/// dry run, posting nothing.
pub struct Decider {
    pub(super) profile: Profile,
    running: Option<Arc<dyn Executor>>,
    bridge: PathBuf,
    log: Log,
}

impl Decider {
    /// The stand-in of `profile`, its model run by `running` when that runs the stand-in's
    /// provider, or else started with the Node bridge `bridge` (see
    /// [`StandIn::decide_when`]), logging what it decides to `log`.
    pub fn new(
        profile: &Profile,
        running: Option<Arc<dyn Executor>>,
        bridge: PathBuf,
        log: Log,
    ) -> Self {
        Self {
            profile: profile.clone(),
            running,
            bridge,
            log,
        }
    }

    /// Decides on `asked`, unless the stand-in's log has it already, and logs it. The asker's
    /// answer to the stand-in's clarifying question there is judged as a new question (see
    /// [`Question::clarifies`]); a message heard only as that answer when none awaits it any
    /// more isn't a question, and nothing is logged. The writing step then writes its reply,
    /// from its facts only, falling back to the template reply (see [`StandIn::write`]).
    /// While Teams replies are on, its reply is logged first, so it counts toward the limits,
    /// then posted once with `poster` (see [`post_reply`]), as Teams HTML when the writing
    /// step wrote it, never retried, and the result logged: a reply that wasn't posted waits
    /// in the queue. With replies off, it is logged as a dry run. Where the place practices
    /// (see [`PlaceStatus`]), nothing is posted whatever Teams replies say: it is logged as
    /// practice, and an answer waits for the owner to grade (see [`log::record_practice`]).
    /// Last, for a question that mentions the owner, the reaction its place asks for (see
    /// [`Decider::react`]).
    async fn one(
        &self,
        profile: &Profile,
        owner: &Owner,
        asked: &Asked,
        absence: &Absence,
        poster: &Poster<'_>,
    ) -> Result<()> {
        // One question at a time, with the questions from peers and agents: the limits count
        // the replies in the log.
        let _one_at_a_time = super::super::peers::ASKING.lock().await;
        if log::decided(profile, &asked.chat, &asked.id)? {
            return Ok(());
        }
        let mut question = asked.question();
        let thread = asked.thread.as_ref();
        // The asker's answer to the stand-in's clarifying question there is judged anew.
        let asker = &question.asker.id;
        question.clarifies = log::clarified(profile, &asked.chat, thread, asker, question.at)?;
        if asked.awaited && question.clarifies.is_none() {
            // Heard only as an answer that no clarifying question awaits any more: not a
            // question to the owner, so nothing is decided or kept.
            return Ok(());
        }
        let judged = if asked.read {
            Judgment {
                decision: Decision::Skip,
                rule: 0,
                reason: READ.to_owned(),
                reasons: vec![READ.to_owned()],
                topic: None,
                answer: None,
                sources: Vec::new(),
                reply: None,
                off_subject: None,
                ask_for_rest: None,
                model: None,
                model_use: Default::default(),
                away_line: None,
                lacking: None,
                confidence: None,
                thresholds: None,
                draft: None,
                writing: None,
            }
        } else {
            let standin = StandIn::load(&profile.standin_path())?;
            let posted = log::replies(profile)?;
            let running = self.running.as_deref();
            // Where the owner set it to answer always, it answers while they aren't away too,
            // by the same rules, with replies that don't say they are out.
            let present = !absence.away && listening_of(&standin, asked).always();
            let answering = Absence {
                away: absence.away || present,
                ..absence.clone()
            };
            // Where the owner listed the chat or channel, only from its topics.
            let place = place_of(&standin, asked);
            let judged = standin
                .decide_in(
                    profile,
                    owner,
                    &question,
                    &posted,
                    &answering,
                    &place,
                    running,
                    self.bridge.clone(),
                )
                .await;
            let judged = if present {
                standin.present(owner, judged)
            } else {
                // The away line once in each conversation an absence: in the chat, or in the
                // channel's thread.
                let now = poster.clock.now().timestamp();
                let told = conversations::told(profile, standin.away, &asked.chat, thread, now)?;
                standin.in_conversation(owner, judged, &answering, told)
            };
            // The last model step writes the reply the asker gets, from its facts only.
            standin
                .write_with_model(
                    profile,
                    owner,
                    &question,
                    judged,
                    &place,
                    running,
                    self.bridge.clone(),
                )
                .await
        };
        // The settings as they are now, after the model: the owner may have changed them.
        let standin = StandIn::load(&profile.standin_path())?;
        // Where the owner set the place to practice, it posts nothing, whether Teams replies
        // are on or off: an answer it would have posted waits for the owner to grade.
        let place = place_of(&standin, asked);
        if place.status == PlaceStatus::Practice {
            let listed = place.listed.as_ref();
            let entry = log::record_practice(profile, &question, thread, &judged, listed)?;
            let entry = self
                .react(profile, &standin, asked, &judged, entry, poster)
                .await?;
            (self.log)(&decided(&entry, asked));
            return Ok(());
        }
        let Some(reply) = judged.reply.as_ref().filter(|_| standin.teams_replies) else {
            let entry = log::record_dry_run(profile, &question, thread, &judged)?;
            let entry = self
                .react(profile, &standin, asked, &judged, entry, poster)
                .await?;
            (self.log)(&decided(&entry, asked));
            return Ok(());
        };
        let entry = log::record(profile, &question, thread, &judged)?;
        let now = poster.clock.now().timestamp();
        let at = u64::try_from(now).unwrap_or_default();
        let html = judged
            .writing
            .as_ref()
            .and_then(|writing| writing.html.as_deref());
        let posting = match held(
            profile,
            &standin,
            owner,
            asked,
            &judged,
            poster.external_allowed_at,
            now,
        ) {
            Some(why) => Posting::Failed {
                at,
                error: format!("not posted: {why}"),
            },
            None => match post_reply(poster.client, asked, reply, html).await {
                Ok(id) => Posting::Posted { at, id },
                Err(not_posted) => {
                    if not_posted.refused() {
                        self.refused(profile, now);
                    }
                    Posting::Failed {
                        at,
                        error: not_posted.describe(),
                    }
                }
            },
        };
        let entry = log::record_posting(profile, &entry.id, posting)?;
        let entry = self
            .react(profile, &standin, asked, &judged, entry, poster)
            .await?;
        (self.log)(&decided(&entry, asked));
        Ok(())
    }

    /// The reaction to `asked`, a question that mentions the owner, logged as `entry` with its
    /// reply's posting and decided `judged`, where `standin`, as it is now, says its place
    /// suggests or adds reactions: one that fits (see [`reactions::pick`]), suggested to the
    /// owner, or added to the message through Work IQ with `poster` once the reply was
    /// posted. A reaction Work IQ refuses (HTTP 403) turns into a suggestion, and the stand-in
    /// only suggests from then on, saying so once (see [`Decider::reactions_refused`]); one
    /// that fails otherwise is a suggestion too, and isn't retried. Returns the entry with the
    /// reaction, or as it is without one.
    async fn react(
        &self,
        profile: &Profile,
        standin: &StandIn,
        asked: &Asked,
        judged: &Judgment,
        entry: Entry,
        poster: &Poster<'_>,
    ) -> Result<Entry> {
        let set = place_of(standin, asked).reactions;
        if !asked.mentioned || set == Reactions::Off {
            return Ok(entry);
        }
        let Some((emoji, why)) = reactions::pick(&asked.text, judged.decision) else {
            return Ok(entry);
        };
        let reacted = match (standin.reactions_now(set), standin.reactions_refused) {
            (Reactions::Off, _) => return Ok(entry),
            (Reactions::Suggest, Some(refused)) if set == Reactions::React => Reacted::NotAdded {
                why: format!(
                    "Work IQ refused a reaction {}, so the stand-in only suggests them until \
                     you set a place to react again",
                    log::time(u64::try_from(refused).unwrap_or_default())
                ),
            },
            (Reactions::Suggest, _) => Reacted::Suggested,
            (Reactions::React, _) => match &entry.posting {
                Some(Posting::Posted { .. }) => {
                    let now = poster.clock.now().timestamp();
                    match post_reaction(poster.client, asked, emoji).await {
                        Ok(()) => Reacted::Added {
                            at: u64::try_from(now).unwrap_or_default(),
                        },
                        Err(not_posted) if not_posted.refused() => {
                            self.reactions_refused(profile, now);
                            Reacted::NotAdded {
                                why: format!(
                                    "Work IQ refused it ({}), so the stand-in only suggests \
                                     reactions until you set a place to react again",
                                    not_posted.failure.describe()
                                ),
                            }
                        }
                        Err(not_posted) => Reacted::NotAdded {
                            why: not_posted.describe(),
                        },
                    }
                }
                Some(Posting::Failed { .. }) => Reacted::NotAdded {
                    why: "its reply wasn't posted".to_owned(),
                },
                Some(Posting::DryRun) | None => Reacted::NotAdded {
                    why: "Teams replies are off: a dry run adds no reaction".to_owned(),
                },
                Some(Posting::Practice) => Reacted::NotAdded {
                    why: "the stand-in practices there: it posts nothing, nor reacts".to_owned(),
                },
            },
        };
        let reaction = Reaction {
            emoji,
            why,
            reacted,
            dismissed: None,
        };
        log::record_reaction(profile, &entry.id, reaction)
    }

    /// Notes, at `now`, that the tenant's Work IQ refused a reaction (HTTP 403), so the
    /// stand-in only suggests reactions from then on, and says so once, with what the admin
    /// must allow and how to try again.
    fn reactions_refused(&self, profile: &Profile, now: i64) {
        let noted = StandIn::update(&profile.standin_path(), |standin| {
            standin.reactions_refused = Some(now);
            Ok(())
        });
        let line = match noted {
            Ok(_) => format!(
                "stand-in: the tenant's Work IQ refused a reaction (HTTP 403), so where a place \
                 reacts automatically, the stand-in only suggests reactions, in Waiting for you \
                 and the log. Your admin must allow Work IQ's do_action for setReaction; then \
                 set a place to react again: proofkin standin place set <place> --reactions \
                 react --profile {}",
                profile.name
            ),
            Err(e) => format!(
                "stand-in: the tenant's Work IQ refused a reaction (HTTP 403), and noting it \
                 failed: {e:#}"
            ),
        };
        (self.log)(&line);
    }

    /// Turns Teams replies off, noting when, after the tenant's Work IQ refused a reply at
    /// `now` (HTTP 403), and logs what the admin must allow.
    fn refused(&self, profile: &Profile, now: i64) {
        let turned_off = StandIn::update(&profile.standin_path(), |standin| {
            standin.teams_replies = false;
            standin.teams_replies_refused = Some(now);
            Ok(())
        });
        let line = match turned_off {
            Ok(_) => format!(
                "stand-in: the tenant's Work IQ refused a reply (HTTP 403), so Teams replies \
                 are off and the stand-in is back to a dry run. Your admin must allow Work IQ's \
                 do_action and create_entity; then: proofkin standin teams replies on \
                 --profile {}",
                profile.name
            ),
            Err(e) => format!(
                "stand-in: the tenant's Work IQ refused a reply (HTTP 403), and turning Teams \
                 replies off failed: {e:#}"
            ),
        };
        (self.log)(&line);
    }
}

/// How the stand-in listens where `asked` was asked, as `standin` says now: in its chat, or
/// in its channel of its thread's team.
fn listening_of(standin: &StandIn, asked: &Asked) -> Listen {
    match &asked.thread {
        Some(thread) => standin.listening_in_channel(&thread.team, &asked.chat),
        None => standin.listening_in_chat(&asked.chat, asked.kind),
    }
}

/// How the stand-in answers where `asked` was asked, as `standin` says now (see [`Place`]):
/// in its chat, or in its channel of its thread's team, for a question that mentions the
/// owner or not.
fn place_of(standin: &StandIn, asked: &Asked) -> Place {
    let place = match &asked.thread {
        Some(thread) => standin.place_in_channel(&thread.team, &asked.chat),
        None => standin.place_in_chat(&asked.chat, asked.kind),
    };
    Place {
        mentioned: asked.mentioned,
        ..place
    }
}

/// Why the stand-in holds a reply to the question `asked` instead of posting it at `now`, if
/// it does: it was turned off, or turned off or paused where the question was asked, the owner
/// is back and it answers there only while they are away, or a rule for posting holds it, the
/// Rule of Two among them, by the settings now, for `judged`, an answer decided while its place
/// practiced (see [`StandIn::held_now`]). A reply to an asker outside the owner's organization,
/// or where people outside it can read it (see [`Asked::outsiders`]), is posted only while
/// Outlook automatic replies are confirmed to go to everyone outside it.
fn held(
    profile: &Profile,
    standin: &StandIn,
    owner: &Owner,
    asked: &Asked,
    judged: &Judgment,
    external_allowed_at: Option<i64>,
    now: i64,
) -> Option<String> {
    if !standin.enabled {
        return Some("the stand-in was turned off before the reply was posted".to_owned());
    }
    let place = place_of(standin, asked);
    if place.status == PlaceStatus::Paused {
        return Some(
            "you paused the stand-in where the question was asked before the reply was posted"
                .to_owned(),
        );
    }
    let listen = listening_of(standin, asked);
    if listen.mode == Mode::Off {
        return Some(
            "you turned the stand-in off where the question was asked before the reply was \
             posted"
                .to_owned(),
        );
    }
    if let Some(why) = standin.held_now(judged, &place) {
        return Some(why);
    }
    let state = match standin.away {
        Away::Auto => away::State::load(&away::path(profile)).unwrap_or_default(),
        _ => away::State::default(),
    };
    if !Absence::at(standin.away, &state, now, &chrono::Utc).away && !listen.always() {
        return Some("you were back before the reply was posted".to_owned());
    }
    if let Err(e) = standin.teams_release(profile) {
        return Some(super::super::brief_error(&e));
    }
    let Some(tenant) = owner.organization.as_deref() else {
        return Some("your Teams organization isn't known".to_owned());
    };
    let external_allowed =
        external_allowed_at.is_some_and(|read| (0..away::READ_EVERY_SECS).contains(&(now - read)));
    if external_allowed {
        return None;
    }
    let not_confirmed = "your Outlook automatic replies aren't confirmed to allow replies to \
                         everyone outside your organization";
    if !asked.question().asker.in_organization(tenant) {
        return Some(not_confirmed.to_owned());
    }
    // Where people outside the organization can read it, it is held as for an asker outside it.
    let outsiders = asked.outsiders?;
    Some(format!("{}, and {not_confirmed}", outsiders.describe()))
}

/// Why a reply wasn't posted, and whether it may have been all the same: Work IQ answered a
/// server error, or the call timed out, after Teams may have taken it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotPosted {
    pub failure: Failure,
    pub uncertain: bool,
}

impl NotPosted {
    fn of(failure: Failure) -> Self {
        let uncertain = matches!(failure, Failure::Status(500..));
        Self { failure, uncertain }
    }

    /// Whether the tenant's Work IQ refused the post (HTTP 403).
    pub(in crate::standin) fn refused(self) -> bool {
        matches!(self.failure, Failure::Policy | Failure::Status(403))
    }

    /// Why, in words, as the log keeps it: never what Work IQ said.
    pub fn describe(self) -> String {
        let mut text = self.failure.describe();
        if self.uncertain {
            text.push_str(", so the reply may or may not have been posted");
        }
        text.push_str("; it isn't retried");
        text
    }
}

/// Posts `reply` for the question `asked`, through `client`, on the stand-in's own budget: in
/// a chat, quoting the question, with Work IQ's `do_action`
/// `/chats/{chatId}/messages/replyWithQuote`; in a watched channel, in the question's thread,
/// with `create_entity` `/teams/{teamId}/channels/{channelId}/messages/{messageId}/replies`
/// (see [`channels::reply_in_thread`]). The only code that posts the stand-in's replies in
/// Teams, and only a [`Reply`], which carries the label (see [`StandIn::reply`]), where the
/// question was asked, always as Teams HTML (#2825): `html`, when the writing step wrote it
/// and the sanitizer let it through (see [`StandIn::write`]), else the reply's text as simple
/// HTML, its paragraphs and line breaks kept (see [`teams_html::template_html`]). It is sent
/// once and never retried. Returns the posted message's ID; Work IQ's answer is never kept
/// otherwise.
pub async fn post_reply(
    client: Option<&Client>,
    asked: &Asked,
    reply: &Reply,
    html: Option<&str>,
) -> Result<String, NotPosted> {
    let context = CallContext::local(Purpose::StandIn);
    let body = match html {
        Some(html) => html_body(html),
        None => html_body(&teams_html::template_html(reply.text())),
    };
    let Some(thread) = &asked.thread else {
        return post_quoting(client, &context, &asked.chat, &asked.id, body).await;
    };
    post_in_thread(client, &context, &asked.chat, thread, body).await
}

/// A message's body of Teams HTML `html`, sanitized already, as Teams gets it.
fn html_body(html: &str) -> Value {
    json!({ "contentType": "html", "content": html })
}

/// A message's body of plain text `text`, as Teams gets it.
fn plain(text: &str) -> Value {
    json!({ "contentType": "text", "content": text })
}

/// Posts the owner's own answer `text` where `to` says, as [`post_reply`] posts a reply: in a
/// chat, quoting the question; in a watched channel, in the question's thread. But as a
/// command the owner gives (on the profile's budget), with `text`'s words as they are: the
/// owner's words carry no label, and one that started from the model's draft has it in `text`
/// already (see [`super::super::answers`]). It goes as Teams HTML (#2825): `html`, sanitized
/// already, when the caller has it (a held draft's, see [`super::super::drafts::send`]), else
/// `text` read as Markdown and sanitized (see [`teams_html::from_markdown`]); in plain text
/// only when that leaves nothing. It is sent once and never retried.
/// Returns the posted message's ID.
pub(in crate::standin) async fn post_owner_answer(
    client: Option<&Client>,
    to: &SendTo,
    text: &str,
    html: Option<&str>,
) -> Result<String, NotPosted> {
    let context = CallContext::command();
    let body = match html {
        Some(html) => html_body(html),
        None => match teams_html::from_markdown(text) {
            Some(nodes) => html_body(&teams_html::html(&nodes)),
            None => {
                eprintln!("stand-in: the owner's answer had no HTML left, so it goes as text");
                plain(text)
            }
        },
    };
    match to {
        SendTo::Chat { chat, message, .. } => {
            post_quoting(client, &context, chat, message, body).await
        }
        SendTo::Thread {
            channel, thread, ..
        } => post_in_thread(client, &context, channel, thread, body).await,
    }
}

/// Adds `emoji` to the message of the question `asked`, through `client`, on the stand-in's
/// own budget, with Graph's `setReaction` through Work IQ's `do_action` (see
/// [`reactions::set_reaction`]): in its chat, or in its channel's thread. It is sent once and
/// never retried.
pub(super) async fn post_reaction(
    client: Option<&Client>,
    asked: &Asked,
    emoji: Emoji,
) -> Result<(), NotPosted> {
    let client = client.ok_or(NotPosted::of(Failure::Connect))?;
    let context = CallContext::local(Purpose::StandIn);
    let change = reactions::set_reaction(&asked.chat, asked.thread.as_ref(), &asked.id, emoji)
        .ok_or(NotPosted::of(Failure::Failed))?;
    post_change(client, &context, &change).await.map(|_| ())
}

/// Adds `emoji` to the message `message` in the chat `chat`, or in `thread` of the channel
/// `chat`, as [`post_reaction`] adds one, but as a command the owner gives (on the profile's
/// budget): their choice to react to a question in the queue instead of replying (see
/// [`super::super::answers::react`]). It is sent once and never retried.
pub(in crate::standin) async fn post_owner_reaction(
    client: Option<&Client>,
    chat: &str,
    thread: Option<&Thread>,
    message: &str,
    emoji: Emoji,
) -> Result<(), NotPosted> {
    let client = client.ok_or(NotPosted::of(Failure::Connect))?;
    let change = reactions::set_reaction(chat, thread, message, emoji)
        .ok_or(NotPosted::of(Failure::Failed))?;
    post_change(client, &CallContext::command(), &change)
        .await
        .map(|_| ())
}

/// Posts `body` in `thread` of the channel `channel`, with Work IQ's `create_entity`
/// `/teams/{teamId}/channels/{channelId}/messages/{messageId}/replies` through `client`, in
/// `context` (see [`channels::reply_in_thread`]). It is sent once and never retried. Returns
/// the posted message's ID.
async fn post_in_thread(
    client: Option<&Client>,
    context: &CallContext,
    channel: &str,
    thread: &Thread,
    body: Value,
) -> Result<String, NotPosted> {
    let client = client.ok_or(NotPosted::of(Failure::Connect))?;
    let change =
        channels::reply_in_thread(channel, thread, body).ok_or(NotPosted::of(Failure::Failed))?;
    post_change(client, context, &change).await
}

/// Posts `body` in the chat `chat`, quoting its message `message`, with Work IQ's `do_action`
/// `/chats/{chatId}/messages/replyWithQuote` through `client`, in `context`. It is sent once
/// and never retried. Returns the posted message's ID.
async fn post_quoting(
    client: Option<&Client>,
    context: &CallContext,
    chat: &str,
    message: &str,
    body: Value,
) -> Result<String, NotPosted> {
    let client = client.ok_or(NotPosted::of(Failure::Connect))?;
    check_chat_id(chat).map_err(|_| NotPosted::of(Failure::Failed))?;
    let change = reply_with_quote(chat, message, body);
    post_change(client, context, &change).await
}

/// Validates and sends a reply change once, returning the posted message's ID.
async fn post_change(
    client: &Client,
    context: &CallContext,
    change: &Change,
) -> Result<String, NotPosted> {
    changes::check(change).map_err(|_| NotPosted::of(Failure::Failed))?;
    let result = client
        .call_tool_in(context, &change.tool, change.arguments())
        .await
        .map_err(|e| {
            let uncertain = e
                .downcast_ref::<WorkIqError>()
                .is_some_and(|e| e.class == Class::UncertainChange);
            let not_posted = NotPosted::of(Failure::of(&e));
            NotPosted {
                uncertain: not_posted.uncertain || uncertain,
                ..not_posted
            }
        })?;
    let (answer, status) = result.answer_with_status();
    let status = status.or_else(|| {
        number(answer.pointer("/results/0/statusCode"))
            .map(|status| u16::try_from(status).unwrap_or(u16::MAX))
    });
    if let Some(status @ 400..) = status {
        return Err(NotPosted::of(Failure::Status(status)));
    }
    let id = ["/id", "/data/id", "/results/0/data/id", "/results/0/id"]
        .iter()
        .find_map(|pointer| answer.pointer(pointer).and_then(Value::as_str))
        .filter(|id| !id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control));
    Ok(id.map_or_else(|| NO_ID.to_owned(), str::to_owned))
}

/// The `do_action` call that posts `body` (its `contentType` and `content`) in the chat
/// `chat`, quoting its message `message`.
fn reply_with_quote(chat: &str, message: &str, body: Value) -> Change {
    Change {
        tool: changes::ACTION_TOOL.to_owned(),
        path: format!("/chats/{chat}/messages/replyWithQuote"),
        body: Some(json!({
            "messageIds": [message],
            "replyMessage": { "body": body },
        })),
        if_match: None,
    }
}

#[async_trait::async_trait]
impl Decide for Decider {
    async fn decide(
        &self,
        owner: &str,
        questions: &[Asked],
        absence: &Absence,
        poster: &Poster<'_>,
    ) -> Result<()> {
        let profile = self.profile.reload()?;
        let owner = owner_in_teams(&profile, owner);
        for asked in questions {
            self.one(&profile, &owner, asked, absence, poster).await?;
        }
        Ok(())
    }
}

/// The owner of `profile` (see [`Owner::of`]) as Teams knows them: their Teams user ID `id`
/// is theirs too, and their organization is their Work IQ account's tenant, which senders in
/// Teams must be in. Without a tenant, it isn't known, and no sender counts as in it.
fn owner_in_teams(profile: &Profile, id: &str) -> Owner {
    let mut owner = Owner::of(profile);
    owner.ids.push(id.to_owned());
    owner.organization = audience::tenant(profile);
    owner
}

/// What the agent logs about a decision logged as `entry` on the question `asked`: the kind of
/// decision, its rule, whether it replied (posted, with the message's ID, failed and why, or a
/// dry run), the reaction it added or suggested, if any, and the entry's ID, never the
/// question, the reply, the asker or why.
fn decided(entry: &Entry, asked: &Asked) -> String {
    let mut reply = match &entry.posting {
        Some(posting @ Posting::Failed { .. }) => {
            format!("{}; it waits in your queue", posting.describe())
        }
        Some(posting @ Posting::Practice) if entry.practice.is_some() => format!(
            "{}; its answer waits in your queue for you to grade",
            posting.describe()
        ),
        Some(posting) => posting.describe(),
        None => "no reply".to_owned(),
    };
    if let Some(reaction) = &entry.reaction {
        let emoji = reaction.emoji.character();
        match reaction.reacted {
            Reacted::Added { .. } => reply.push_str(&format!("; reacted {emoji}")),
            _ => reply.push_str(&format!("; suggests reacting {emoji}")),
        }
    }
    let place = match asked.thread {
        Some(_) => "a watched Teams channel",
        None => "a Teams chat",
    };
    format!(
        "stand-in: decided on a question to you in {place}: {} (rule {}); {reply} (log entry \
         {})",
        entry.decision.name(),
        entry.rule,
        entry.id
    )
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use serde_json::json;

    use super::super::tests::{
        ADELE, Alice, GROUP, MEETING, MEGAN, NoWait, ONE, OWNER, PRIVATE, QUESTION, adele, busy,
        chat, colleagues, iso, list, megan, message, ms, ok, refused, user, utc,
    };
    use super::*;
    use crate::standin::Tone;
    use crate::standin::answers::{self, Answer};
    use crate::standin::listening::{ChatType, ListenedChat};
    use crate::workiq::audit::Audit;
    use crate::workiq::changes::ACTION_TOOL as ACTION;
    use crate::workiq::client::FixedToken;

    /// Each question in the stand-in's log `entries`: its ID, the decision, the rule, and
    /// whether it is a reply the dry run didn't post.
    fn decisions(entries: &[Entry]) -> Vec<(&str, Decision, u8, bool)> {
        entries
            .iter()
            .map(|entry| {
                let id = entry.question_id.as_deref().unwrap_or_default();
                let dry_run = entry.posting == Some(Posting::DryRun);
                (id, entry.decision, entry.rule, dry_run)
            })
            .collect()
    }

    fn guest_asks<Tz: TimeZone>(alice: &Alice<Tz>, id: &str, at: &str) {
        let guest_chat = "19:guest_alice@unq.gbl.spaces";
        let guest_chats = vec![chat(guest_chat, "oneOnOne", at, None)];
        alice.serve(CHATS, list(guest_chats, None));
        let mut guest = user("9e570000-0000-4000-8000-000000009e57", "Guest");
        guest["user"]["tenantId"] = json!("f00d0000-0000-4000-8000-00000000f00d");
        let text = format!("<p>{QUESTION} Can you send me the contract?</p>");
        let asked = message(id, guest, at, &text, &[]);
        alice.serve(&newest_sent(guest_chat), list(vec![asked], None));
    }

    #[tokio::test]
    async fn each_question_is_decided_as_a_dry_run_that_would_reply_and_posts_nothing() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // The question she read is skipped before the rules. The model routes the others to
        // payments-release, answers them and checks each answer: replies the dry run doesn't
        // post.
        let entries = alice.entries();
        assert_eq!(
            decisions(&entries),
            [
                ("one-1", Decision::Skip, 0, false),
                ("one-2", Decision::Answer, 8, true),
                ("group-1", Decision::Answer, 8, true),
                ("meeting-2", Decision::Answer, 8, true),
            ]
        );
        // The model routes, answers and checks each, then the writing step writes each reply:
        // Alice's model writes none, so the template replies go.
        assert_eq!(alice.asked(), 12);
        let read = &entries[0];
        assert_eq!((read.reason.as_str(), read.reply.as_ref()), (READ, None));
        let answered = &entries[1];
        let asker = log::Who {
            id: ADELE.to_owned(),
            name: "Adele Vance".to_owned(),
        };
        assert_eq!((&answered.asker, answered.chat.as_str()), (&asker, ONE));
        assert_eq!(answered.at, utc("2026-12-15 09:01") as u64);
        assert_eq!(
            answered.question,
            "QUESTION-TEXT When does the payments release ship?"
        );
        assert_eq!(answered.topic.as_deref(), Some("payments-release"));
        let reply = answered.reply.as_deref().unwrap();
        assert!(reply.starts_with("Alice Smith's stand-in (AI)"), "{reply}");
        assert!(reply.contains("4 June"), "{reply}");
        let shown = answered.describe();
        assert!(
            shown.contains("posting   dry run: would reply, nothing was posted"),
            "{shown}"
        );

        // A guest from another tenant gets the take-a-message reply from the rules alone: the
        // model only writes it.
        guest_asks(&alice, "guest-1", "2026-12-15 09:03");
        alice.at("2026-12-15 09:04").await;
        let entries = alice.entries();
        let taken = ("guest-1", Decision::TakeMessage, 6, true);
        assert_eq!(decisions(&entries)[4], taken);
        assert_eq!(alice.asked(), 13);
        let now = utc("2026-12-15 09:04") as u64;
        let queue = log::queue(&alice.profile, now).unwrap();
        let queued: Vec<&str> = queue.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(queued, [entries[4].id.as_str()]);

        // The agent's log says what was decided, never the question, the asker or why.
        let decided = |n: usize, what: &str| {
            format!(
                "stand-in: decided on a question to you in a Teams chat: {what} (log entry {})",
                entries[n].id
            )
        };
        let would = "dry run: would reply, nothing was posted";
        assert_eq!(
            alice.decided(),
            [
                decided(0, "skip (rule 0); no reply"),
                decided(1, &format!("answer (rule 8); {would}")),
                decided(2, &format!("answer (rule 8); {would}")),
                decided(3, &format!("answer (rule 8); {would}")),
                decided(4, &format!("take-message (rule 6); {would}")),
            ]
        );

        // Nothing is posted: every Work IQ call was a fetch, which only reads.
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let calls = crate::workiq::audit::read(&audit).unwrap();
        assert!(!calls.is_empty());
        assert!(calls.iter().all(|call| call.tool == "fetch"));
    }

    /// The IDs of the questions in the stand-in's log `entries`.
    fn question_ids(entries: &[Entry]) -> Vec<String> {
        let id = |entry: &Entry| entry.question_id.clone().unwrap_or_default();
        entries.iter().map(id).collect()
    }

    #[tokio::test]
    async fn each_question_is_decided_once_across_polls_and_restarts() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);

        // The agent stops after deciding on two questions, before saving the checkpoints.
        *alice.recorder.fails_after.lock().unwrap() = Some(2);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(question_ids(&alice.entries()), ["one-1", "one-2"]);
        // Routing, the answer, its check and the writing step of its reply.
        assert_eq!(alice.asked(), 4);
        assert_eq!(alice.decided().len(), 2);
        let since = ms("2026-12-15 09:00");
        assert_eq!(alice.kept(), Some(json!({ "since": since })));
        assert_eq!(
            alice.logged().last().unwrap(),
            "stand-in: the agent stopped; the new messages in your Teams chats are read again \
             at the next poll"
        );
        assert_eq!(alice.found().concat().len(), 4);

        // Started again, it reads the same questions, but decides only on the two it hadn't.
        *alice.recorder.fails_after.lock().unwrap() = None;
        alice.restart();
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.found().concat().len(), 4);
        let all = ["one-1", "one-2", "group-1", "meeting-2"];
        assert_eq!(question_ids(&alice.entries()), all);
        assert_eq!(alice.asked(), 12);
        assert_eq!(alice.decided().len(), 2);
        assert!(alice.kept().unwrap()["chats"].get(ONE).is_some());

        // Later polls, and another restart, decide on none of them again.
        alice.at("2026-12-15 09:06").await;
        alice.restart();
        alice.at("2026-12-15 09:08").await;
        assert!(alice.found().is_empty());
        assert_eq!(question_ids(&alice.entries()), all);
        assert_eq!(alice.asked(), 12);
        assert!(alice.decided().is_empty());
    }

    /// The posting of each question in the stand-in's log `entries`: its ID and posting.
    fn postings(entries: &[Entry]) -> Vec<(String, Option<Posting>)> {
        let id = |entry: &Entry| entry.question_id.clone().unwrap_or_default();
        entries
            .iter()
            .map(|entry| (id(entry), entry.posting.clone()))
            .collect()
    }

    /// A new question from Adele in the 1:1 chat at `at`, after the busy chats (see [`busy`]).
    fn adele_asks_again<Tz: TimeZone>(alice: &Alice<Tz>, id: &str, at: &str) {
        let chats = vec![chat(ONE, "oneOnOne", at, None)];
        alice.serve(CHATS, list(chats, None));
        let text = format!("<p>{QUESTION} And the release after that?</p>");
        let asked = message(id, adele(), at, &text, &[]);
        alice.serve(&newest_sent(ONE), list(vec![asked], None));
    }

    /// The Work IQ tools called so far, in the order of the audit file.
    fn tools(alice: &Alice<FixedOffset>) -> Vec<String> {
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let calls = crate::workiq::audit::read(&audit).unwrap();
        calls.into_iter().map(|call| call.tool).collect()
    }

    #[tokio::test]
    async fn replies_are_posted_quoting_the_question_with_the_label_once_within_the_limits() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.change(|standin| {
            standin.limits.replies_per_asker_per_day = Some(1);
            Ok(())
        });
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // Adele's question and Megan's first get their replies, each posted once in its own
        // chat, quoting the question, labeled, as simple Teams HTML (#2825). Megan's second
        // reaches her daily limit of one reply.
        let posts = alice.posts();
        assert_eq!(posts.len(), 2);
        for (post, (chat, question)) in posts.iter().zip([(ONE, "one-2"), (GROUP, "group-1")]) {
            let url = format!("/chats/{chat}/messages/replyWithQuote");
            assert_eq!(post["actionUrl"], json!(url));
            let body = &post["jsonBody"];
            assert_eq!(body["messageIds"], json!([question]));
            let reply = &body["replyMessage"]["body"];
            assert_eq!(reply["contentType"], "html");
            let text = reply["content"].as_str().unwrap();
            assert!(text.starts_with("<p>Alice Smith's stand-in (AI)"), "{text}");
            assert!(text.contains("4 June"), "{text}");
            assert!(!text.contains(QUESTION), "{text}");
        }
        let entries = alice.entries();
        let posted = |n: usize| Posting::Posted {
            at: utc("2026-12-15 09:02") as u64,
            id: format!("reply-{n}"),
        };
        assert_eq!(
            postings(&entries),
            [
                ("one-1".to_owned(), None),
                ("one-2".to_owned(), Some(posted(1))),
                ("group-1".to_owned(), Some(posted(2))),
                ("meeting-2".to_owned(), None),
            ]
        );
        let content = posts[0]["jsonBody"]["replyMessage"]["body"]["content"].as_str();
        let reply = entries[1].reply.as_deref().unwrap();
        assert_eq!(Some(teams_html::template_html(reply)).as_deref(), content);
        // The template reply as simple HTML: a paragraph each, its lines apart by <br>.
        let content = content.unwrap();
        assert!(
            content.starts_with("<p>Alice Smith's stand-in (AI)</p><p>")
                && content.contains(" source<br>Sources: ")
                && !content.contains('\n'),
            "{content}"
        );
        let limited = &entries[3];
        assert_eq!((limited.decision, limited.rule), (Decision::Skip, 4));
        assert!(
            limited.reason.contains("the daily limit is 1"),
            "{}",
            limited.reason
        );

        // The agent's log says what was decided and posted, never the question or the reply.
        let decided = |n: usize, what: &str| {
            format!(
                "stand-in: decided on a question to you in a Teams chat: {what} (log entry {})",
                entries[n].id
            )
        };
        let at = "2026-12-15 09:02 UTC";
        assert_eq!(
            alice.decided(),
            [
                decided(0, "skip (rule 0); no reply"),
                decided(
                    1,
                    &format!("answer (rule 8); posted {at} (message reply-1)")
                ),
                decided(
                    2,
                    &format!("answer (rule 8); posted {at} (message reply-2)")
                ),
                decided(3, "skip (rule 4); no reply"),
            ]
        );
        let logged = alice.logged();
        assert!(logged[0].ends_with(POSTS), "{}", logged[0]);
        assert!(logged[1].ends_with(POSTS), "{}", logged[1]);

        // After a restart, the limits still count the replies in the log: Adele's chat is in
        // its cooldown, and Megan has had her reply for the day.
        alice.restart();
        adele_asks_again(&alice, "one-7", "2026-12-15 09:05");
        alice.at("2026-12-15 09:06").await;
        let group = vec![chat(GROUP, "group", "2026-12-15 09:30", None)];
        alice.serve(CHATS, list(group, None));
        let text = format!("<p><at id=\"0\">Alice</at> {QUESTION} and the build?</p>");
        let again = message("group-4", megan(), "2026-12-15 09:30", &text, &[OWNER]);
        alice.serve(&newest_sent(GROUP), list(vec![again], None));
        alice.restart();
        alice.at("2026-12-15 09:32").await;
        let entries = alice.entries();
        let later: Vec<(&str, Decision, u8)> = entries[4..]
            .iter()
            .map(|entry| {
                let id = entry.question_id.as_deref().unwrap_or_default();
                (id, entry.decision, entry.rule)
            })
            .collect();
        assert_eq!(
            later,
            [("one-7", Decision::Skip, 4), ("group-4", Decision::Skip, 4)]
        );
        assert!(
            entries[4].reason.contains("cooldown"),
            "{}",
            entries[4].reason
        );
        assert!(
            entries[5].reason.contains("the daily limit is 1"),
            "{}",
            entries[5].reason
        );

        // Nothing is posted again: one reply per question, across polls and restarts.
        alice.at("2026-12-15 09:34").await;
        alice.restart();
        alice.at("2026-12-15 09:36").await;
        assert_eq!(alice.posts().len(), 2);
        assert_eq!(alice.entries().len(), 6);
        let tools = tools(&alice);
        assert_eq!(tools.iter().filter(|tool| *tool == ACTION).count(), 2);

        // The audit file and the agent's log never keep the questions or the replies.
        let audit = alice.audit();
        let lines = [alice.logged(), alice.decided()].concat();
        for text in [QUESTION, "4 June"] {
            assert!(!audit.contains(text), "{audit}");
            assert!(lines.iter().all(|line| !line.contains(text)), "{lines:?}");
        }
    }

    #[tokio::test]
    async fn external_teams_replies_require_outlook_permission_and_a_known_tenant() {
        let start = utc("2026-12-15 09:00");
        let end = utc("2026-12-16 17:00");
        let now = utc("2026-12-15 09:02");
        for (audience, known_tenant, allowed) in [
            (Some("none"), true, false),
            (Some("contactsOnly"), true, false),
            (None, true, false),
            (Some("all"), true, true),
            (Some("all"), false, false),
        ] {
            let mut alice = Alice::new();
            alice.set(true, Away::Auto);
            away::State {
                read: Some(away::LastRead {
                    at: start,
                    replies: Replies::Scheduled { start, end },
                }),
                ..away::State::default()
            }
            .save(&away::path(&alice.profile))
            .unwrap();
            alice.with_agent(true);
            if !known_tenant {
                alice
                    .profile
                    .config
                    .workiq
                    .as_mut()
                    .unwrap()
                    .tenant_id
                    .clear();
                alice.profile.save().unwrap();
            }
            alice.external_audience(audience);
            guest_asks(&alice, "guest-1", "2026-12-15 09:01");
            alice.at_unix(now).await;

            let entries = alice.entries();
            assert_eq!(
                decisions(&entries),
                [("guest-1", Decision::TakeMessage, 6, false)]
            );
            // The rules decided: the model only wrote the reply.
            assert_eq!(alice.asked(), 1);
            let entry = &entries[0];
            let reply = entry.reply.as_deref().unwrap();
            assert!(reply.contains("out until Dec 16"), "{reply}");
            let posts = alice.posts();
            assert_eq!(
                posts.len(),
                usize::from(allowed),
                "{audience:?}, {known_tenant}"
            );
            if allowed {
                assert!(matches!(entry.posting, Some(Posting::Posted { .. })));
                let content = &posts[0]["jsonBody"]["replyMessage"]["body"]["content"];
                let html = teams_html::template_html(reply);
                assert_eq!(content.as_str(), Some(html.as_str()));
            } else {
                let Some(Posting::Failed { error, .. }) = &entry.posting else {
                    panic!("expected a held reply, got {:?}", entry.posting);
                };
                let reason = if known_tenant {
                    "Outlook automatic replies"
                } else {
                    "Teams organization isn't known"
                };
                assert!(
                    error.starts_with("not posted: ") && error.contains(reason),
                    "{error}"
                );
                let queue = log::queue(&alice.profile, now as u64).unwrap();
                assert_eq!(question_ids(&queue), ["guest-1"]);
            }
        }
    }

    #[tokio::test]
    async fn external_teams_replies_use_the_refreshed_outlook_setting() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.external_audience(Some("none"));
        alice.at("2026-12-15 09:00").await;

        for (audience, id, sent, polled, posts) in [
            ("none", "guest-1", "09:01", "09:02", 0),
            ("all", "guest-2", "09:14", "09:15", 1),
            ("none", "guest-3", "09:29", "09:30", 1),
        ] {
            alice.external_audience(Some(audience));
            guest_asks(&alice, id, &format!("2026-12-15 {sent}"));
            alice.at(&format!("2026-12-15 {polled}")).await;
            assert_eq!(alice.posts().len(), posts, "{id}, {audience}");
        }
        let entries = alice.entries();
        assert_eq!(question_ids(&entries), ["guest-1", "guest-2", "guest-3"]);
        assert!(matches!(entries[0].posting, Some(Posting::Failed { .. })));
        assert!(matches!(entries[1].posting, Some(Posting::Posted { .. })));
        assert!(matches!(entries[2].posting, Some(Posting::Failed { .. })));
    }

    #[tokio::test]
    async fn nothing_is_posted_while_replies_are_off_or_once_the_owner_is_back() {
        let mut alice = Alice::new();
        // With an agent release that could post, but Teams replies off: a dry run.
        alice.with_agent(false);
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        assert!(alice.posts().is_empty());
        let entries = alice.entries();
        let dry_runs = entries
            .iter()
            .filter(|e| e.posting == Some(Posting::DryRun));
        assert_eq!(dry_runs.count(), 3);
        assert!(alice.logged().iter().all(|line| line.ends_with(DRY_RUN)));

        // On, but the owner comes back while the stand-in decides: the reply isn't posted,
        // and waits in the queue.
        alice.change(|standin| standin.set_teams_replies(&alice.profile, true));
        *alice.recorder.back.lock().unwrap() = true;
        adele_asks_again(&alice, "one-7", "2026-12-15 09:20");
        alice.at("2026-12-15 09:21").await;
        assert!(alice.posts().is_empty());
        let entries = alice.entries();
        let held = &entries[4];
        assert_eq!(held.question_id.as_deref(), Some("one-7"));
        assert_eq!(held.decision, Decision::Answer);
        assert!(held.reply.is_some());
        let at = utc("2026-12-15 09:21") as u64;
        let not_posted = Posting::Failed {
            at,
            error: "not posted: you were back before the reply was posted".to_owned(),
        };
        assert_eq!(held.posting, Some(not_posted));
        let queue = log::queue(&alice.profile, at).unwrap();
        let queued: Vec<&str> = queue.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(queued, [held.id.as_str()]);
        let decided = alice.decided();
        assert!(
            decided.last().unwrap().ends_with(&format!(
                "answer (rule 8); failed 2026-12-15 09:21 UTC: not posted: you were back before \
                 the reply was posted; it waits in your queue (log entry {})",
                held.id
            )),
            "{decided:?}"
        );

        // Back, the watcher polls nothing more, and nothing is ever posted.
        *alice.recorder.back.lock().unwrap() = false;
        let fetches = alice.fetches();
        alice.at("2026-12-15 09:30").await;
        assert_eq!(alice.fetches(), fetches);
        assert!(alice.posts().is_empty());
        assert!(tools(&alice).iter().all(|tool| tool == "fetch"));
    }

    #[tokio::test]
    async fn a_failed_post_is_logged_and_queued_and_never_retried() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        let failed = json!({ "results": [
            { "statusCode": 500, "data": { "error": { "message": PRIVATE } } },
        ]});
        alice.answers_post(Ok(failed));
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // Adele's reply fails; the others are posted.
        assert_eq!(alice.posts().len(), 3);
        let entries = alice.entries();
        let at = utc("2026-12-15 09:02") as u64;
        let error = "Work IQ answered 500, so the reply may or may not have been posted; it \
                     isn't retried";
        let failure = Posting::Failed {
            at,
            error: error.to_owned(),
        };
        assert_eq!(entries[1].posting, Some(failure));
        assert!(matches!(entries[2].posting, Some(Posting::Posted { .. })));
        assert!(matches!(entries[3].posting, Some(Posting::Posted { .. })));
        let decided = alice.decided();
        let expected = format!(
            "stand-in: decided on a question to you in a Teams chat: answer (rule 8); failed \
             2026-12-15 09:02 UTC: {error}; it waits in your queue (log entry {})",
            entries[1].id
        );
        assert_eq!(decided[1], expected);
        assert!(decided.iter().all(|line| !line.contains(PRIVATE)));
        assert!(
            !std::fs::read_to_string(alice.profile.standin_log_path())
                .unwrap()
                .contains(PRIVATE)
        );

        // It waits in the queue until Alice marks it done.
        let queue = log::queue(&alice.profile, at).unwrap();
        let queued: Vec<&str> = queue.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(queued, [entries[1].id.as_str()]);

        // It is never retried, across polls and restarts; Teams replies stay on.
        alice.at("2026-12-15 09:04").await;
        alice.restart();
        alice.at("2026-12-15 09:06").await;
        assert_eq!(alice.posts().len(), 3);
        assert!(alice.decided().is_empty());
        assert!(
            StandIn::load(&alice.profile.standin_path())
                .unwrap()
                .teams_replies
        );

        log::mark_done(&alice.profile, &entries[1].id, at + 60).unwrap();
        assert!(log::queue(&alice.profile, at + 60).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refused_post_turns_teams_replies_off_and_show_says_what_to_allow() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.answers_post(Err(refused(PRIVATE)));
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // The first reply is refused: replies are off, and the others are a dry run.
        assert_eq!(alice.posts().len(), 1);
        let entries = alice.entries();
        let at = utc("2026-12-15 09:02");
        let refusal = Posting::Failed {
            at: at as u64,
            error: "a policy denies the call; it isn't retried".to_owned(),
        };
        assert_eq!(entries[1].posting, Some(refusal));
        assert_eq!(entries[2].posting, Some(Posting::DryRun));
        assert_eq!(entries[3].posting, Some(Posting::DryRun));
        let standin = StandIn::load(&alice.profile.standin_path()).unwrap();
        assert!(!standin.teams_replies);
        assert_eq!(standin.teams_replies_refused, Some(at));
        let shown = standin.describe_teams_replies(&alice.profile);
        assert!(shown.contains("refused a reply"), "{shown}");
        assert!(shown.contains("(HTTP 403)"), "{shown}");
        assert!(shown.contains("do_action and create_entity"), "{shown}");
        assert!(
            shown.ends_with("proofkin standin teams replies on --profile alice"),
            "{shown}"
        );
        let shown = standin.describe(&alice.profile);
        let row = format!(
            "\n  {:<11} off: the tenant's Work IQ refused a reply",
            "teams"
        );
        assert!(shown.contains(&row), "{shown}");
        let decided = alice.decided();
        assert!(
            decided[1].starts_with(
                "stand-in: the tenant's Work IQ refused a reply (HTTP 403), so Teams replies \
                 are off"
            ),
            "{decided:?}"
        );
        assert!(decided.iter().all(|line| !line.contains(PRIVATE)));

        // The next poll is a dry run; turning replies on again forgets the refusal.
        adele_asks_again(&alice, "one-7", "2026-12-15 09:20");
        alice.at("2026-12-15 09:21").await;
        assert_eq!(alice.posts().len(), 1);
        assert!(alice.logged().last().unwrap().ends_with(DRY_RUN));
        let standin = alice.change(|standin| standin.set_teams_replies(&alice.profile, true));
        assert_eq!(standin.teams_replies_refused, None);
    }

    const TEAM: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    /// A channel of the same team that Alice doesn't watch.
    const RANDOM: &str = "19:random9f8e7d@thread.tacv2";

    /// Alice watches the channel Releases of the team Payments, looked up, a standard channel
    /// whose team has only her colleagues as members, and the channel General of the team
    /// Platform, written by hand without its IDs.
    fn watch<Tz: TimeZone>(alice: &Alice<Tz>) {
        let releases = json!({ "id": RELEASES, "membershipType": "standard" });
        alice.serve(&audience::channel_info(TEAM, RELEASES), ok(releases));
        alice.serve(&audience::team_members(TEAM), list(colleagues(), None));
        alice.change(|standin| {
            standin.channels = vec![
                channels::Channel {
                    team: "Payments".to_owned(),
                    team_id: Some(TEAM.to_owned()),
                    channel: "Releases".to_owned(),
                    channel_id: Some(RELEASES.to_owned()),
                    ..channels::Channel::default()
                },
                channels::Channel {
                    team: "Platform".to_owned(),
                    channel: "General".to_owned(),
                    ..channels::Channel::default()
                },
            ];
            Ok(())
        });
    }

    /// The first delta call on Releases: its changes after `since` (see [`utc`]).
    fn first_delta(since: &str) -> String {
        channels::first_delta(TEAM, RELEASES, ms(since))
    }

    /// Microsoft Graph's delta link `token` on the channel `channel`, as Graph gives it.
    fn delta_link(channel: &str, token: &str) -> String {
        format!(
            "https://graph.microsoft.com/v1.0/teams/{TEAM}/channels/{channel}/messages/delta?\
             $deltatoken={token}"
        )
    }

    /// The delta link `token` on Releases, as Proofkin calls and keeps it.
    fn delta_path(token: &str) -> String {
        format!("{}?$deltatoken={token}", channels::delta(TEAM, RELEASES))
    }

    /// A page of changes to Releases, ending with the delta link `token`.
    fn changes(items: Vec<Value>, token: &str) -> Value {
        ok(json!({ "value": items, "@odata.deltaLink": delta_link(RELEASES, token) }))
    }

    /// The replies to the message `root` of Releases.
    fn thread(root: &str) -> String {
        channels::replies(TEAM, RELEASES, root)
    }

    /// A thread's first message from `from`, sent at `at` and last changed at `changed`, in
    /// HTML, @mentioning `mentions`.
    fn root(
        id: &str,
        from: Value,
        at: &str,
        changed: &str,
        html: &str,
        mentions: &[&str],
    ) -> Value {
        let mut root = message(id, from, at, html, mentions);
        root["lastModifiedDateTime"] = json!(iso(changed));
        root
    }

    /// The channel checkpoint of Releases kept: the link and the time.
    fn channel_kept<Tz: TimeZone>(alice: &Alice<Tz>) -> Value {
        alice.kept().unwrap()["channels"][RELEASES].clone()
    }

    #[tokio::test]
    async fn mentions_in_a_watched_channel_are_answered_in_their_threads_once() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        watch(&alice);
        alice.serve(&first_delta("2026-12-15 09:00"), changes(Vec::new(), "t1"));
        alice.at("2026-12-15 09:00").await;

        // The first call reads the changes since she went away, and keeps the delta link.
        assert_eq!(alice.functions(), [first_delta("2026-12-15 09:00")]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            channel_kept(&alice),
            json!({ "link": delta_path("t1"), "at": since })
        );
        assert_eq!(
            alice.logged(),
            [
                "stand-in: you are away, so the agent polls your Teams chats and the watched \
                 channel for questions to you sent since Tue 2026-12-15 10:00: every 2 minutes \
                 in your working hours and every 15 minutes outside them (Teams replies are on: \
                 it posts its replies)"
            ]
        );

        // Megan @mentions Alice in a new thread; Adele in a reply to an older one.
        let private = format!("<p>{PRIVATE}</p>");
        let ask = format!("<p><at id=\"0\">Alice Smith</at> {QUESTION} Is it on track?</p>");
        let again = format!("<p><at id=\"0\">Alice</at> {QUESTION} And the rollback plan?</p>");
        let roots = vec![
            root(
                "1001",
                megan(),
                "2026-12-15 09:01",
                "2026-12-15 09:01",
                &ask,
                &[OWNER],
            ),
            root(
                "1002",
                adele(),
                "2026-12-15 08:30",
                "2026-12-15 09:01:30",
                &private,
                &[OWNER],
            ),
            root(
                "1003",
                adele(),
                "2026-12-15 09:01:10",
                "2026-12-15 09:01:10",
                &private,
                &[],
            ),
        ];
        alice.serve(&delta_path("t1"), changes(roots, "t2"));
        alice.serve(&thread("1001"), list(Vec::new(), None));
        alice.serve(&thread("1003"), list(Vec::new(), None));
        let replies = |newest: Vec<Value>| {
            let older = vec![
                message("2002", megan(), "2026-12-15 09:01:30", &private, &[]),
                message("2001", adele(), "2026-12-15 09:01:20", &again, &[OWNER]),
                message("2000", adele(), "2026-12-15 08:40", &private, &[OWNER]),
            ];
            list([newest, older].concat(), None)
        };
        alice.serve(&thread("1002"), replies(Vec::new()));
        alice.at("2026-12-15 09:02").await;

        // The threads' replies are fetched in one batch, for each thread the delta gave.
        assert_eq!(
            alice.functions(),
            [first_delta("2026-12-15 09:00"), delta_path("t1")]
        );
        let batch = vec![thread("1001"), thread("1002"), thread("1003")];
        assert!(alice.batches().contains(&batch), "{:?}", alice.batches());
        let found = alice.found().concat();
        let questions: Vec<(&str, &str, Option<&str>, ChatKind, bool)> = found
            .iter()
            .map(|asked| {
                let root = asked.thread.as_ref().map(|t| t.root.as_str());
                (
                    asked.id.as_str(),
                    asked.chat.as_str(),
                    root,
                    asked.kind,
                    asked.read,
                )
            })
            .collect();
        assert_eq!(
            questions,
            [
                ("1001", RELEASES, Some("1001"), ChatKind::Channel, false),
                ("2001", RELEASES, Some("1002"), ChatKind::Channel, false),
            ]
        );
        assert!(
            found
                .iter()
                .all(|asked| asked.thread.as_ref().unwrap().team == TEAM)
        );
        assert_eq!(found[0].sender.id, MEGAN);
        assert_eq!(found[0].text, "Alice Smith QUESTION-TEXT Is it on track?");

        // Megan's question gets its reply in its thread, labeled, as simple Teams HTML. Adele's
        // comes in the channel's cooldown, as in a chat.
        let posts = alice.posts();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["parentUrl"], json!(thread("1001")));
        let body = &posts[0]["jsonBody"]["body"];
        assert_eq!(body["contentType"], "html");
        let text = body["content"].as_str().unwrap();
        assert!(text.starts_with("<p>Alice Smith's stand-in (AI)"), "{text}");
        assert!(
            text.contains("4 June") && !text.contains(QUESTION),
            "{text}"
        );
        let entries = alice.entries();
        let posted = |n: usize, at: &str| Posting::Posted {
            at: utc(at) as u64,
            id: format!("reply-{n}"),
        };
        assert_eq!(
            postings(&entries),
            [
                ("1001".to_owned(), Some(posted(1, "2026-12-15 09:02"))),
                ("2001".to_owned(), None),
            ]
        );
        assert_eq!(entries[0].chat, RELEASES);
        assert_eq!((entries[1].decision, entries[1].rule), (Decision::Skip, 4));
        assert!(
            entries[1].reason.contains("cooldown"),
            "{}",
            entries[1].reason
        );
        let decided = |n: usize, what: &str| {
            format!(
                "stand-in: decided on a question to you in a watched Teams channel: {what} (log \
                 entry {})",
                entries[n].id
            )
        };
        assert_eq!(
            alice.decided(),
            [
                decided(
                    0,
                    "answer (rule 8); posted 2026-12-15 09:02 UTC (message reply-1)"
                ),
                decided(1, "skip (rule 4); no reply"),
            ]
        );
        assert_eq!(
            channel_kept(&alice),
            json!({ "link": delta_path("t2"), "at": ms("2026-12-15 09:01:30") })
        );

        // After the cooldown, Adele asks again in the same thread: the reply goes there.
        let roots = vec![root(
            "1002",
            adele(),
            "2026-12-15 08:30",
            "2026-12-15 09:19",
            &private,
            &[OWNER],
        )];
        alice.serve(&delta_path("t2"), changes(roots.clone(), "t3"));
        let newest = message("2003", adele(), "2026-12-15 09:19", &again, &[OWNER]);
        alice.serve(&thread("1002"), replies(vec![newest]));
        alice.at("2026-12-15 09:20").await;
        let ids: Vec<String> = alice.found().concat().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["2003"]);
        let posts = alice.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1]["parentUrl"], json!(thread("1002")));
        assert_eq!(
            postings(&alice.entries())[2],
            ("2003".to_owned(), Some(posted(2, "2026-12-15 09:20")))
        );

        // The same thread changes again, and the agent restarts: nothing is answered twice.
        alice.serve(&delta_path("t3"), changes(roots.clone(), "t4"));
        alice.restart();
        alice.at("2026-12-15 09:22").await;
        alice.serve(&delta_path("t4"), changes(roots, "t5"));
        alice.restart();
        alice.at("2026-12-15 09:24").await;
        assert_eq!(alice.functions().last(), Some(&delta_path("t4")));
        assert!(alice.found().concat().is_empty());
        assert_eq!(alice.posts().len(), 2);
        assert_eq!(alice.entries().len(), 3);
        let tools = tools(&alice);
        assert_eq!(tools.iter().filter(|t| *t == "create_entity").count(), 2);
        assert!(!tools.iter().any(|t| t == ACTION));

        // Neither the checkpoints, the audit file nor the agent's log keep a message.
        let kept = alice.kept().unwrap().to_string();
        let audit = alice.audit();
        let lines = [alice.logged(), alice.decided()].concat().join("\n");
        for text in [QUESTION, PRIVATE, "4 June"] {
            assert!(!kept.contains(text), "{kept}");
            assert!(!lines.contains(text), "{lines}");
        }
        for text in [QUESTION, "4 June"] {
            assert!(!audit.contains(text), "{audit}");
        }
    }

    /// A guest's question in a watched channel, taken while Alice is away, keeps its thread in
    /// the log; her answer from the queue is posted in that thread with `create_entity`, in
    /// her own words without the stand-in's label, on the profile's budget, once, and never as
    /// a `do_action` to a chat.
    #[tokio::test]
    async fn a_channel_question_taken_while_away_is_answered_from_the_queue_in_its_thread() {
        let mut alice = Alice::new();
        watch(&alice);
        let mut guest = user("9e570000-0000-4000-8000-000000009e57", "Guest");
        guest["user"]["tenantId"] = json!("f00d0000-0000-4000-8000-00000000f00d");
        let ask = format!("<p><at id=\"0\">Alice</at> {QUESTION} Can you send the contract?</p>");
        let asked = root(
            "1001",
            guest,
            "2026-12-15 09:00:30",
            "2026-12-15 09:00:30",
            &ask,
            &[OWNER],
        );
        let delta = ok(json!({ "value": [asked] }));
        alice.serve(&first_delta("2026-12-15 09:00"), delta);
        alice.serve(&thread("1001"), list(Vec::new(), None));
        alice.at("2026-12-15 09:00").await;

        let entries = alice.entries();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.decision, Decision::TakeMessage, "{:?}", entry.reasons);
        assert_eq!(entry.chat, RELEASES);
        assert_eq!(entry.team_id.as_deref(), Some(TEAM));
        assert_eq!(entry.root_id.as_deref(), Some("1001"));
        assert!(alice.posts().is_empty(), "a dry run posts nothing");
        let now = utc("2026-12-15 09:30") as u64;
        let queue = log::queue(&alice.profile, now).unwrap();
        assert_eq!(queue.len(), 1);
        let shown = log::describe_queue("alice", &queue);
        let goes = "  send      posts your answer in their question's thread in the channel \
                    \"Releases\" in the team \"Payments\"\n";
        assert!(shown.contains(goes), "{shown}");
        assert!(!shown.contains("send      posts your answer in their question's thread in 19:"));

        let connect = || {
            let audit = Audit::for_profile(&alice.profile).with_clock(alice.clock.clone());
            let tokens = Arc::new(FixedToken("token".to_owned()));
            let client = Client::with_transport(alice.work_iq.clone(), tokens)
                .with_audit(Arc::new(audit))
                .with_sleeper(Arc::new(NoWait));
            Ok::<_, anyhow::Error>(client)
        };
        let words = "Yes: I'll send it on Monday.";
        let sending = Answer {
            text: words.to_owned(),
            send: true,
            save_to: None,
            drafted: false,
        };
        let replied = answers::answer(&alice.profile, &entry.id, &sending, connect, now)
            .await
            .unwrap();

        let posts = alice.posts();
        assert_eq!(
            posts,
            [json!({
                "parentUrl": thread("1001"),
                "jsonBody": {
                    "body": { "contentType": "html", "content": format!("<p>{words}</p>") },
                },
            })]
        );
        let tools = tools(&alice);
        assert_eq!(tools.iter().filter(|t| *t == "create_entity").count(), 1);
        assert!(!tools.iter().any(|t| t == ACTION), "{tools:?}");
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let calls = crate::workiq::audit::read(&audit).unwrap();
        let posted = calls.last().unwrap();
        assert_eq!(
            (posted.tool.as_str(), posted.purpose.as_str()),
            ("create_entity", "command")
        );
        let sent = Posting::Posted {
            at: now,
            id: "reply-1".to_owned(),
        };
        assert_eq!(replied.answers[0].sent, Some(sent));
        assert_eq!(replied.done, Some(now));
        assert!(log::queue(&alice.profile, now).unwrap().is_empty());
        assert!(answers::describe_answered(&replied).starts_with(
            "Sent your answer to Guest in their question's thread in the channel \"Releases\" \
             in the team \"Payments\" (message reply-1).\n"
        ));

        // It was sent once: answering again is refused, and nothing more is posted.
        let again = answers::answer(&alice.profile, &entry.id, &sending, connect, now);
        assert!(again.await.is_err());
        assert_eq!(alice.posts().len(), 1);
    }

    #[tokio::test]
    async fn unwatched_channels_are_never_read_and_the_dry_run_posts_nothing() {
        let mut alice = Alice::new();
        watch(&alice);
        let ask = format!("<p><at id=\"0\">Alice</at> {QUESTION} Is the release on track?</p>");
        let mention = root(
            "1001",
            megan(),
            "2026-12-15 09:00:30",
            "2026-12-15 09:00:30",
            &ask,
            &[OWNER],
        );
        // The delta's next link names another channel: it isn't followed.
        let mut data = json!({ "value": [mention] });
        data["@odata.nextLink"] = json!(delta_link(RANDOM, "next"));
        alice.serve(&first_delta("2026-12-15 09:00"), ok(data));
        alice.serve(&thread("1001"), list(Vec::new(), None));
        let elsewhere = message("9001", megan(), "2026-12-15 09:00", &ask, &[OWNER]);
        let random = format!("/teams/{TEAM}/channels/{RANDOM}/messages/delta?$deltatoken=next");
        alice.serve(&random, ok(json!({ "value": [elsewhere] })));
        alice.at("2026-12-15 09:00").await;

        // Only Releases is read: never the channel Alice doesn't watch, nor General, which
        // wasn't looked up.
        assert_eq!(alice.functions(), [first_delta("2026-12-15 09:00")]);
        let read = alice.batches().concat();
        assert!(read.iter().all(|url| !url.contains(RANDOM)), "{read:?}");
        assert!(read.contains(&thread("1001")), "{read:?}");
        let ids: Vec<String> = alice.found().concat().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["1001"]);

        // A dry run: the reply is decided and logged, and nothing is posted.
        let entries = alice.entries();
        assert_eq!(decisions(&entries), [("1001", Decision::Answer, 8, true)]);
        assert_eq!(
            alice.decided(),
            [format!(
                "stand-in: decided on a question to you in a watched Teams channel: answer (rule \
                 8); dry run: would reply, nothing was posted (log entry {})",
                entries[0].id
            )]
        );
        assert!(alice.posts().is_empty());
        let tools = tools(&alice);
        assert!(
            tools.iter().all(|t| t == "fetch" || t == "call_function"),
            "{tools:?}"
        );
        assert_eq!(
            alice.logged().last().unwrap(),
            "stand-in: found 1 new question to you in your Teams chats and watched channels \
             (a dry run: nothing is posted)"
        );

        // Without a delta link, the next poll reads the changes after the newest it read.
        assert_eq!(
            channel_kept(&alice),
            json!({ "at": ms("2026-12-15 09:00:30") })
        );
        alice.at("2026-12-15 09:02").await;
        assert_eq!(
            alice.functions().last(),
            Some(&first_delta("2026-12-15 09:00:30"))
        );

        // Once Alice stops watching it, Releases isn't read, and its checkpoint goes.
        alice.change(|standin| {
            standin.channels.clear();
            Ok(())
        });
        let calls = alice.functions().len();
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.functions().len(), calls);
        assert_eq!(alice.kept().unwrap().get("channels"), None);
        assert_eq!(alice.entries().len(), 1);
    }

    #[tokio::test]
    async fn a_channel_work_iq_does_not_give_keeps_its_checkpoint_and_the_chats_go_on() {
        let mut alice = Alice::new();
        watch(&alice);
        // Work IQ doesn't give the channel: the chats are read all the same.
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.found().concat().len(), 4);
        assert_eq!(
            alice.logged().last().unwrap(),
            "stand-in: found 3 new questions to you in your Teams chats and watched channels; \
             skipped 1 question you have read; Work IQ didn't give all the messages of 1 \
             watched channel; they are read again at the next poll (a dry run: nothing is \
             posted)"
        );
        assert!(alice.kept().unwrap()["chats"].get(ONE).is_some());
        assert_eq!(channel_kept(&alice), json!({ "at": 0 }));
        assert_eq!(alice.functions().len(), 2);

        // Once it does, the first call still reads from when Alice went away.
        alice.serve(&first_delta("2026-12-15 09:00"), changes(Vec::new(), "t1"));
        alice.at("2026-12-15 09:04").await;
        assert_eq!(
            alice.functions().last(),
            Some(&first_delta("2026-12-15 09:00"))
        );
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            channel_kept(&alice),
            json!({ "link": delta_path("t1"), "at": since })
        );

        // When Microsoft Graph no longer takes the delta link (HTTP 410), the next poll
        // starts over from the newest message read.
        let gone = json!({ "statusCode": 410, "data": { "error": { "message": PRIVATE } } });
        alice.serve(&delta_path("t1"), gone);
        alice.at("2026-12-15 09:06").await;
        assert_eq!(channel_kept(&alice), json!({ "at": since }));
        alice.at("2026-12-15 09:08").await;
        assert_eq!(
            alice.functions().last(),
            Some(&first_delta("2026-12-15 09:00"))
        );

        // Throttling on a channel skips the whole poll, keeping every checkpoint.
        let kept = alice.kept();
        alice.serve(&delta_path("t1"), json!({ "statusCode": 429 }));
        alice.logged();
        alice.at("2026-12-15 09:10").await;
        assert_eq!(alice.kept(), kept);
        let logged = alice.logged();
        assert!(
            logged[0].starts_with(
                "stand-in: skipped polling your Teams chats: Work IQ is throttling calls"
            ),
            "{logged:?}"
        );
        let lines = logged.join("\n");
        assert!(!lines.contains(PRIVATE), "{lines}");
    }

    /// Each conversation hears the away line once an absence, and the stand-in's log keeps
    /// what it heard. In Adele's 1:1 chat, the first take-a-message reply says Alice Smith is
    /// out; a later one, after a restart, says only that the question is saved for her; and a
    /// later answer leaves out "Alice Smith can confirm when they're back.". Megan's group
    /// chat, another conversation, hears the line too. Once Alice was back, as the digest's
    /// watcher notes it, her next absence says the line again. Every reply keeps the label.
    #[tokio::test]
    async fn each_chat_hears_the_away_line_once_an_absence_and_again_the_next() {
        let mut alice = Alice::new();
        let connect: Connect = Box::new(|| anyhow::bail!("the digest needs no Work IQ here"));
        let log: Log = Arc::new(|_: &str| {});
        let clock = alice.clock.clone() as Arc<dyn Clock>;
        let tz = FixedOffset::east_opt(3_600).unwrap();
        let mut digest =
            crate::standin::digest::Watcher::new(&alice.profile, connect, clock, tz, log);
        let asks = |id: &str, from: Value, at: &str, text: &str, mentions: &[&str]| {
            let html = format!("<p>{QUESTION} {text}</p>");
            message(id, from, at, &html, mentions)
        };
        alice.at("2026-12-15 09:00").await;
        digest.tick().await;

        alice.serve(
            CHATS,
            list(vec![chat(ONE, "oneOnOne", "2026-12-15 09:01", None)], None),
        );
        let first = asks(
            "lunch-1",
            adele(),
            "2026-12-15 09:01",
            "Free for lunch?",
            &[],
        );
        alice.serve(&newest_sent(ONE), list(vec![first], None));
        alice.at("2026-12-15 09:02").await;

        alice.restart();
        alice.serve(
            CHATS,
            list(vec![chat(ONE, "oneOnOne", "2026-12-15 09:15", None)], None),
        );
        let again = asks(
            "lunch-2",
            adele(),
            "2026-12-15 09:15",
            "And lunch then?",
            &[],
        );
        alice.serve(&newest_sent(ONE), list(vec![again], None));
        alice.at("2026-12-15 09:16").await;

        let chats = vec![
            chat(ONE, "oneOnOne", "2026-12-15 09:30", None),
            chat(GROUP, "group", "2026-12-15 09:31", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let release = "When does the payments release ship?";
        let release = asks("release-1", adele(), "2026-12-15 09:30", release, &[]);
        alice.serve(&newest_sent(ONE), list(vec![release], None));
        let text = "<at id=\"0\">Alice Smith</at> lunch on Friday?";
        let group = asks("group-1", megan(), "2026-12-15 09:31", text, &[OWNER]);
        alice.serve(&newest_sent(GROUP), list(vec![group], None));
        alice.at("2026-12-15 09:32").await;

        // Back, then away again: a new absence.
        alice.set(true, Away::Off);
        alice.at("2026-12-15 10:00").await;
        digest.tick().await;
        alice.set(true, Away::On);
        alice.at("2026-12-15 11:00").await;
        digest.tick().await;
        alice.serve(
            CHATS,
            list(vec![chat(ONE, "oneOnOne", "2026-12-15 11:05", None)], None),
        );
        let next = asks(
            "lunch-3",
            adele(),
            "2026-12-15 11:05",
            "lunch next week?",
            &[],
        );
        alice.serve(&newest_sent(ONE), list(vec![next], None));
        alice.at("2026-12-15 11:06").await;

        let entries = alice.entries();
        let said: Vec<(&str, Option<&str>, Option<bool>)> = entries
            .iter()
            .map(|entry| {
                let id = entry.question_id.as_deref().unwrap_or_default();
                (id, entry.reply.as_deref(), entry.away_line)
            })
            .collect();
        let away = "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question \
                    for them.";
        let saved = "Alice Smith's stand-in (AI): I've saved your question for Alice Smith.";
        let answer = "Alice Smith's stand-in (AI)\n\nThe payments release ships on 4 June.\n\n\
                      High confidence · from 1 source\n\
                      Sources: payments-release: \"What the team knows\" (payments-release)";
        assert_eq!(
            said,
            [
                ("lunch-1", Some(away), Some(true)),
                ("lunch-2", Some(saved), Some(false)),
                ("release-1", Some(answer), Some(false)),
                ("group-1", Some(away), Some(true)),
                ("lunch-3", Some(away), Some(true)),
            ]
        );
        assert!(
            entries
                .iter()
                .all(|entry| entry.posting == Some(Posting::DryRun))
        );
    }

    /// The text of each file under `dir`, with its path.
    fn files_in(dir: &Path) -> Vec<(PathBuf, String)> {
        let mut files = Vec::new();
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    files.push((path, String::from_utf8_lossy(&bytes).into_owned()));
                }
            }
        }
        files
    }

    /// A message `text` of `name`, as the thread before a question has it.
    fn said_by(name: &str, text: &str) -> Said {
        Said {
            by: name.to_owned(),
            text: text.to_owned(),
        }
    }

    /// A question in a Teams chat comes with the messages before it there, and one in a reply
    /// in a watched channel with those before it in its thread, the thread's first message
    /// included, as the poll read them: they reach topic routing and the answer as untrusted
    /// context, never the grounding check, the writing step or the reply check, and so does
    /// the message after the question in the chat, as context of its own. Neither the
    /// stand-in's log, nor the watcher's checkpoints and poll times, nor the agent's log, nor
    /// any other file of the profile keeps them.
    #[tokio::test]
    async fn the_thread_reaches_the_model_and_neither_the_log_nor_the_state_keeps_it() {
        let mut alice = Alice::new();
        alice.writes_replies();
        watch(&alice);
        alice.serve(&first_delta("2026-12-15 09:00"), changes(Vec::new(), "t1"));
        alice.at("2026-12-15 09:00").await;

        let chats = vec![chat(GROUP, "group", "2026-12-15 09:01:30", None)];
        alice.serve(CHATS, list(chats, None));
        let ask = format!("<p><at id=\"0\">Alice</at> {QUESTION} When does it ship?</p>");
        let alice_said = "<p>THREAD-TEXT Ask me about the release.</p>";
        let group = vec![
            message(
                "group-3",
                megan(),
                "2026-12-15 09:01:30",
                "<p>THREAD-AFTER</p>",
                &[],
            ),
            message("group-2", adele(), "2026-12-15 09:01:20", &ask, &[OWNER]),
            message(
                "group-1",
                megan(),
                "2026-12-15 09:01",
                "<p>THREAD-TEXT It moved again.</p>",
                &[],
            ),
            message(
                "group-0",
                user(OWNER, "Alice Smith"),
                "2026-12-15 08:50",
                alice_said,
                &[],
            ),
        ];
        alice.serve(&newest_sent(GROUP), list(group, None));
        let first = "<p>THREAD-ROOT Rollout plan</p>";
        let changed = "2026-12-15 09:01:40";
        let roots = vec![root(
            "1002",
            megan(),
            "2026-12-15 08:30",
            changed,
            first,
            &[],
        )];
        alice.serve(&delta_path("t1"), changes(roots, "t2"));
        let replies = vec![
            message("2002", adele(), "2026-12-15 09:01:40", &ask, &[OWNER]),
            message(
                "2001",
                megan(),
                "2026-12-15 08:40",
                "<p>THREAD-REPLY Step two is done.</p>",
                &[],
            ),
        ];
        alice.serve(&thread("1002"), list(replies, None));
        alice.prompts();
        alice.at("2026-12-15 09:02").await;

        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["group-2", "2002"]);
        let in_chat = [
            said_by("Alice Smith", "THREAD-TEXT Ask me about the release."),
            said_by("Megan Bowen", "THREAD-TEXT It moved again."),
        ];
        assert_eq!(found[0].before, in_chat);
        let in_thread = [
            said_by("Megan Bowen", "THREAD-ROOT Rollout plan"),
            said_by("Megan Bowen", "THREAD-REPLY Step two is done."),
        ];
        assert_eq!(found[1].before, in_thread);
        let later = [said_by("Megan Bowen", "THREAD-AFTER")];
        assert_eq!(found[0].after, later);
        assert!(found[1].after.is_empty(), "{:?}", found[1].after);
        let answered = [
            ("group-2", Decision::Answer, 8, true),
            ("2002", Decision::Answer, 8, true),
        ];
        assert_eq!(decisions(&alice.entries()), answered);

        let prompts = alice.prompts();
        assert_eq!(
            prompts.len(),
            10,
            "routing, the answer, its check, the writing step and the reply check, for each"
        );
        for (prompts, before) in [(&prompts[..5], &in_chat), (&prompts[5..], &in_thread)] {
            let lines: Vec<String> = before
                .iter()
                .map(|said| format!("{}: {}", said.by, said.text))
                .collect();
            let thread = crate::boundary::wrap("thread", &lines.join("\n"));
            for prompt in &prompts[..2] {
                assert!(prompt.contains(&thread), "{prompt}");
            }
            for prompt in &prompts[2..] {
                assert!(!prompt.contains("THREAD-"), "{prompt}");
            }
            // The writing step and the reply check get neither the thread nor the question.
            for prompt in &prompts[3..] {
                assert!(!prompt.contains(QUESTION), "{prompt}");
            }
        }
        assert!(!prompts[5..].concat().contains("THREAD-AFTER"));
        let after = crate::boundary::wrap("thread after", "Megan Bowen: THREAD-AFTER");
        for prompt in &prompts[..2] {
            assert!(prompt.contains(&after), "{prompt}");
        }

        let lines = [alice.logged(), alice.decided()].concat().join("\n");
        assert!(!lines.contains("THREAD-"), "{lines}");
        assert!(alice.kept().is_some());
        let files = files_in(&alice.profile.dir);
        assert!(files.iter().any(|(path, _)| path.ends_with("log.jsonl")));
        for (path, text) in files {
            assert!(!text.contains("THREAD-"), "{}: {text}", path.display());
        }
    }

    /// When the stand-in can't tell what a question in a group chat asks, as Adele's "is it
    /// fixed?", it posts one clarifying question, labeled as one, quoting the question: its
    /// one reply. Adele's answer there, which mentions no one and comes in the chat's
    /// cooldown, is heard all the same, and judged as a new question with the thread before
    /// it, her question and the clarifying question in it: it gets an answer, posted quoting
    /// it. Her next message there isn't heard: no clarifying question awaits it any more.
    #[tokio::test]
    async fn the_askers_answer_to_a_clarifying_question_is_heard_and_judged_anew_in_its_thread() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.at("2026-12-15 09:00").await;
        let chats = |preview: &str| list(vec![chat(GROUP, "group", preview, None)], None);
        alice.serve(CHATS, chats("2026-12-15 09:01"));
        let fixed = "<p><at id=\"0\">Alice</at> is it fixed?</p>";
        let asked = message("group-1", adele(), "2026-12-15 09:01", fixed, &[OWNER]);
        alice.serve(&newest_sent(GROUP), list(vec![asked.clone()], None));
        alice.prompts();
        alice.at("2026-12-15 09:02").await;

        let clarifying =
            "Alice Smith's stand-in (AI): Clarifying question: What do you mean by \"it\"?";
        let posts = alice.posts();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["jsonBody"]["messageIds"], json!(["group-1"]));
        let content = &posts[0]["jsonBody"]["replyMessage"]["body"]["content"];
        assert_eq!(content, &json!(teams_html::template_html(clarifying)));
        let entries = alice.entries();
        let first = &entries[0];
        assert_eq!(first.decision, Decision::Clarify);
        assert_eq!(first.reply.as_deref(), Some(clarifying));
        assert_eq!(
            alice.prompts().len(),
            2,
            "topic routing, and the writing step of the clarifying question"
        );
        let found = alice.found().concat();
        assert_eq!((found.len(), found[0].awaited), (1, false));

        // Adele answers a minute later, mentioning no one.
        let shown = format!("<p>{clarifying}</p>");
        let posted = message(
            "reply-1",
            user(OWNER, "Alice Smith"),
            "2026-12-15 09:02",
            &shown,
            &[],
        );
        let answer = "<p>The payments release</p>";
        let answer = message("group-2", adele(), "2026-12-15 09:03", answer, &[]);
        alice.serve(CHATS, chats("2026-12-15 09:03"));
        let group = vec![answer.clone(), posted.clone(), asked.clone()];
        alice.serve(&newest_sent(GROUP), list(group, None));
        alice.at("2026-12-15 09:04").await;

        let found = alice.found().concat();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].id.as_str(), found[0].awaited), ("group-2", true));
        let before = [
            said_by("Adele Vance", "Alice is it fixed?"),
            said_by("Alice Smith", clarifying),
        ];
        assert_eq!(found[0].before, before);
        let entries = alice.entries();
        assert_eq!(entries.len(), 2);
        let second = &entries[1];
        assert_eq!((second.decision, second.rule), (Decision::Answer, 8));
        let anew = format!(
            "it answers the clarifying question the stand-in asked in log entry {}, so it is \
             judged as a new question, with the thread before it",
            first.id
        );
        assert_eq!(second.reasons[1], anew);
        let prompts = alice.prompts();
        assert_eq!(
            prompts.len(),
            4,
            "routing, the answer, its check and the writing step"
        );
        let thread = format!("Adele Vance: Alice is it fixed?\nAlice Smith: {clarifying}");
        let thread = crate::boundary::wrap("thread", &thread);
        assert!(prompts[0].contains(&thread), "{}", prompts[0]);
        assert!(!prompts[0].contains("{\"clarify\""), "{}", prompts[0]);
        let posts = alice.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1]["jsonBody"]["messageIds"], json!(["group-2"]));
        let reply = "Alice Smith's stand-in (AI)\n\nThe payments release ships on 4 June.\n\n\
                     High confidence · from 1 source\n\
                     Sources: payments-release: \"What the team knows\" (payments-release)\n\n\
                     Alice Smith can confirm when they're back.";
        let content = &posts[1]["jsonBody"]["replyMessage"]["body"]["content"];
        assert_eq!(content, &json!(teams_html::template_html(reply)));

        let thanks = message(
            "group-3",
            adele(),
            "2026-12-15 09:05",
            "<p>Thanks!</p>",
            &[],
        );
        alice.serve(CHATS, chats("2026-12-15 09:05"));
        let group = vec![thanks, answer, posted, asked];
        alice.serve(&newest_sent(GROUP), list(group, None));
        alice.at("2026-12-15 09:06").await;
        assert!(alice.found().is_empty());
        assert_eq!(alice.entries().len(), 2);
        assert_eq!(alice.posts().len(), 2);
    }

    /// Megan asks Alice, as `id` at `at`, in the group chat Release, a question that mentions
    /// her.
    fn megan_asks<Tz: TimeZone>(alice: &Alice<Tz>, id: &str, at: &str) {
        alice.serve(CHATS, list(vec![chat(GROUP, "group", at, None)], None));
        let text = format!(
            "<p><at id=\"0\">Alice</at> {QUESTION} When does the payments release ship?</p>"
        );
        let asked = message(id, megan(), at, &text, &[OWNER]);
        alice.serve(&newest_sent(GROUP), list(vec![asked], None));
    }

    /// Where Alice's model writes the replies, each is posted as the Teams HTML it wrote, the
    /// label first, and the log keeps it with the tone that applied: the chat's. In the chat
    /// she set to react automatically, a question that mentions her also gets a reaction that
    /// fits, ✅ for one answered, added to it through Work IQ's do_action once its reply is
    /// posted. When Work IQ refuses a reaction, the stand-in says so once, and from then on
    /// only suggests them, in Waiting for you and the log, saying why.
    #[tokio::test]
    async fn written_replies_post_as_teams_html_and_refused_reactions_fall_back_to_suggest() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.writes_replies();
        alice.change(|standin| {
            standin.chats.push(ListenedChat {
                id: GROUP.to_owned(),
                name: "Release".to_owned(),
                tone: Some(Tone::Friendly),
                reactions: Some(Reactions::React),
                ..ListenedChat::default()
            });
            Ok(())
        });
        alice.at("2026-12-15 09:00").await;
        megan_asks(&alice, "group-1", "2026-12-15 09:01");
        alice.at("2026-12-15 09:02").await;

        let posts = alice.posts();
        assert_eq!(posts.len(), 2, "the reply, then the reaction");
        let body = &posts[0]["jsonBody"]["replyMessage"]["body"];
        assert_eq!(body["contentType"], "html");
        let html = body["content"].as_str().unwrap();
        let start = "<p><b>Alice Smith's stand-in (AI)</b></p><p>Hi Megan,</p><p>The payments \
                     release ships on <b>4 June</b>.</p>";
        assert!(html.starts_with(start), "{html}");
        assert!(!html.contains(QUESTION), "{html}");
        let url = format!("/chats/{GROUP}/messages/group-1/setReaction");
        assert_eq!(posts[1]["actionUrl"], json!(url));
        assert_eq!(posts[1]["jsonBody"], json!({ "reactionType": "✅" }));
        let entry = &alice.entries()[0];
        let writing = entry.writing.as_ref().unwrap();
        assert_eq!(writing.html.as_deref(), Some(html));
        assert_eq!(writing.tone.describe(), "friendly (the place's)");
        let reaction = entry.reaction.as_ref().unwrap();
        let added = Reacted::Added {
            at: utc("2026-12-15 09:02") as u64,
        };
        assert_eq!(
            (reaction.emoji, &reaction.reacted),
            (Emoji::CheckMark, &added)
        );
        let decided = alice.decided();
        assert!(
            decided[0].contains("; reacted ✅ (log entry"),
            "{decided:?}"
        );

        // Work IQ refuses the next reaction: the stand-in says so once, and suggests it.
        megan_asks(&alice, "group-2", "2026-12-15 09:20");
        let posted = json!({ "results": [{ "statusCode": 201, "data": { "id": "reply-3" } }] });
        alice.answers_post(Ok(posted));
        alice.answers_post(Err(refused(PRIVATE)));
        alice.at("2026-12-15 09:21").await;
        assert_eq!(alice.posts().len(), 4);
        let entries = alice.entries();
        assert!(matches!(entries[1].posting, Some(Posting::Posted { .. })));
        let reaction = entries[1].reaction.as_ref().unwrap();
        let Reacted::NotAdded { why } = &reaction.reacted else {
            panic!("expected a suggestion, got {reaction:?}");
        };
        assert_eq!(
            why,
            "Work IQ refused it (a policy denies the call), so the stand-in only suggests \
             reactions until you set a place to react again"
        );
        let decided = alice.decided();
        assert!(
            decided[0].starts_with("stand-in: the tenant's Work IQ refused a reaction (HTTP 403)"),
            "{decided:?}"
        );
        assert!(decided[1].contains("; suggests reacting ✅"), "{decided:?}");
        assert!(decided.iter().all(|line| !line.contains(PRIVATE)));
        let standin = StandIn::load(&alice.profile.standin_path()).unwrap();
        assert_eq!(standin.reactions_refused, Some(utc("2026-12-15 09:21")));

        // From then on, it only suggests: the reply is posted, and no reaction is tried.
        megan_asks(&alice, "group-3", "2026-12-15 09:40");
        alice.at("2026-12-15 09:41").await;
        assert_eq!(alice.posts().len(), 5);
        let entries = alice.entries();
        let reaction = entries[2].reaction.as_ref().unwrap();
        let Reacted::NotAdded { why } = &reaction.reacted else {
            panic!("expected a suggestion, got {reaction:?}");
        };
        assert!(
            why.starts_with("Work IQ refused a reaction 2026-12-15 09:21 UTC"),
            "{why}"
        );
        assert_eq!(alice.decided().len(), 1, "it says so once");
        let now = utc("2026-12-15 09:42") as u64;
        let waiting = log::suggested(&alice.profile, now, standin.retention_secs()).unwrap();
        assert_eq!(question_ids(&waiting), ["group-2", "group-3"]);
    }

    /// A chat listed now starts in practice: the stand-in reads and decides there as it would
    /// live, but posts nothing, whether Teams replies are on, and its answer waits in the
    /// queue as "Would have answered", with its sources and the place. A chat listed before
    /// statuses came, without one in standin.json, is live: its question is answered and
    /// posted as before, as is a 1:1 chat's, while the other chat practices.
    #[tokio::test]
    async fn a_new_place_practices_and_queues_what_it_would_have_answered_while_an_old_one_posts() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.change(|standin| {
            let before: ListenedChat =
                serde_json::from_value(json!({ "id": GROUP, "name": "Release" }))?;
            standin.chats.push(before);
            let standup = ListenedChat {
                id: MEETING.to_owned(),
                name: "Standup".to_owned(),
                kind: ChatType::Meeting,
                ..ListenedChat::default()
            };
            let chats = [standin.chats.clone(), vec![standup]].concat();
            standin.set_listened_chats(chats)
        });
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(alice.profile.standin_path()).unwrap())
                .unwrap();
        assert_eq!(saved["chats"][0].get("status"), None, "{saved}");
        assert_eq!(saved["chats"][1]["status"], "practice", "{saved}");
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        let quoted: Vec<Value> = alice
            .posts()
            .iter()
            .map(|post| post["jsonBody"]["messageIds"].clone())
            .collect();
        assert_eq!(quoted, [json!(["one-2"]), json!(["group-1"])]);
        let entries = alice.entries();
        let posted = |id: &str| {
            let entry = entries
                .iter()
                .find(|e| e.question_id.as_deref() == Some(id));
            entry.unwrap().posting.clone()
        };
        assert!(matches!(posted("group-1"), Some(Posting::Posted { .. })));
        let practiced = entries
            .iter()
            .find(|e| e.question_id.as_deref() == Some("meeting-2"))
            .unwrap();
        assert_eq!(practiced.decision, Decision::Answer);
        assert_eq!(practiced.posting, Some(Posting::Practice));
        let practice = practiced.practice.as_ref().unwrap();
        assert_eq!(practice.topic, "payments-release");
        assert!(practice.answer.contains("4 June"), "{practice:?}");
        assert!(!practice.sources.is_empty(), "{practice:?}");
        let place = crate::standin::listening::Listed::Chat(MEETING.to_owned());
        assert_eq!(practice.place, Some(place));
        assert_eq!(practice.graded, None);

        let now = utc("2026-12-15 09:02") as u64;
        let queue = log::queue(&alice.profile, now).unwrap();
        assert_eq!(question_ids(&queue), ["meeting-2"]);
        let shown = log::describe_queue("alice", &queue);
        assert!(shown.contains("would have answered"), "{shown}");
        let decided = alice.decided();
        let would = "answer (rule 8); practice: would reply, nothing was posted where it \
                     practices; its answer waits in your queue for you to grade";
        assert!(
            decided.iter().any(|line| line.contains(would)),
            "{decided:?}"
        );
    }

    /// The Rule of Two holds by the settings when a reply would post: where the owner set the
    /// place live while the stand-in decided a question there in practice, its answer from a
    /// topic that offers MCP tools isn't posted. It is logged as not posted, saying why, and
    /// waits in the queue, as a reply held after it was decided does.
    #[tokio::test]
    async fn a_place_set_live_while_deciding_posts_no_answer_from_a_topic_with_mcp_tools() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.change(|standin| {
            standin.topics[0].mcp = crate::standin::tests::mcp(&["tickets=get_ticket"]);
            let standup = ListenedChat {
                id: MEETING.to_owned(),
                name: "Standup".to_owned(),
                kind: ChatType::Meeting,
                ..ListenedChat::default()
            };
            standin.set_listened_chats(vec![standup])
        });
        let path = alice.profile.standin_path();
        alice.meanwhile("share the deck", move || {
            StandIn::update(&path, |standin| {
                standin.chats[0].status = Some(PlaceStatus::Live);
                Ok(())
            })
            .unwrap();
        });
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        let quoted: Vec<Value> = alice
            .posts()
            .iter()
            .map(|post| post["jsonBody"]["messageIds"].clone())
            .collect();
        assert!(!quoted.contains(&json!(["meeting-2"])), "{quoted:?}");
        let entries = alice.entries();
        let standup = entries
            .iter()
            .find(|e| e.question_id.as_deref() == Some("meeting-2"))
            .unwrap();
        assert_eq!(
            (standup.decision, standup.practice.as_ref()),
            (Decision::Answer, None)
        );
        let why = "not posted: the Rule of Two holds the answer: by your settings now, the topic \
                   payments-release offers the MCP tools of tickets, and the place is live";
        assert!(
            matches!(&standup.posting, Some(Posting::Failed { error, .. }) if error == why),
            "{standup:?}"
        );
        let now = utc("2026-12-15 09:02") as u64;
        let queue = log::queue(&alice.profile, now).unwrap();
        assert!(
            question_ids(&queue).contains(&"meeting-2".to_owned()),
            "{queue:?}"
        );
    }

    /// A paused place is never read: Work IQ is never asked for its messages, nothing is
    /// decided or posted there, while the other chats are read and answered. Set live again,
    /// it is read from the next poll.
    #[tokio::test]
    async fn a_paused_place_reads_nothing_and_posts_nothing() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.change(|standin| {
            standin.chats.push(ListenedChat {
                id: GROUP.to_owned(),
                name: "Release".to_owned(),
                status: Some(PlaceStatus::Paused),
                ..ListenedChat::default()
            });
            Ok(())
        });
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        let read =
            |alice: &Alice<FixedOffset>| alice.batches().concat().contains(&newest_sent(GROUP));
        assert!(!read(&alice), "{:?}", alice.batches());
        let entries = alice.entries();
        assert!(
            entries.iter().all(|entry| entry.chat != GROUP),
            "{entries:?}"
        );
        let quoted: Vec<Value> = alice
            .posts()
            .iter()
            .map(|post| post["jsonBody"]["messageIds"].clone())
            .collect();
        assert!(!quoted.contains(&json!(["group-1"])), "{quoted:?}");
        assert!(quoted.contains(&json!(["one-2"])), "{quoted:?}");

        let live = crate::standin::listening::WritesChange {
            status: Some(PlaceStatus::Live),
            ..Default::default()
        };
        alice.change(|standin| {
            let named = crate::standin::listening::Named::Chat("release".to_owned());
            standin.set_place_writes(&named, &live).map(|_| ())
        });
        alice.at("2026-12-15 09:04").await;
        assert!(read(&alice), "{:?}", alice.batches());
    }
}
