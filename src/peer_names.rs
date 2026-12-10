//! The names this agent's owner shows peers by (#1890): a peer's shown-as name, like
//! "Office 2" for `belton-devbox-office2`, kept in the profile under the peer's real name
//! (see [`crate::profile::ProfileConfig::peer_names`]). Only this agent's web UI shows it:
//! nothing of it goes to the peer, and plan text, `@peer` targets, squads, the CLI, the
//! allowlist and audit records keep the real name. Where the web UI takes a peer's name, as a
//! plan's step targets and Move to…, either name is taken and the real one saved (see
//! [`Names::real_targets`] and [`Names::real_move_target`]).

use std::collections::{BTreeMap, BTreeSet};

/// The longest shown-as name, in characters.
pub const MAX_SHOWN_AS_CHARS: usize = 64;

/// What `@name` means besides a peer: names a peer can't be shown as.
const RESERVED: &[&str] = &["me", crate::plan::WORKIQ_TARGET];

/// Why a shown-as name was refused, in the owner's words: nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Whether name `long` starts with name `short` as a whole word, followed by more words
/// ("Office 2" and "Office"): a step's `@Office 2` could read as either.
fn word_prefix(long: &str, short: &str) -> bool {
    long.strip_prefix(short)
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// The peers on the allowlist by their real names, and the shown-as names of those that have
/// one. A saved shown-as name of a peer no longer on the allowlist, or one that is now another
/// peer's real name or starts with one as a word, counts as none: each name points to exactly
/// one peer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// Real name → shown-as name.
    shown: BTreeMap<String, String>,
    /// The allowlist's real names.
    real: BTreeSet<String>,
}

impl Names {
    /// The names of the peers on the allowlist, `real`, with the shown-as names the profile
    /// keeps for them, `saved` (real name → shown-as name).
    pub fn new(real: impl IntoIterator<Item = String>, saved: &BTreeMap<String, String>) -> Self {
        let real: BTreeSet<String> = real.into_iter().collect();
        let shown = saved
            .iter()
            .filter(|(peer, shown)| {
                real.contains(*peer)
                    && !real
                        .iter()
                        .any(|name| name == *shown || word_prefix(shown, name))
            })
            .map(|(peer, shown)| (peer.clone(), shown.clone()))
            .collect();
        Self { shown, real }
    }

    /// The name peer `real` is shown as, if it has one.
    pub fn shown_as(&self, real: &str) -> Option<&str> {
        self.shown.get(real).map(String::as_str)
    }

    /// Every peer that has a shown-as name: real name → shown-as name.
    pub fn all(&self) -> &BTreeMap<String, String> {
        &self.shown
    }

    /// The real name of the peer shown as `name`, unless `name` is a real name itself.
    pub fn real_of_shown(&self, name: &str) -> Option<&str> {
        if self.real.contains(name) {
            return None;
        }
        self.shown
            .iter()
            .find(|(_, shown)| shown.as_str() == name)
            .map(|(real, _)| real.as_str())
    }

