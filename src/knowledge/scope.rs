//! Sharing scopes (#1551): who a knowledge topic or a profile skill may go to in a plan step's
//! prompt.
//!
//! - `private`: the boss only; never in a step's prompt.
//! - `own`: the owner's own peers (see [`crate::trust::TrustStore::owns`]): their digital
//!   workers, and the peers the allowlist says are theirs.
//! - `peers`: the owner's own, and the peers and the members of the squads it names.
//! - `any`: any peer, as every topic and skill went before scopes.
//!
//! A knowledge base and a skills folder each keep what their owner set in a [`FILE`] of their
//! own. A topic or skill it says nothing of has its default: a topic made before scopes keeps
//! `any`, as every skill does, and a topic made since starts as `own` (its record says it is
//! new). The owner can mark a topic personal, which makes it `private` until they give it
//! another scope; a topic made from Microsoft 365 content without label information is
//! `private` too, until its owner gives it a scope while it is. Privacy wins where those rules
//! meet. Microsoft 365 label grants apply on top of every scope (see
//! [`crate::plan::Recipients::refusal`]).
//!
//! The scope is decided for the peer that gets a step's prompt, when the step is sent (see
//! [`crate::plan::Plan::prepare`]). Outside the prompt that carries it, a topic or skill is named
//! by its name, size and hash ([`Part`]), never by its text.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The file a knowledge base or a skills folder keeps its sharing in.
pub const FILE: &str = "sharing.json";

/// Who a topic or profile skill may go to in a step's prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "lowercase")]
pub enum Scope {
    /// The boss only: never in a step's prompt.
    Private,
    /// The owner's own peers.
    Own,
    /// The owner's own peers, and these peers (by their names on the allowlist) and the
    /// members of these squads.
    Peers {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        peers: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        squads: Vec<String>,
    },
    /// Any peer.
    Any,
}

impl Scope {
    /// The scope the owner names: `private`, `own`, `any`, or `peers` with the `peers` and
    /// `squads` it goes to (a leading `@` or `#` is left out). Fails, saying why, on another
    /// name, a name that can't be a peer's or squad's, `peers` with none, or peers or squads
    /// given to another scope.
    pub fn parse(name: &str, peers: &[String], squads: &[String]) -> Result<Scope> {
        let names = |given: &[String], mark: char, what: &str| -> Result<Vec<String>> {
            let mut names = Vec::new();
            for name in given {
                let name = name.trim();
                let name = name.strip_prefix(mark).unwrap_or(name);
                if !crate::profile::name_ok(name) {
                    bail!("{name:?} can't name a {what}: use letters, digits, '-', '_' or '.'");
                }
                names.push(name.to_owned());
            }
            names.sort();
            names.dedup();
            Ok(names)
        };
        let (peers, squads) = (names(peers, '@', "peer")?, names(squads, '#', "squad")?);
        if squads.iter().any(|s| s == crate::plan::ANY_SQUAD) {
            bail!("#any is every peer on your allowlist: give the scope any instead");
        }
        let named = !peers.is_empty() || !squads.is_empty();
        let scope = match name.trim() {
            "private" => Scope::Private,
            "own" => Scope::Own,
            "any" => Scope::Any,
            "peers" if named => return Ok(Scope::Peers { peers, squads }),
            "peers" => bail!("name the peers or squads it may go to besides your own"),
            other => bail!("a scope is private, own, peers or any (got {other:?})"),
        };
        if named {
            bail!("only the peers scope names peers or squads");
        }
        Ok(scope)
    }

    /// Whether this scope takes peer `peer`: `own` says whether it is the owner's own, and
    /// `in_squad` whether it is a member of a squad.
    pub fn takes(&self, peer: &str, own: bool, in_squad: impl Fn(&str) -> bool) -> bool {
        match self {
            Scope::Private => false,
            Scope::Own => own,
            Scope::Peers { peers, squads } => {
                own || peers.iter().any(|p| p == peer) || squads.iter().any(|s| in_squad(s))
            }
            Scope::Any => true,
        }
    }

