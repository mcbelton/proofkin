//! The owner's knowledge in a step's prompt goes to the peer that gets it only within its
//! sharing scope (#1551, see [`crate::knowledge::scope`]). [`Plan::prepare`] puts each
//! `context=` topic and profile skill in the step's prompt, a private one never, and keeps
//! where each is ([`Step::shared`]). When the step is sent, to whichever peer gets it then (a
//! squad's member, its fallback squad's, on a retry or in a resumed run), what its scope keeps
//! from that peer is left out of the prompt ([`Step::for_receiver`]), and the step's card names
//! it by its name, size and hash ([`kept_note`]). Microsoft 365 label grants still apply on top
//! (see [`super::m365`]).

use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::{Result, bail};
use iroh::EndpointId;

use super::{Recipients, RunContext, SquadStore, Step};
use crate::agent::{Agent, KnowledgeAnswer, KnowledgeAsk};
use crate::audit::KnowledgeShareRecord;
use crate::knowledge::scope::{Kind, Part, Scope, Span};
use crate::repo_skill::INSTRUCTIONS;

#[cfg(doc)]
use super::Plan;

/// What the knowledge in a step's prompt starts with.
pub(crate) const KNOWLEDGE: &str = "Knowledge about this system (from earlier, verified work):\n";

/// Who gets a step's prompt, as sharing scopes see them.
pub(crate) struct Receiver<'a> {
    name: String,
    /// The owner's own (see [`crate::trust::TrustStore::owns`]).
    own: bool,
    squads: &'a SquadStore,
}

impl<'a> Receiver<'a> {
    /// Peer `name` (`id`), the owner's own if the allowlist and the owner's digital workers in
    /// `recipients` say so.
    pub(crate) fn peer(
        recipients: &Recipients,
        squads: &'a SquadStore,
        name: &str,
        id: &EndpointId,
    ) -> Self {
        Self {
            name: name.to_owned(),
            own: recipients.trust.owns(&recipients.own, id),
            squads,
        }
    }

    /// The owner, who answers an `approve @me` sign-off.
    pub(crate) fn owner(squads: &'a SquadStore) -> Self {
        Self {
            name: "you".to_owned(),
            own: true,
            squads,
        }
    }

    fn takes(&self, scope: &Scope) -> bool {
        scope.takes(&self.name, self.own, |squad| {
            self.squads.is_any(squad)
                || self
                    .squads
                    .get(squad)
                    .is_some_and(|s| s.members.iter().any(|m| m == &self.name))
        })
    }

    /// Why `scope` doesn't take it, in words.
    fn outside(&self, scope: &Scope) -> String {
        match scope {
            Scope::Peers { .. } => format!(
                "{} isn't one of your own peers, nor a peer or a member of a squad its scope \
                 names",
                self.name
            ),
            _ => format!("{} isn't one of your own peers", self.name),
        }
    }
}

/// What a step's send makes of the owner's knowledge for the peer that gets it (see
/// [`Shares::gate`]).
pub(crate) enum Gate<'a> {
    /// Send the step as `sent` has it, saying `note` of what it leaves out.
    Send(Box<Sent<'a>>, Option<String>),
    /// It waits for the owner's approval, saying for what.
    Wait(String),
    /// The owner refused one and stopped the step, saying so.
    Stop(String),
}

/// A step as its peer gets it, with what its prompt takes of the owner's knowledge.
pub(crate) struct Sent<'a> {
    pub(crate) step: Cow<'a, Step>,
    /// Each topic and skill its prompt has, with the answer that let it go beyond its scope
    /// (none: within its scope).
    pub(crate) shared: Vec<(Part, Option<KnowledgeAnswer>)>,
}

/// The answers a run got to take the owner's knowledge beyond its scope, by step, topic or
/// skill, and peer. Dropped with its run, it withdraws the approvals the run still waits for.
pub(crate) struct Shares {
    agent: Agent,
    /// The run's id, or one of its own for a run without one.
    run: String,
    answers: HashMap<(String, Kind, String, String), KnowledgeAnswer>,
}

impl Shares {
    pub(crate) fn new(agent: &Agent, ctx: &RunContext) -> Self {
        Self {
            agent: agent.clone(),
            run: ctx.run_id.clone().unwrap_or_else(crate::runs::new_run_id),
            answers: HashMap::new(),
        }
    }

