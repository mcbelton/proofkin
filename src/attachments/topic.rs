//! Saving a message's attachment as a knowledge topic (#1840). The plan drafter offers it, so
//! the plan's steps get the attachment with `context=` under the topic's sharing scope (see
//! [`crate::knowledge::scope`]), never beyond it. A Word or PDF file picked from Microsoft 365
//! keeps its sensitivity label as imported knowledge does: the topic is marked with it (see
//! [`crate::knowledge::with_mark`]), so a peer whose grant lacks the label never gets it, and
//! it can't be saved with a scope that would share it beyond its label ([`beyond_labels`]).

use anyhow::{Result, bail};

use super::{AttachedText, Source};
use crate::knowledge::KnowledgeBase;
use crate::knowledge::scope::{Scope, Sharing};
use crate::plan::{Recipients, SquadStore};

/// Why sharing a topic with `scope` would share Microsoft 365 content with `labels` beyond
/// them, if it would: `any` takes every peer, those not on the allowlist yet too; another
/// scope, a peer it takes (on the allowlist, named by it, or a member of a squad it names) whose
/// grant doesn't cover the labels (the owner's digital workers may have all). `private` never
/// would: no step's prompt has it.
pub fn beyond_labels(
    scope: &Scope,
    labels: &[String],
    recipients: &Recipients,
    squads: &SquadStore,
) -> Option<String> {
    let shown = labels.join(", ");
    let mut names: Vec<String> = match scope {
        Scope::Private => return None,
        Scope::Any => {
            return Some(format!(
                "scope any shares it with every peer, also those whose grant doesn't include \
                 {shown}"
            ));
        }
        Scope::Own => Vec::new(),
        Scope::Peers {
            peers,
            squads: named,
        } => peers
            .iter()
            .cloned()
            .chain(
                named
                    .iter()
                    .filter_map(|squad| squads.get(squad))
                    .flat_map(|squad| squad.members.iter().cloned()),
            )
            .collect(),
    };
    for peer in &recipients.trust.peers {
        let own = recipients.trust.owns(&recipients.own, &peer.id);
        let takes = scope.takes(&peer.name, own, |squad| {
            squads.is_any(squad)
                || squads
                    .get(squad)
                    .is_some_and(|s| s.members.iter().any(|m| m == &peer.name))
        });
        if takes {
            names.push(peer.name.clone());
        }
    }
    names.sort();
    names.dedup();
    let outside: Vec<String> = names
        .into_iter()
        .filter(|name| {
            let audience = recipients
                .trust
                .get_by_name(name)
                .and_then(|peer| recipients.audience_of(&peer.id));
            !super::may_have(audience.as_ref(), labels)
        })
        .collect();
    (!outside.is_empty()).then(|| {
        format!(
            "scope {scope} shares it with {}, whose grant doesn't include {shown}",
            outside.join(", ")
        )
    })
}