    /// `text`, the name the owner gives peer `real`, trimmed: none when it is empty or the
    /// peer's real name, which clears it. Refused, saying why, when it is more than one line
    /// or longer than [`MAX_SHOWN_AS_CHARS`] characters, starts with `@` or `#` or has a `:`
    /// (a step's target would read them as its own), is `me` or `workiq`, or is already the
    /// real or shown-as name of another peer, or `own`, this profile's name (whatever their
    /// case). Refused too when a step's `@name` could read as another name: when it starts
    /// with a peer's real name as a word ("office 2" next to peer `office`), or starts another
    /// peer's shown-as name as a word, or that name starts it.
    pub fn check(&self, real: &str, text: &str, own: &str) -> Result<Option<String>, Refused> {
        let text = text.trim();
        if text.is_empty() || text == real {
            return Ok(None);
        }
        let refuse = |why: String| Err(Refused(why));
        if text.chars().any(char::is_control) {
            return refuse("a peer's shown-as name is one line of text".to_owned());
        }
        let chars = text.chars().count();
        if chars > MAX_SHOWN_AS_CHARS {
            return refuse(format!(
                "a peer's shown-as name has at most {MAX_SHOWN_AS_CHARS} characters, not {chars}"
            ));
        }
        if text.starts_with(['@', '#']) || text.contains(':') {
            return refuse(format!(
                "{text:?} would read as a step's target: leave out '@', '#' and ':'"
            ));
        }
        let same = |name: &str| name.to_lowercase() == text.to_lowercase();
        if RESERVED.iter().any(|reserved| same(reserved)) {
            return refuse(format!(
                "@{text} already means something in a plan: pick another name"
            ));
        }
        if same(own) {
            return refuse(format!(
                "{text:?} is this agent's own name: pick another name"
            ));
        }
        let others = self.real.iter().filter(|peer| peer.as_str() != real);
        if let Some(peer) = others.clone().find(|peer| same(peer)) {
            return refuse(format!(
                "{text:?} is already the name of peer {peer}: pick another name"
            ));
        }
        if let Some(peer) = others
            .clone()
            .find(|peer| self.shown_as(peer).is_some_and(same))
        {
            return refuse(format!(
                "peer {peer} is already shown as {text:?}: pick another name"
            ));
        }
        // A step's `@Office 2` must point to one peer: not to a peer named `Office` (this one
        // too, whose folder would be lost), nor to one shown as `Office` or `Office 2 east`
        // (whatever their case).
        let lower = text.to_lowercase();
        let starts =
            |long: &str, short: &str| word_prefix(&long.to_lowercase(), &short.to_lowercase());
        if let Some(peer) = self.real.iter().find(|peer| starts(&lower, peer)) {
            return refuse(format!(
                "{text:?} starts with the name of peer {peer}, which a step's target would read: \
                 pick another name"
            ));
        }
        if let Some((peer, shown)) = self.shown.iter().find(|(peer, shown)| {
            peer.as_str() != real && (starts(&lower, shown) || starts(shown, &lower))
        }) {
            return refuse(format!(
                "peer {peer} is shown as {shown:?}, which a step's target could confuse with \
                 {text:?}: pick another name"
            ));
        }
        Ok(Some(text.to_owned()))
    }

    /// Plan text `text` with each step's `@peer` target that names a peer by its shown-as name
    /// (`@Office 2:app`) naming it by its real name (`@belton-devbox-office2:app`), as the
    /// plan is saved. Every other line, the steps' task text and a target that is a real name
    /// stay as they are.
    pub fn real_targets(&self, text: &str) -> String {
        if self.shown.is_empty() {
            return text.to_owned();
        }
        let indent = |line: &str| line.chars().take_while(|c| c.is_whitespace()).count();
        let mut out = String::with_capacity(text.len());
        // The indent of the step or `about:` line whose indented lines follow, as the plan's
        // parser reads them.
        let mut block: Option<usize> = None;
        for raw in text.split_inclusive('\n') {
            let line = raw.trim();
            if line.is_empty() || block.is_some_and(|base| indent(raw) > base) {
                out.push_str(raw);
                continue;
            }
            let first = line.split_whitespace().next().unwrap_or_default();
            let about = first.starts_with("about:");
            block = if line.starts_with("//") || (first.contains(':') && !about) {
                // Comments and the plan's settings (`claim:`, `tracker:`...) have no block.
                None
            } else {
                Some(indent(raw))
            };
            if about {
                out.push_str(raw);
                continue;
            }
            let start = raw.len() - raw.trim_start().len();
            let named = target_at(line).and_then(|at| {
                let (len, real) = self.real_target(&line[at + 1..])?;
                Some((start + at + 1, len, real))
            });
            match named {
                Some((at, len, real)) => {
                    out.push_str(&raw[..at]);
                    out.push_str(real);
                    out.push_str(&raw[at + len..]);
                }
                None => out.push_str(raw),
            }
        }
        out
    }