    /// What `step`'s send to `receiver` (`id`) makes of the owner's knowledge in it: each topic
    /// and profile skill outside its scope for `receiver` but for the private ones, which never
    /// go, waits for an approval naming it by its name, size and hash, the peer and why. The
    /// boss answers it for the owner when they turned on delegated knowledge approvals and it
    /// may (see [`Part::delegable`]). Approved, it goes; refused, it is left out, or the step
    /// stops if the owner said so.
    pub(crate) fn gate<'a>(
        &mut self,
        ctx: &RunContext,
        step: &'a Step,
        receiver: &Receiver,
        id: &EndpointId,
    ) -> Result<Gate<'a>> {
        // Its parts' scopes as their owner set them now: one widened for good by an approval
        // since, or narrowed, holds for this send too.
        let fresh = ctx.owner_profile.as_ref().and_then(|_| {
            let mut current = step.clone();
            let mut changed = false;
            for part in current.shared.iter_mut().filter(|part| part.at.is_some()) {
                let now = scope_now(ctx, part);
                if now != part.scope {
                    part.scope = now;
                    changed = true;
                }
            }
            changed.then_some(current)
        });
        let now: &Step = fresh.as_ref().unwrap_or(step);
        let mut approved: Vec<(Kind, String)> = Vec::new();
        let mut waiting: Vec<String> = Vec::new();
        // `now` has the parts of `step` in the same order, only their scopes may differ.
        for (part, prepared) in now.shared.iter().zip(&step.shared) {
            if part.scope == Scope::Private {
                continue;
            }
            let key = share_key(step, part, receiver);
            if receiver.takes(&part.scope) {
                // Its scope widened for good since the plan was prepared, as approving it may
                // do: who approved it goes in its audit line.
                if !receiver.takes(&prepared.scope)
                    && !self.answers.contains_key(&key)
                    && let Some(answer) = self
                        .agent
                        .answered_knowledge(&self.ask(step, part, receiver, id))
                {
                    self.answers.insert(key, answer);
                }
                continue;
            }
            let answer = match self.answers.get(&key) {
                Some(answer) => Some(answer.clone()),
                None => {
                    let answer = if delegated(ctx, part) {
                        Some(KnowledgeAnswer {
                            share: true,
                            by: crate::signoff::DELEGATE.to_owned(),
                            widened: None,
                            stop: false,
                        })
                    } else {
                        self.agent
                            .knowledge_approval(&self.ask(step, part, receiver, id))
                    };
                    if let Some(answer) = &answer {
                        self.answers.insert(key, answer.clone());
                    }
                    answer
                }
            };
            match answer {
                None => waiting.push(part.named()),
                Some(answer) if answer.share => approved.push((part.kind, part.name.clone())),
                Some(answer) if answer.stop => {
                    // Nothing else of the step waits.
                    self.agent
                        .withdraw_knowledge_asks(&self.run, Some(&step.id), None);
                    return Ok(Gate::Stop(format!(
                        "{} refused to share {} with {}, and stopped the step",
                        answer.by,
                        part.named(),
                        receiver.name
                    )));
                }
                Some(_) => {}
            }
        }
        if !waiting.is_empty() {
            // It waits for this peer's approvals only.
            self.agent
                .withdraw_knowledge_asks(&self.run, Some(&step.id), Some(&receiver.name));
            return Ok(Gate::Wait(format!(
                "waits for your approval to share {} with {}, outside {} sharing scope",
                waiting.join("; "),
                receiver.name,
                if waiting.len() == 1 { "its" } else { "their" }
            )));
        }
        self.agent
            .withdraw_knowledge_asks(&self.run, Some(&step.id), None);
        let goes = |part: &Part| {
            approved
                .iter()
                .any(|(kind, name)| *kind == part.kind && name == &part.name)
        };
        let (sent, left_out) = match &fresh {
            Some(current) => {
                let (sent, left_out) = current.for_receiver_with(receiver, goes)?;
                (Cow::Owned(sent.into_owned()), left_out)
            }
            None => step.for_receiver_with(receiver, goes)?,
        };
        let refused: Vec<String> = left_out
            .iter()
            .filter(|part| part.scope != Scope::Private)
            .filter_map(|part| {
                let by = &self.answers.get(&share_key(step, part, receiver))?.by;
                Some(format!("{} by {by}", part.name))
            })
            .collect();
        let mut note = kept_note(&left_out, &receiver.name);
        if let Some(said) = &mut note
            && !refused.is_empty()
        {
            said.push_str(&format!(" (refused: {})", refused.join(", ")));
        }
        let shared = sent
            .shared
            .iter()
            .filter(|part| part.at.is_some())
            .map(|part| {
                // Who approved it beyond its scope; none went within its scope unasked.
                let answer = self.answers.get(&share_key(step, part, receiver));
                (part.clone(), answer.filter(|answer| answer.share).cloned())
            })
            .collect();
        Ok(Gate::Send(Box::new(Sent { step: sent, shared }), note))
    }

    /// The approval `step` asks for to take `part` to `receiver` (`id`), outside its scope.
    fn ask(&self, step: &Step, part: &Part, receiver: &Receiver, id: &EndpointId) -> KnowledgeAsk {
        let named = match part.kind {
            Kind::Topic => "context=",
            Kind::Skill => "skill=",
        };
        KnowledgeAsk {
            run: self.run.clone(),
            step: step.id.clone(),
            kind: part.kind,
            name: part.name.clone(),
            scope: part.scope.to_string(),
            chars: part.chars,
            sha256: part.sha256.clone(),
            peer: receiver.name.clone(),
            peer_id: id.to_string(),
            why: format!(
                "{}, and the step names it in {named}",
                receiver.outside(&part.scope)
            ),
        }
    }

    /// Writes one audit line for each topic or skill `shared` took to `peer` (`id`) in step
    /// `step`'s prompt (see [`KnowledgeShareRecord`]): in the profile's audit log for the
    /// owner's own runs, else in its agent's.
    pub(crate) fn audit(
        &self,
        ctx: &RunContext,
        step: &str,
        peer: &str,
        id: &EndpointId,
        shared: &[(Part, Option<KnowledgeAnswer>)],
    ) {
        for (part, answer) in shared {
            let record = KnowledgeShareRecord {
                ts_ms: 0,
                knowledge_share: part.kind,
                name: part.name.clone(),
                sha256: part.sha256.clone(),
                chars: part.chars,
                peer: peer.to_owned(),
                peer_id: id.to_string(),
                scope: part.scope.to_string(),
                approved_by: answer.as_ref().map(|answer| answer.by.clone()),
                widened: answer.as_ref().and_then(|answer| answer.widened.clone()),
                run: ctx.run_id.clone(),
                step: step.to_owned(),
            };
            self.agent
                .record_knowledge_share(ctx.owner_profile.as_ref(), record);
        }
    }
}