    /// This scope widened for good to take `to` as well, a peer (`@name`) or the members of a
    /// squad (`#name`), as an approval that says "always share with #devboxes" leaves it:
    /// `own` becomes `peers` with it and `peers` gains it; `any` takes everyone already, and
    /// `private` stays private: it never goes into a step's prompt.
    pub fn widened(self, to: &str) -> Result<Scope> {
        let to = to.trim();
        let (peer, squad) = if to.starts_with('@') {
            (Some(to.to_owned()), None)
        } else if to.starts_with('#') {
            (None, Some(to.to_owned()))
        } else {
            bail!("name a peer (@name) or a squad (#name) to share with, not {to:?}");
        };
        let (mut peers, mut squads) = match self {
            Scope::Private | Scope::Any => return Ok(self),
            Scope::Own => (Vec::new(), Vec::new()),
            Scope::Peers { peers, squads } => (peers, squads),
        };
        peers.extend(peer);
        squads.extend(squad);
        Scope::parse("peers", &peers, &squads)
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Scope::Private => f.write_str("private"),
            Scope::Own => f.write_str("own"),
            Scope::Peers { peers, squads } => {
                let named: Vec<String> = peers
                    .iter()
                    .map(|p| format!("@{p}"))
                    .chain(squads.iter().map(|s| format!("#{s}")))
                    .collect();
                write!(f, "peers {}", named.join(", "))
            }
            Scope::Any => f.write_str("any"),
        }
    }
}

/// What the owner set for one topic or skill.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The scope its owner gave it; none: its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<Scope>,
    /// Its owner gave it `scope` while the topic was Microsoft 365 content without label
    /// information, so the scope holds over that (see [`without_label_information`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub over_unlabeled: bool,
    /// Its owner marked the topic personal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
    /// A topic made since topics had scopes: its default is `own`, not `any`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
}

/// Why a topic or skill has its scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Its owner gave it.
    Chosen,
    /// Its default: `any` for a topic made before scopes and for a skill, `own` for a topic
    /// made since.
    Default,
    /// Its owner marked the topic personal: `private` until they give it another scope.
    Personal,
    /// The topic is Microsoft 365 content without label information: `private` until its
    /// owner gives it a scope.
    Unlabeled,
}

/// A topic's or skill's sharing now: its scope, why it has it, and whether the topic is
/// marked personal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sharing {
    #[serde(flatten)]
    pub scope: Scope,
    pub why: Why,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
}

/// Whether a topic's Microsoft 365 mark (see [`super::parse_mark`]) says nothing of its
/// content's labels: it names none, or names `unknown`, what Work IQ gave no label
/// information for.
pub fn without_label_information(labels: &[String]) -> bool {
    let unknown = crate::workiq::content::UNKNOWN;
    labels.iter().all(|l| l.trim().is_empty())
        || labels
            .iter()
            .any(|l| l.trim().eq_ignore_ascii_case(unknown))
}

/// The sharing of a topic with `record`, whose text has Microsoft 365 mark `mark` (none: it
/// isn't Microsoft 365 content).
pub fn topic_sharing(record: Option<&Record>, mark: Option<&[String]>) -> Sharing {
    let record = record.cloned().unwrap_or_default();
    let unlabeled = mark.is_some_and(without_label_information);
    let (scope, why) = match record.scope {
        Some(Scope::Private) if record.personal => (Scope::Private, Why::Personal),
        Some(scope) if !unlabeled || record.over_unlabeled => (scope, Why::Chosen),
        _ if unlabeled => (Scope::Private, Why::Unlabeled),
        _ if record.personal => (Scope::Private, Why::Personal),
        _ if record.new => (Scope::Own, Why::Default),
        _ => (Scope::Any, Why::Default),
    };
    Sharing {
        scope,
        why,
        personal: record.personal,
    }
}

/// The sharing of a profile skill with `record`.
pub fn skill_sharing(record: Option<&Record>) -> Sharing {
    let (scope, why) = match record.and_then(|r| r.scope.clone()) {
        Some(scope) => (scope, Why::Chosen),
        None => (Scope::Any, Why::Default),
    };
    Sharing {
        scope,
        why,
        personal: false,
    }
}