    /// The real name of the peer `rest` (the text after a step's `@`) starts with by its
    /// shown-as name, ended by its end, a space or a `:`, and how long that name is; none when
    /// it starts with a real name, or names no peer by its shown-as name.
    fn real_target(&self, rest: &str) -> Option<(usize, &str)> {
        let ended = |len: usize| {
            rest[len..]
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || c == ':')
        };
        let word = rest
            .find(|c: char| c.is_whitespace() || c == ':')
            .unwrap_or(rest.len());
        if self.real.contains(&rest[..word]) {
            return None;
        }
        self.shown
            .iter()
            .filter(|(_, shown)| rest.starts_with(shown.as_str()) && ended(shown.len()))
            .max_by_key(|(_, shown)| shown.len())
            .map(|(real, shown)| (shown.len(), real.as_str()))
    }

    /// Where Move to… sends a step, `to` (`@peer`, `#squad`, or a peer's shown-as name with or
    /// without its `@`), with a peer named by its real name.
    pub fn real_move_target(&self, to: &str) -> String {
        let given = to.trim();
        let name = given.strip_prefix('@').unwrap_or(given);
        match self.real_of_shown(name) {
            Some(real) => format!("@{real}"),
            None => to.to_owned(),
        }
    }
}

/// Where the target of step line `line` (trimmed) starts, its `@`, if it names a peer: after
/// the step's name, its `after` steps and its kind (`approve`, `team`, `pr`, or an
/// availability step's `online`, `pause` or `offline`).
fn target_at(line: &str) -> Option<usize> {
    let mut words = line
        .split_whitespace()
        .map(|word| (word.as_ptr() as usize - line.as_ptr() as usize, word));
    words.next()?;
    let mut next = words.next()?;
    if next.1 == "after" {
        words.next()?;
        next = words.next()?;
    }
    if matches!(
        next.1,
        "approve" | "team" | "pr" | "online" | "pause" | "offline"
    ) {
        next = words.next()?;
    }
    next.1.starts_with('@').then_some(next.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(saved: &[(&str, &str)]) -> Names {
        let real = ["belton-devbox-office2", "w1", "office"].map(String::from);
        let saved = saved
            .iter()
            .map(|(real, shown)| (real.to_string(), shown.to_string()))
            .collect();
        Names::new(real, &saved)
    }

    #[test]
    fn a_step_targeted_at_a_shown_as_name_is_saved_with_the_real_name() {
        let names = names(&[("belton-devbox-office2", "Office 2"), ("w1", "Build box")]);
        let text = "about: Ships it\n  @Office 2 isn't a target here\n\
                    impl @Office 2:app fix the @Office 2 bug\n\
                    check after impl @Build box run the tests\n  ask @Office 2 too\n\
                    ship after check pr @Office 2:app\n\
                    off offline @Office 2 now\n\
                    real @w1:app stays\n\
                    office @office keeps the real peer office\n\
                    squad #qa run them\n";
        let saved = names.real_targets(text);
        assert_eq!(
            saved,
            "about: Ships it\n  @Office 2 isn't a target here\n\
             impl @belton-devbox-office2:app fix the @Office 2 bug\n\
             check after impl @w1 run the tests\n  ask @Office 2 too\n\
             ship after check pr @belton-devbox-office2:app\n\
             off offline @belton-devbox-office2 now\n\
             real @w1:app stays\n\
             office @office keeps the real peer office\n\
             squad #qa run them\n"
        );
        let plan = crate::plan::Plan::parse(&saved).unwrap();
        let targets: Vec<String> = plan.steps.iter().map(|s| s.target.to_string()).collect();
        assert_eq!(
            targets,
            [
                "@belton-devbox-office2",
                "@w1",
                "@belton-devbox-office2",
                "@belton-devbox-office2",
                "@w1",
                "@office",
                "#qa"
            ]
        );
        // Move to… takes either name, with or without its '@', and keeps a real one.
        for to in ["@Office 2", "Office 2", " @Office 2 "] {
            assert_eq!(names.real_move_target(to), "@belton-devbox-office2", "{to}");
        }
        for to in ["@w1", "#qa", "@office"] {
            assert_eq!(names.real_move_target(to), to);
        }
        // Without shown-as names, the text is as it was.
        assert_eq!(Names::default().real_targets(text), text);
    }

    #[test]
    fn a_shown_as_name_points_to_one_peer() {
        let names = names(&[("w1", "Build box")]);
        let own = "boss";
        let set = |text: &str| names.check("belton-devbox-office2", text, own);
        assert_eq!(set("  Upstairs 2 "), Ok(Some("Upstairs 2".into())));
        assert_eq!(set(""), Ok(None));
        assert_eq!(
            set("belton-devbox-office2"),
            Ok(None),
            "its real name clears it"
        );
        assert_eq!(
            names.check("w1", "Build box", own),
            Ok(Some("Build box".into())),
            "its own shown-as name again"
        );
        for (text, why) in [
            (
                "W1",
                "\"W1\" is already the name of peer w1: pick another name",
            ),
            (
                "build BOX",
                "peer w1 is already shown as \"build BOX\": pick another name",
            ),
            (
                "Boss",
                "\"Boss\" is this agent's own name: pick another name",
            ),
            (
                "me",
                "@me already means something in a plan: pick another name",
            ),
            (
                "WorkIQ",
                "@WorkIQ already means something in a plan: pick another name",
            ),
            (
                "@Office",
                "\"@Office\" would read as a step's target: leave out '@', '#' and ':'",
            ),
            (
                "Office:2",
                "\"Office:2\" would read as a step's target: leave out '@', '#' and ':'",
            ),
            ("Office\n2", "a peer's shown-as name is one line of text"),
        ] {
            assert_eq!(set(text), Err(Refused(why.into())), "{text:?}");
        }
        let long = "x".repeat(MAX_SHOWN_AS_CHARS + 1);
        assert_eq!(
            set(&long),
            Err(Refused(
                "a peer's shown-as name has at most 64 characters, not 65".into()
            ))
        );
        // A saved name that is now another peer's real name, or of a peer no longer on the
        // allowlist, counts as none.
        let stale = names_with_gone();
        assert_eq!(stale.all().len(), 0);
        assert_eq!(stale.real_of_shown("office"), None);
    }

    fn names_with_gone() -> Names {
        let saved = [("w1", "office"), ("gone", "Gone")]
            .iter()
            .map(|(real, shown)| (real.to_string(), shown.to_string()))
            .collect();
        Names::new(["w1", "office"].map(String::from), &saved)
    }

    #[test]
    fn a_shown_as_name_a_step_would_read_as_another_peer_is_refused() {
        // Peer office2 shown as "office 2" next to a peer named office: a step's
        // `@office 2:app` reads as @office, with "2:app" as its task text, and the plan
        // goes to the wrong peer. So the name is refused, and a saved one counts as none.
        let saved = [("belton-devbox-office2".to_owned(), "office 2".to_owned())].into();
        let stale = Names::new(
            ["belton-devbox-office2", "office"].map(String::from),
            &saved,
        );
        let text = "impl @office 2:app Build it\n";
        assert_eq!(stale.shown_as("belton-devbox-office2"), None);
        assert_eq!(stale.real_targets(text), text);
        assert_eq!(stale.real_move_target("office 2"), "office 2");

        let names = names(&[("w1", "Build box")]);
        let set = |text: &str| names.check("belton-devbox-office2", text, "boss");
        for (text, why) in [
            (
                "Office 2",
                "\"Office 2\" starts with the name of peer office, which a step's target \
                 would read: pick another name",
            ),
            (
                "belton-devbox-office2 east",
                "\"belton-devbox-office2 east\" starts with the name of peer \
                 belton-devbox-office2, which a step's target would read: pick another name",
            ),
            (
                "build",
                "peer w1 is shown as \"Build box\", which a step's target could confuse with \
                 \"build\": pick another name",
            ),
            (
                "Build box east",
                "peer w1 is shown as \"Build box\", which a step's target could confuse with \
                 \"Build box east\": pick another name",
            ),
        ] {
            assert_eq!(set(text), Err(Refused(why.into())), "{text:?}");
        }
        assert_eq!(set("Builder"), Ok(Some("Builder".into())));
        assert_eq!(
            names.check("w1", "Build box east", "boss"),
            Ok(Some("Build box east".into())),
            "its own shown-as name doesn't stand in its way"
        );
    }
}