impl Drop for Shares {
    fn drop(&mut self) {
        self.agent.withdraw_knowledge_asks(&self.run, None, None);
    }
}

/// What [`Shares`] keeps a share's answer by: the step, the topic or skill, and the peer.
fn share_key(step: &Step, part: &Part, receiver: &Receiver) -> (String, Kind, String, String) {
    (
        step.id.clone(),
        part.kind,
        part.name.clone(),
        receiver.name.clone(),
    )
}

/// `part`'s scope as its owner set it now, from the run's owner's profile; one that can't be
/// read now (its topic or skill is gone, say) is private. Without the profile, as prepared.
fn scope_now(ctx: &RunContext, part: &Part) -> Scope {
    let Some(profile) = &ctx.owner_profile else {
        return part.scope.clone();
    };
    let now = match part.kind {
        Kind::Topic => profile
            .knowledge()
            .sharing(&part.name)
            .ok()
            .map(|s| s.scope),
        Kind::Skill => profile
            .skills()
            .sharing(&part.name)
            .ok()
            .flatten()
            .map(|s| s.scope),
    };
    now.unwrap_or(Scope::Private)
}

/// Whether the boss approves sharing `part` beyond its scope for the owner: they turned on
/// delegated knowledge approvals, and it is a topic without labels that isn't marked personal,
/// as it was put in the step's prompt and as it is now. Nothing is delegated in a run without
/// the owner's profile, nor when the profile or the topic can't be read.
fn delegated(ctx: &RunContext, part: &Part) -> bool {
    if !part.delegable() {
        return false;
    }
    let Some(profile) = ctx.owner_profile.as_ref().and_then(|p| p.reload().ok()) else {
        return false;
    };
    if !profile.config.delegate_knowledge {
        return false;
    }
    let kb = profile.knowledge();
    let (Ok(text), Ok(sharing)) = (kb.read(&part.name), kb.sharing(&part.name)) else {
        return false;
    };
    !sharing.personal && crate::knowledge::parse_mark(&text).is_none()
}