/// What the owner set for the topics of a knowledge base, or the skills of a skills folder,
/// by name ([`FILE`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeStore {
    #[serde(default)]
    pub records: BTreeMap<String, Record>,
}

impl ScopeStore {
    /// The store at `path`; empty if there is none. One that can't be read is an error: what
    /// it keeps from peers would go to them.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Changes the store at `path` under its lock; returns `change`'s result.
    pub fn update<T>(path: &Path, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut store = Self::load(path)?;
        let out = change(&mut store)?;
        crate::store::write_atomic(path, &serde_json::to_vec_pretty(&store)?)?;
        Ok(out)
    }

    pub fn get(&self, name: &str) -> Option<&Record> {
        self.records.get(name)
    }
}

/// What a [`Part`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Topic,
    Skill,
}

impl Kind {
    /// The heading its section in a prompt starts with.
    pub fn heading(self, name: &str) -> String {
        match self {
            Kind::Topic => format!("\n### Knowledge: {name}\n"),
            Kind::Skill => format!("\n### Skill: {name}\n"),
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Kind::Topic => "topic",
            Kind::Skill => "skill",
        })
    }
}

/// Where a section is in a prompt, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: usize,
    pub len: usize,
}

/// A topic or profile skill a step's prompt carries, or would but for its scope: named by its
/// name, size and hash, with its scope and where its section is in the prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub kind: Kind,
    pub name: String,
    pub scope: Scope,
    /// Its text's size in characters, and its SHA-256, as a prompt has it.
    pub chars: usize,
    pub sha256: String,
    /// Where its section is; none for a private one, which no step's prompt has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Span>,
    /// A topic its owner marked personal (see [`Sharing::personal`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
    /// A topic made from Microsoft 365 content: it has a mark, with labels or without.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub marked: bool,
}

impl Part {
    /// `text` (a topic's or a skill's, as a prompt has it) named as a part.
    pub fn of(kind: Kind, name: &str, scope: Scope, text: &str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            scope,
            chars: text.chars().count(),
            sha256: crate::evidence::sha256_hex(text.as_bytes()),
            at: None,
            personal: false,
            marked: false,
        }
    }

    /// Whether the boss may approve sharing it beyond its scope for its owner, when the owner
    /// turned on delegated knowledge approvals (see
    /// [`crate::profile::ProfileConfig::delegate_knowledge`]): only a topic without labels
    /// (no Microsoft 365 mark at all) that isn't marked personal. Never a skill, a private
    /// topic, one marked personal or one with a mark, labeled or not.
    pub fn delegable(&self) -> bool {
        self.kind == Kind::Topic && !self.personal && !self.marked && self.scope != Scope::Private
    }

    /// What a peer's task says of it: its kind, name, size and hash; not its scope, which
    /// names its owner's peers and squads.
    pub fn sent(&self) -> SharedKnowledge {
        SharedKnowledge {
            kind: self.kind,
            name: self.name.clone(),
            chars: self.chars,
            sha256: self.sha256.clone(),
        }
    }

    /// The part with its section `by` bytes further on.
    pub fn shifted(mut self, by: usize) -> Self {
        if let Some(at) = &mut self.at {
            at.start += by;
        }
        self
    }

    /// How a step's card names it: its kind, name, scope, size and hash, never its text.
    pub fn named(&self) -> String {
        format!(
            "{} {} ({}, {} characters, SHA-256 {}…)",
            self.kind,
            self.name,
            self.scope,
            crate::llm::thousands(self.chars as u64),
            &self.sha256[..self.sha256.len().min(12)]
        )
    }
}

/// A topic or profile skill of its requester's owner that a task's prompt carries, as the
/// task names it to the peer that runs it (see [`crate::llm::LlmTask::shared`]): the peer
/// keeps it, as its own topic or in what its memory learns, only once its owner approves that
/// on the peer (see [`crate::agent::ReceivedKnowledge`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedKnowledge {
    pub kind: Kind,
    pub name: String,
    /// Its text's size in characters, and its SHA-256, as the prompt has it.
    pub chars: usize,
    pub sha256: String,
}