/// Saves `attached` as knowledge topic `topic` of `kb` (an existing one only with `replace`),
/// shared with `scope`, as the owner asks; returns its sharing now. Its text goes in as it was
/// attached (redacted and cut), with a note of where it came from; Microsoft 365 content is
/// marked with its labels, and refused, writing nothing, with a scope that would share it
/// beyond them (see [`beyond_labels`]). A topic attached to a message is one already.
pub fn save(
    kb: &KnowledgeBase,
    attached: &AttachedText,
    topic: &str,
    scope: Scope,
    replace: bool,
    recipients: &Recipients,
    squads: &SquadStore,
) -> Result<Sharing> {
    if attached.source == Source::Topic {
        bail!(
            "{} is a knowledge topic already: a step gets it with context={}",
            attached.name,
            attached.name
        );
    }
    if !crate::profile::name_ok(topic) {
        bail!("{topic:?} can't name a topic: use letters, digits, '-', '_' or '.'");
    }
    crate::knowledge::check_writable(topic)?;
    if let Some(labels) = &attached.labels
        && let Some(why) = beyond_labels(&scope, labels, recipients, squads)
    {
        let shown = labels.join(", ");
        bail!(
            "{} {} has the Microsoft 365 sensitivity label {shown}, and a topic made from it \
             goes only to peers granted that label, but {why}. Save it private, or with a scope \
             whose peers are all granted {shown}",
            attached.source.named(),
            attached.name
        );
    }
    if !replace && kb.read_if_exists(topic)?.is_some() {
        bail!("the knowledge base has a topic '{topic}' already: save it under another name");
    }
    let text = match &attached.labels {
        Some(labels) => crate::knowledge::with_mark(&attached.text, labels),
        None => attached.text.clone(),
    };
    let note = format!(
        "{} {} attached to a message, saved by the owner",
        attached.source.named(),
        attached.name
    );
    kb.write(topic, &text, &note)?;
    kb.set_sharing(topic, Some(scope), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::{M365Grant, TrustStore, TrustedPeer};

    /// `name` on the allowlist, granted Microsoft 365 content with `labels` (none: no grant).
    fn peer(name: &str, labels: &[&str]) -> TrustedPeer {
        TrustedPeer {
            name: name.to_owned(),
            id: iroh::SecretKey::generate().public(),
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 100,
            access: crate::llm::Access::ReadOnly,
            shares: Vec::new(),
            m365: (!labels.is_empty()).then(|| M365Grant::from_labels(labels, false).unwrap()),
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    fn peers(names: &[&str]) -> Scope {
        let names: Vec<String> = names.iter().map(|n| format!("@{n}")).collect();
        Scope::parse("peers", &names, &[]).unwrap()
    }

    /// #1840: a Word or PDF file picked from Microsoft 365 keeps its sensitivity label when it
    /// is saved as a topic, marked as imported knowledge is, and it can't be saved shared beyond
    /// its label: not with `any`, nor with a scope that takes a peer whose grant lacks the
    /// label, which writes nothing. Private, or for peers all granted the label, it is saved,
    /// and a step's `context=` then carries its label to the peer that gets it.
    #[test]
    fn a_labeled_microsoft_365_document_cant_be_saved_as_a_topic_shared_beyond_its_label() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let mut trust = TrustStore::default();
        trust.peers.push(peer("bob", &["General"]));
        trust
            .peers
            .push(peer("carol", &["Confidential", "General"]));
        trust.peers.push(peer("dave", &[]));
        let recipients = Recipients::new(trust, Vec::new());
        let squads = SquadStore::default();
        let board = AttachedText::new(Source::Document, "Board.docx", "Revenue is up.")
            .with_labels(vec!["Confidential".to_owned()]);
        let save_as = |scope: Scope| save(&kb, &board, "board", scope, false, &recipients, &squads);

        for (scope, outside) in [
            (Scope::Any, "every peer"),
            (peers(&["bob"]), "bob"),
            (peers(&["carol", "dave"]), "dave"),
            (peers(&["erin"]), "erin"),
        ] {
            let shown = scope.to_string();
            let error = save_as(scope).unwrap_err().to_string();
            assert!(
                error.starts_with(
                    "document Board.docx has the Microsoft 365 sensitivity label Confidential"
                ),
                "{error}"
            );
            assert!(error.contains(outside), "{shown}: {error}");
            assert!(kb.read_if_exists("board").unwrap().is_none(), "{shown}");
        }

        let sharing = save_as(peers(&["carol"])).unwrap();
        assert_eq!(sharing.scope, peers(&["carol"]));
        let text = kb.read("board").unwrap();
        assert_eq!(
            crate::knowledge::parse_mark(&text),
            Some(vec!["Confidential".to_owned()])
        );
        assert!(text.contains("Revenue is up."), "{text}");
        assert_eq!(
            kb.marks(&["board".to_owned()]),
            Some(vec!["Confidential".to_owned()])
        );
        // Saved again, it replaces the topic only when the owner says so; private always fits.
        let again = save_as(Scope::Private).unwrap_err().to_string();
        assert!(again.contains("has a topic 'board' already"), "{again}");
        let private = save(
            &kb,
            &board,
            "board",
            Scope::Private,
            true,
            &recipients,
            &squads,
        )
        .unwrap();
        assert_eq!(private.scope, Scope::Private);

        // Without labels, a document follows the scope alone; a topic is one already.
        let notes = AttachedText::new(Source::Document, "notes.md", "Ship on Friday.");
        let any = save(
            &kb,
            &notes,
            "notes",
            Scope::Any,
            false,
            &recipients,
            &squads,
        )
        .unwrap();
        assert_eq!(any.scope, Scope::Any);
        assert_eq!(
            crate::knowledge::parse_mark(&kb.read("notes").unwrap()),
            None
        );
        let topic = AttachedText::new(Source::Topic, "notes", "Ship on Friday.");
        let error = save(
            &kb,
            &topic,
            "notes-2",
            Scope::Own,
            false,
            &recipients,
            &squads,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("is a knowledge topic already"), "{error}");
    }
}