impl Step {
    /// The step as `receiver` gets it: the owner's topics and profile skills whose scope keeps
    /// them from it left out of its prompt, with those skills' names and sections, and a
    /// heading left with nothing under it. Also every part it doesn't get, the private ones the
    /// step names included. Fails if the prompt doesn't have a part where [`Plan::prepare`] put
    /// it: then none of the prompt may go.
    pub(crate) fn for_receiver(&self, receiver: &Receiver) -> Result<(Cow<'_, Step>, Vec<Part>)> {
        self.for_receiver_with(receiver, |_| false)
    }

    /// [`Step::for_receiver`], but the parts `approved` says were approved beyond their scope
    /// for `receiver` go too; a private one never does.
    pub(crate) fn for_receiver_with(
        &self,
        receiver: &Receiver,
        approved: impl Fn(&Part) -> bool,
    ) -> Result<(Cow<'_, Step>, Vec<Part>)> {
        let left_out: Vec<Part> = self
            .shared
            .iter()
            .filter(|part| {
                let approved = part.scope != Scope::Private && approved(part);
                !receiver.takes(&part.scope) && !approved
            })
            .cloned()
            .collect();
        if left_out.iter().all(|part| part.at.is_none()) {
            return Ok((Cow::Borrowed(self), left_out));
        }
        let out = |part: &Part| {
            left_out
                .iter()
                .any(|gone| gone.kind == part.kind && gone.name == part.name)
        };
        let mut step = self.clone();
        // Only the parts it gets stay; they move back as what is before them goes.
        step.shared.retain(|part| !out(part));
        // Skills come before topics in the prompt: the last part goes first, so where those
        // before it are stays as `prepare` put them.
        for kind in [Kind::Topic, Kind::Skill] {
            let placed: Vec<(&Part, Span)> = self
                .shared
                .iter()
                .filter(|part| part.kind == kind)
                .filter_map(|part| Some((part, part.at?)))
                .collect();
            let mut gone: Vec<(&Part, Span)> = placed
                .iter()
                .copied()
                .filter(|(part, _)| out(part))
                .collect();
            gone.sort_by_key(|(_, at)| std::cmp::Reverse(at.start));
            for (part, at) in &gone {
                let heading = kind.heading(&part.name);
                let section = step.prompt.get(at.start..at.start + at.len);
                if !section.is_some_and(|s| s.starts_with(&heading) && s.ends_with('\n')) {
                    bail!(
                        "step '{}': its prompt no longer has {kind} {} where it was put, so what \
                         its sharing scope keeps from {} can't be left out: nothing of it is sent",
                        self.id,
                        part.name,
                        receiver.name
                    );
                }
                remove(&mut step, *at);
            }
            if gone.is_empty() || gone.len() < placed.len() {
                continue;
            }
            // Nothing is left under its heading: that goes too.
            let (start, empty) = match kind {
                Kind::Topic => {
                    let first = gone.iter().map(|(_, at)| at.start).min().unwrap_or(0);
                    let start = first.saturating_sub(KNOWLEDGE.len());
                    (start, format!("{KNOWLEDGE}\n---\n"))
                }
                Kind::Skill => (0, format!("{INSTRUCTIONS}\n---\n")),
            };
            if step
                .prompt
                .get(start..)
                .is_some_and(|rest| rest.starts_with(&empty))
            {
                remove(
                    &mut step,
                    Span {
                        start,
                        len: empty.len(),
                    },
                );
            }
        }
        let skill_out = |name: &str| {
            left_out
                .iter()
                .any(|part| part.kind == Kind::Skill && part.name == name)
        };
        step.skills.retain(|name| !skill_out(name));
        step.skill_sections
            .retain(|section| !skill_out(&section.name));
        Ok((Cow::Owned(step), left_out))
    }
}

/// Takes `span` out of `step`'s prompt; the parts after it move back.
fn remove(step: &mut Step, span: Span) {
    step.prompt
        .replace_range(span.start..span.start + span.len, "");
    for part in &mut step.shared {
        if let Some(at) = &mut part.at
            && at.start > span.start
        {
            at.start -= span.len;
        }
    }
}