impl SharedKnowledge {
    /// Its text in `prompt`, if the prompt has its section and the text there has its hash: a
    /// topic's inside its external-content envelope, a skill's under its heading.
    pub fn text_in(&self, prompt: &str) -> Option<String> {
        let heading = self.kind.heading(&self.name);
        let mut found = None;
        for (start, _) in prompt.match_indices(&heading) {
            let rest = &prompt[start + heading.len()..];
            let body = match self.kind {
                Kind::Topic => {
                    let open = format!(
                        "<{} source=\"knowledge:{}\">\n",
                        crate::boundary::TAG,
                        self.name
                    );
                    let close = format!("\n</{}>\n", crate::boundary::TAG);
                    rest.strip_prefix(&open)
                        .and_then(|inside| inside.find(&close).map(|end| &inside[..end]))
                }
                Kind::Skill => {
                    // Its text runs to the next section or the end of the instructions; a
                    // skill's own headings look the same, so its hash says which end is its.
                    let ends = rest
                        .match_indices("\n\n### ")
                        .chain(rest.match_indices("\n\n---\n"))
                        .map(|(end, _)| end);
                    ends.into_iter()
                        .find(|&end| {
                            crate::evidence::sha256_hex(&rest.as_bytes()[..end]) == self.sha256
                        })
                        .map(|end| &rest[..end])
                }
            };
            if let Some(body) = body
                && crate::evidence::sha256_hex(body.as_bytes()) == self.sha256
            {
                found = Some(body.to_owned());
                break;
            }
        }
        found
    }

    /// How a peer's owner sees it named: its kind, name, size and hash, never its text.
    pub fn named(&self) -> String {
        format!(
            "{} {} ({} characters, SHA-256 {}…)",
            self.kind,
            self.name,
            crate::llm::thousands(self.chars as u64),
            &self.sha256[..self.sha256.len().min(12)]
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|n| (*n).to_owned()).collect()
    }

    /// The peers scope takes the owner's own peers, the peers it names and its squads'
    /// members; what the owner types is checked, and an approval widens a scope for good.
    #[test]
    fn a_peers_scope_takes_the_owners_own_its_peers_and_squads_and_widens_for_good() {
        let devboxes = |squad: &str| squad == "devboxes";
        let nobody = |_: &str| false;
        let peers = Scope::parse(
            "peers",
            &names(&["@bob", "alice", "bob"]),
            &names(&["#devboxes"]),
        )
        .unwrap();
        assert_eq!(
            peers,
            Scope::Peers {
                peers: names(&["alice", "bob"]),
                squads: names(&["devboxes"]),
            }
        );
        assert_eq!(peers.to_string(), "peers @alice, @bob, #devboxes");
        for (name, peer, squads) in [
            ("peers", &[][..], &[][..]),
            ("own", &["alice"][..], &[][..]),
            ("peers", &["../x"][..], &[][..]),
            ("peers", &[][..], &["any"][..]),
            ("everyone", &[][..], &[][..]),
        ] {
            let parsed = Scope::parse(name, &names(peer), &names(squads));
            assert!(parsed.is_err(), "{name} {peer:?} {squads:?}: {parsed:?}");
        }

        assert!(!Scope::Private.takes("alice", true, devboxes));
        assert!(Scope::Own.takes("alice", true, nobody));
        assert!(!Scope::Own.takes("alice", false, devboxes));
        assert!(peers.takes("carol", true, nobody), "the owner's own too");
        assert!(peers.takes("alice", false, nobody));
        assert!(peers.takes("dave", false, devboxes) && !peers.takes("dave", false, nobody));
        assert!(Scope::Any.takes("dave", false, nobody));

        assert_eq!(
            Scope::Own.widened("#devboxes").unwrap(),
            Scope::Peers {
                peers: Vec::new(),
                squads: names(&["devboxes"]),
            }
        );
        let wider = peers.widened("@carol").unwrap();
        assert!(wider.takes("carol", false, nobody) && wider.takes("alice", false, nobody));
        assert_eq!(Scope::Any.widened("@carol").unwrap(), Scope::Any);
        assert_eq!(Scope::Private.widened("@carol").unwrap(), Scope::Private);
        assert!(Scope::Own.widened("carol").is_err());
    }
}