/// What the plan check warns of `step`'s knowledge (#1551): each topic and profile skill its
/// prompt would take to a peer of `receivers` (the peer it names, or each member of its squad
/// it may run on) outside the topic's or skill's sharing scope, by its name, scope, size and
/// hash, never its text, with those peers. When the step goes to one of them, it waits for the
/// owner's approval. What can't be read is the plan check's to report elsewhere.
pub(crate) fn scope_warnings(
    step: &Step,
    kb: &crate::knowledge::KnowledgeBase,
    skills: &crate::skills::Skills,
    receivers: &[(String, EndpointId)],
    recipients: &Recipients,
    squads: &SquadStore,
) -> Vec<String> {
    let mut parts: Vec<Part> = Vec::new();
    if !step.context.is_empty()
        && let Ok(found) = kb.step_context(&step.context)
    {
        parts.extend(found.parts);
    }
    if let Ok(found) = skills.step_sections(&step.skills, step.share.as_deref()) {
        parts.extend(found.parts);
    }
    let mut warnings = Vec::new();
    // A private one goes into no step's prompt: nothing waits for it.
    for part in parts.iter().filter(|part| part.at.is_some()) {
        let outside: Vec<&str> = receivers
            .iter()
            .filter(|(name, id)| !Receiver::peer(recipients, squads, name, id).takes(&part.scope))
            .map(|(name, _)| name.as_str())
            .collect();
        if outside.is_empty() {
            continue;
        }
        let (who, when) = match outside.as_slice() {
            [one] => ((*one).to_owned(), format!("when it goes to {one}")),
            more => (more.join(", "), "when it goes to one of them".to_owned()),
        };
        warnings.push(format!(
            "{} is outside its sharing scope for {who}: {when}, the step waits for your \
             approval to share it, and runs without it if you refuse",
            part.named()
        ));
    }
    warnings
}

/// What a step's card says of the parts its peer `to` didn't get (see [`Step::for_receiver`]):
/// each by its name, scope, size and hash, never its text; none if it got them all.
pub(crate) fn kept_note(left_out: &[Part], to: &str) -> Option<String> {
    if left_out.is_empty() {
        return None;
    }
    let named: Vec<String> = left_out.iter().map(Part::named).collect();
    Some(format!(
        "not sent to {to}, outside their sharing scope: {}",
        named.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::KnowledgeBase;
    use crate::plan::{Plan, Squad};
    use crate::skills::Skills;

    /// A prepared step's prompt has its private topic nowhere; the owner's own peer gets the
    /// rest, a peer its scope names gets what is shared with it, and another person's peer gets
    /// what any peer may have, as if the step named nothing else: headings with nothing left
    /// under them go too, and so do the names and sections of the skills it doesn't get. The
    /// card names what wasn't sent by its name, size and hash, never its text.
    #[test]
    fn a_step_leaves_out_of_a_peers_prompt_what_their_scopes_keep_from_it() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        kb.write("notes", "Own notes.", "").unwrap();
        std::fs::write(kb.dir().join("shared.md"), "Shared notes.\n").unwrap();
        kb.write("boxes", "Devbox notes.", "").unwrap();
        let devboxes = Scope::parse("peers", &[], &["#devboxes".to_owned()]).unwrap();
        kb.set_sharing("boxes", Some(devboxes), None).unwrap();
        kb.write("diary", "My week.", "").unwrap();
        kb.set_sharing("diary", None, Some(true)).unwrap();
        skills.add("style", "Use tabs.").unwrap();
        skills.set_scope("style", Scope::Own).unwrap();
        let prepared = |text: &str| Plan::parse(text).unwrap().prepare(&kb, &skills).unwrap();
        let ready = prepared("a @x skill=style,code-review context=notes,shared,boxes,diary Do it");
        let step = &ready.steps[0];
        assert!(!step.prompt.contains("My week."), "{}", step.prompt);
        for part in ["Own notes.", "Shared notes.", "Devbox notes.", "Use tabs."] {
            assert!(step.prompt.contains(part), "{part}: {}", step.prompt);
        }

        let squads = SquadStore {
            squads: vec![Squad {
                name: "devboxes".into(),
                members: vec!["box1".into()],
            }],
        };
        let to = |name: &str, own: bool| Receiver {
            name: name.to_owned(),
            own,
            squads: &squads,
        };
        let names =
            |parts: &[Part]| -> Vec<String> { parts.iter().map(|p| p.name.clone()).collect() };
        let (mine, out) = step.for_receiver(&to("w", true)).unwrap();
        assert_eq!(
            (mine.prompt.as_str(), names(&out)),
            (step.prompt.as_str(), vec!["diary".into()])
        );

        let (boxed, out) = step.for_receiver(&to("box1", false)).unwrap();
        let expected = prepared("a @x skill=code-review context=shared,boxes Do it");
        assert_eq!(boxed.prompt, expected.steps[0].prompt);
        assert_eq!(names(&out), ["diary", "notes", "style"]);

        let (theirs, out) = step.for_receiver(&to("bob", false)).unwrap();
        let expected = &prepared("a @x skill=code-review context=shared Do it").steps[0];
        assert_eq!(theirs.prompt, expected.prompt);
        assert_eq!(theirs.skills, ["code-review"]);
        assert_eq!(theirs.skill_sections, expected.skill_sections);
        assert_eq!(names(&theirs.shared), ["shared"]);
        let note = kept_note(&out, "bob").unwrap();
        let hash = crate::evidence::sha256_hex(b"Own notes.");
        assert!(
            note.starts_with("not sent to bob, outside their sharing scope: topic diary (private")
                && note.contains(&format!(
                    "topic notes (own, 10 characters, SHA-256 {}…)",
                    &hash[..12]
                ))
                && note.contains("topic boxes (peers #devboxes, 13 characters")
                && note.contains("skill style (own, 9 characters"),
            "{note}"
        );
        assert!(
            !note.contains("Own notes.") && !note.contains("Use tabs."),
            "{note}"
        );

        let bare = prepared("a @x skill=style context=notes Do it");
        let (theirs, _) = bare.steps[0].for_receiver(&to("bob", false)).unwrap();
        assert_eq!(theirs.prompt, "Do it");
        assert!(theirs.skills.is_empty() && theirs.skill_sections.is_empty());
        // A prompt changed since it was prepared sends nothing.
        let mut changed = bare.steps[0].clone();
        changed.prompt.insert_str(0, "Changed. ");
        assert!(changed.for_receiver(&to("bob", false)).is_err());

        // An agent= step takes the skills its agent follows: a private one goes into no prompt,
        // not even by name, and one a peer's scope keeps from it is left out after the agent's
        // own instructions, which stay.
        skills.add("pricing", "Quote our margins.").unwrap();
        skills.set_scope("pricing", Scope::Private).unwrap();
        skills
            .add_agent("seller", "---\nskills: [pricing, style]\n---\nSell it.")
            .unwrap();
        let acting = prepared("a @x agent=seller context=notes Do it");
        let step = &acting.steps[0];
        assert!(!step.prompt.contains("margins"), "{}", step.prompt);
        assert_eq!(step.skills, ["style"]);
        let (mine, out) = step.for_receiver(&to("w", true)).unwrap();
        assert_eq!(names(&out), ["pricing"]);
        assert!(
            mine.prompt
                .contains("### Agent: seller\nSell it.\n\n### Skill: style\nUse tabs.")
                && mine.prompt.contains("Own notes."),
            "{}",
            mine.prompt
        );
        let (theirs, out) = step.for_receiver(&to("bob", false)).unwrap();
        assert_eq!(names(&out), ["notes", "pricing", "style"]);
        assert_eq!(
            theirs.prompt,
            "Follow these instructions:\n\n### Agent: seller\nSell it.\n\n---\nDo it"
        );
        assert!(theirs.skills.is_empty() && theirs.skill_sections.is_empty());
    }

    /// A step's send gate (#1551), on its own: each topic outside its scope for another
    /// person's peer waits for one approval, asked once, naming it by its name, scope, size and
    /// hash, the peer and why; approved, it goes, with who approved it for the audit; refused,
    /// it stays out and the card says by whom, or the step stops when the owner says so, and
    /// nothing else of it waits. Approved and widened for good, it isn't asked again, and its
    /// audit line says who approved it. With delegated knowledge approvals on, the boss
    /// approves only the topic without labels that isn't marked personal, and the audit line
    /// says so.
    #[tokio::test]
    async fn a_share_beyond_its_scope_waits_for_approval_and_the_boss_approves_only_what_delegation_covers()
     {
        use crate::agent::{AgentConfig, KNOWLEDGE_OWNER, Network};
        use crate::plan::RunContext;
        let mut config = AgentConfig::new("boss", iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(home.path(), "boss").unwrap();
        let (kb, skills) = (profile.knowledge(), profile.skills());
        kb.write("notes", "The API talks to Postgres.", "").unwrap();
        let general = ["General".to_owned()];
        let board = crate::knowledge::with_mark("Revenue is up.", &general);
        kb.write("board", &board, "").unwrap();
        kb.write("diary", "My week.", "").unwrap();
        kb.set_sharing("diary", None, Some(true)).unwrap();
        kb.set_sharing("diary", Some(Scope::Own), None).unwrap();
        let plan = Plan::parse("a @theirs context=notes,board,diary Do it")
            .unwrap()
            .prepare(&kb, &skills)
            .unwrap();
        let step = &plan.steps[0];
        let squads = SquadStore::default();
        let theirs = Receiver {
            name: "theirs".to_owned(),
            own: false,
            squads: &squads,
        };
        let id = iroh::SecretKey::generate().public();
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        let asked = || -> Vec<(u64, String)> {
            let asks = agent.knowledge_asks();
            asks.into_iter().map(|(id, ask)| (id, ask.name)).collect()
        };
        let answer = |share: bool, stop: bool| KnowledgeAnswer {
            share,
            by: KNOWLEDGE_OWNER.to_owned(),
            widened: None,
            stop,
        };

        let mut shares = Shares::new(&agent, &ctx);
        let Ok(Gate::Wait(text)) = shares.gate(&ctx, step, &theirs, &id) else {
            panic!("it waits");
        };
        let hash = crate::evidence::sha256_hex(b"The API talks to Postgres.");
        assert!(
            text.starts_with(&format!(
                "waits for your approval to share topic notes (own, 26 characters, SHA-256 {}…)",
                &hash[..12]
            )) && text.ends_with("with theirs, outside their sharing scope"),
            "{text}"
        );
        assert!(
            !text.contains("Postgres") && !text.contains("Revenue"),
            "{text}"
        );
        let first = asked();
        let names: Vec<&str> = first.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, ["notes", "board", "diary"]);
        let notes = agent.knowledge_ask(first[0].0).unwrap();
        assert_eq!(
            (notes.scope.as_str(), notes.chars, notes.sha256.as_str()),
            ("own", 26, hash.as_str())
        );
        assert_eq!(
            (notes.peer.as_str(), notes.peer_id),
            ("theirs", id.to_string())
        );
        assert!(notes.why.contains("theirs isn't one of your own peers"));
        assert!(matches!(
            shares.gate(&ctx, step, &theirs, &id),
            Ok(Gate::Wait(_))
        ));
        assert_eq!(asked(), first, "asked once");
        agent
            .answer_knowledge(first[0].0, answer(true, false))
            .unwrap();
        agent
            .answer_knowledge(first[2].0, answer(false, true))
            .unwrap();
        let Ok(Gate::Stop(why)) = shares.gate(&ctx, step, &theirs, &id) else {
            panic!("the owner stopped it");
        };
        assert!(
            why.starts_with("you refused to share topic diary (own, 8 characters"),
            "{why}"
        );
        assert!(asked().is_empty(), "nothing of a stopped step waits");
        drop(shares);

        // Refused without stopping: the step goes without them; approved, notes goes.
        let mut shares = Shares::new(&agent, &ctx);
        assert!(matches!(
            shares.gate(&ctx, step, &theirs, &id),
            Ok(Gate::Wait(_))
        ));
        let answers = [
            answer(true, false),
            answer(false, false),
            answer(false, false),
        ];
        for ((asked, _), answer) in asked().into_iter().zip(answers) {
            agent.answer_knowledge(asked, answer).unwrap();
        }
        let Ok(Gate::Send(sent, note)) = shares.gate(&ctx, step, &theirs, &id) else {
            panic!("it goes");
        };
        assert!(sent.step.prompt.contains("talks to Postgres"));
        assert!(!sent.step.prompt.contains("Revenue") && !sent.step.prompt.contains("My week"));
        let gone: Vec<(&str, Option<&str>)> = sent
            .shared
            .iter()
            .map(|(part, answer)| (part.name.as_str(), answer.as_ref().map(|a| a.by.as_str())))
            .collect();
        assert_eq!(gone, [("notes", Some(KNOWLEDGE_OWNER))]);
        let note = note.unwrap();
        assert!(
            note.contains("topic board (own")
                && note.ends_with("(refused: board by you, diary by you)"),
            "{note}"
        );
        drop(shares);

        // Delegated: the boss approves the unlabeled topic not marked personal, nothing else.
        profile.set_delegate_knowledge(true).unwrap();
        let mut shares = Shares::new(&agent, &ctx);
        assert!(matches!(
            shares.gate(&ctx, step, &theirs, &id),
            Ok(Gate::Wait(_))
        ));
        let waiting = asked();
        let names: Vec<&str> = waiting.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(
            names,
            ["board", "diary"],
            "labeled and personal: the owner's"
        );
        for (asked, _) in waiting {
            agent.answer_knowledge(asked, answer(false, false)).unwrap();
        }
        let Ok(Gate::Send(sent, _)) = shares.gate(&ctx, step, &theirs, &id) else {
            panic!("it goes");
        };
        let gone: Vec<(&str, Option<&str>)> = sent
            .shared
            .iter()
            .map(|(part, answer)| (part.name.as_str(), answer.as_ref().map(|a| a.by.as_str())))
            .collect();
        assert_eq!(gone, [("notes", Some(crate::signoff::DELEGATE))]);
        shares.audit(&ctx, &step.id, "theirs", &id, &sent.shared);
        let audited: Vec<String> = crate::audit::AuditLog::read_records(&profile.audit_path(), 10)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                crate::audit::AuditRecord::KnowledgeShare(share) => Some(share.describe()),
                _ => None,
            })
            .collect();
        assert_eq!(
            audited,
            [format!(
                "Shared topic notes (26 characters, SHA-256 {}…, scope own) with theirs for step \
                 a: approved by boss (delegated)",
                &hash[..12]
            )]
        );
        drop(shares);

        // Approved and widened for good as the web UI answers (the answer first, then the
        // wider scope): to a squad theirs isn't in, it isn't asked again; to theirs, it goes
        // within its scope now. Either way its audit line says who approved it, and how.
        profile.set_delegate_knowledge(false).unwrap();
        for to in ["#devboxes", "@theirs"] {
            kb.set_sharing("notes", Some(Scope::Own), None).unwrap();
            let mut shares = Shares::new(&agent, &ctx);
            assert!(matches!(
                shares.gate(&ctx, step, &theirs, &id),
                Ok(Gate::Wait(_))
            ));
            let wider = Scope::Own.widened(to).unwrap();
            for (asked, name) in asked() {
                let mut given = answer(name == "notes", false);
                given.widened = (name == "notes").then(|| wider.to_string());
                agent.answer_knowledge(asked, given).unwrap();
            }
            kb.set_sharing("notes", Some(wider), None).unwrap();
            let Ok(Gate::Send(sent, _)) = shares.gate(&ctx, step, &theirs, &id) else {
                panic!("it goes");
            };
            assert!(asked().is_empty(), "{to}: not asked again");
            let gone: Vec<(&str, Option<&str>)> = sent
                .shared
                .iter()
                .map(|(part, answer)| (part.name.as_str(), answer.as_ref().map(|a| a.by.as_str())))
                .collect();
            assert_eq!(gone, [("notes", Some(KNOWLEDGE_OWNER))], "{to}");
            shares.audit(&ctx, &step.id, "theirs", &id, &sent.shared);
        }
        let audited: Vec<String> = crate::audit::AuditLog::read_records(&profile.audit_path(), 10)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                crate::audit::AuditRecord::KnowledgeShare(share) => Some(share.describe()),
                _ => None,
            })
            .skip(1)
            .collect();
        let shared = |scope: &str| {
            format!(
                "Shared topic notes (26 characters, SHA-256 {}…, scope {scope}) with theirs for \
                 step a: approved by you, its scope now {scope}",
                &hash[..12]
            )
        };
        assert_eq!(
            audited,
            [shared("peers #devboxes"), shared("peers @theirs")]
        );

        // Widened for good since the plan was prepared, as an approval may leave it: it goes
        // within its scope now, and nobody is asked for it.
        profile.set_delegate_knowledge(false).unwrap();
        let wider = Scope::Own.widened("@theirs").unwrap();
        kb.set_sharing("notes", Some(wider), None).unwrap();
        let mut shares = Shares::new(&agent, &ctx);
        assert!(matches!(
            shares.gate(&ctx, step, &theirs, &id),
            Ok(Gate::Wait(_))
        ));
        let names: Vec<String> = asked().into_iter().map(|(_, name)| name).collect();
        assert_eq!(names, ["board", "diary"]);
        drop(shares);
        assert!(asked().is_empty());
        agent.shutdown().await;
    }
}
