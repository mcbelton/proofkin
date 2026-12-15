//! The Rule of Two (#2668): a handler may have at most two of these three legs and still act on
//! its own:
//!
//! - **untrusted**: it reads text someone untrusted wrote. It takes requests in Teams or the
//!   owner's mail, or everywhere, where anyone who can reach the owner writes. GitHub and Azure
//!   DevOps requests come only from the private repositories and projects Proofkin reads,
//!   which only people with access write in.
//! - **private**: it reaches private data: a skill, which carries the profile's knowledge, or
//!   an MCP tool, Work IQ's among them.
//! - **outside**: it changes state outside Proofkin on its own: an action at `auto`, by its
//!   policy or a repository's own (approving only in the repositories the owner opted in). A
//!   plan counts too: nothing holds the plan it starts to Proofkin alone, and its steps may
//!   write to its tracking issue or work item or open a pull request.
//!
//! With all three, `auto` asks the owner instead, for every change the handler proposes, on its
//! requests and on what it follows alike (see [`super::policies`]), saying why and which leg
//! to drop to let it act alone.

use serde::Serialize;

use super::handlers::{ActionKind, Handler, Policy, Where};

/// The untrusted leg, in the rule's words.
pub const UNTRUSTED: &str = "reads text someone untrusted wrote";
/// The private leg, in the rule's words.
pub const PRIVATE: &str = "reaches private data";
/// The outside leg, in the rule's words.
pub const OUTSIDE: &str = "changes things outside Proofkin on its own";

/// A handler's legs of the Rule of Two, whether `auto` asks instead by it, and, for each leg it
/// has, how the owner drops it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RuleOfTwo {
    pub untrusted: bool,
    pub private: bool,
    pub outside: bool,
    /// Whether it has all three, so that `auto` acts as `ask`.
    pub acts_as_ask: bool,
    /// One way to drop each leg it has, in the owner's words: "untick Teams", "remove Work
    /// IQ", "Reply → Practice".
    pub drop: Vec<String>,
}

impl RuleOfTwo {
    /// The legs of `handler`, whatever its mode.
    pub fn of(handler: &Handler) -> Self {
        let legs = [untrusted(handler), private(handler), outside(handler)];
        let [untrusted, private, outside] = legs.each_ref().map(Option::is_some);
        Self {
            untrusted,
            private,
            outside,
            acts_as_ask: untrusted && private && outside,
            drop: legs.into_iter().flatten().collect(),
        }
    }

    /// Why `auto` asks instead by the rule, if it does, naming the rule, the three legs and
    /// how to drop each.
    pub fn why(&self) -> Option<String> {
        self.acts_as_ask.then(|| {
            format!(
                "the Rule of Two: this handler {UNTRUSTED}, {PRIVATE} and {OUTSIDE}, so auto \
                 asks you; to let it act alone, drop one: {}",
                self.drop.join("; or ")
            )
        })
    }
}

const TEAMS: [Where; 3] = [Where::OneOnOne, Where::GroupChats, Where::Channels];

/// How to drop the untrusted leg, if `handler` has it.
fn untrusted(handler: &Handler) -> Option<String> {
    let everywhere = handler.places.is_empty();
    let teams = everywhere || handler.places.iter().any(|place| TEAMS.contains(place));
    let mail = everywhere || handler.places.contains(&Where::Mail);
    match (teams, mail) {
        (true, true) => Some("untick Teams and Mail".to_owned()),
        (true, false) => Some("untick Teams".to_owned()),
        (false, true) => Some("untick Mail".to_owned()),
        (false, false) => None,
    }
}

/// How to drop the private leg, if `handler` has it.
fn private(handler: &Handler) -> Option<String> {
    let mut parts = Vec::new();
    if handler.mcp.keys().any(|server| is_workiq(server)) {
        parts.push("remove Work IQ".to_owned());
    }
    match handler.skills.as_slice() {
        [] => {}
        [one] => parts.push(format!("remove the skill {one}")),
        skills => parts.push(format!("remove the skills {}", listed(skills))),
    }
    let servers: Vec<String> = handler
        .mcp
        .keys()
        .filter(|server| !is_workiq(server))
        .cloned()
        .collect();
    if !servers.is_empty() {
        parts.push(format!("remove the MCP tools of {}", listed(&servers)));
    }
    (!parts.is_empty()).then(|| parts.join(", and "))
}

/// `names` in words: "a", "a and b", "a, b and c".
pub(crate) fn listed(names: &[String]) -> String {
    match names {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => names.join(""),
    }
}

fn is_workiq(server: &str) -> bool {
    server.eq_ignore_ascii_case(crate::workiq::gateway::SERVER)
}

/// How to drop the outside leg, if `handler` has it: each action at `auto` set to practice.
fn outside(handler: &Handler) -> Option<String> {
    let mut parts = Vec::new();
    for (action, policies) in &handler.actions {
        let name = shown(*action);
        // Approving at auto acts only in the repositories the owner opted in.
        if policies.policy == Policy::Auto && *action != ActionKind::Approve {
            parts.push(format!("{name} → Practice"));
        }
        for (repo, policy) in &policies.repos {
            if *policy == Policy::Auto {
                parts.push(format!("{name} in {repo} → Practice"));
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(" and "))
}

/// `action`'s name as the web UI shows it.
fn shown(action: ActionKind) -> &'static str {
    match action {
        ActionKind::Reply => "Reply",
        ActionKind::ReplyMail => "Reply to the mail",
        ActionKind::Comment => "Comment",
        ActionKind::Review => "Review",
        ActionKind::Approve => "Approve",
        ActionKind::Plan => "Plan",
        ActionKind::File => "File",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::actions::handlers::ActionPolicy;

    fn three_legs() -> Handler {
        let mut handler = Handler::new("questions", "questions about widgets");
        handler.places = vec![Where::OneOnOne, Where::Github];
        handler.mcp.insert("workiq".into(), vec!["ask".into()]);
        handler
            .actions
            .insert(ActionKind::Reply, ActionPolicy::of(Policy::Auto));
        handler
    }

    #[test]
    fn a_handler_with_all_three_legs_acts_as_ask_and_says_how_to_drop_each() {
        let rule = RuleOfTwo::of(&three_legs());
        assert_eq!(
            rule,
            RuleOfTwo {
                untrusted: true,
                private: true,
                outside: true,
                acts_as_ask: true,
                drop: vec![
                    "untick Teams".into(),
                    "remove Work IQ".into(),
                    "Reply → Practice".into(),
                ],
            }
        );
        let why = rule.why().unwrap();
        assert!(why.starts_with("the Rule of Two: "), "{why}");
        assert!(why.contains("untrusted"), "{why}");
        assert!(why.contains("private"), "{why}");
        assert!(why.contains("outside Proofkin"), "{why}");
    }

    #[test]
    fn dropping_any_one_leg_lets_auto_act() {
        let mut no_untrusted = three_legs();
        no_untrusted.places = vec![Where::Github, Where::AzureDevops];
        let mut no_private = three_legs();
        no_private.mcp.clear();
        let mut no_outside = three_legs();
        no_outside
            .actions
            .insert(ActionKind::Reply, ActionPolicy::of(Policy::Practice));
        no_outside
            .actions
            .insert(ActionKind::Plan, ActionPolicy::of(Policy::Practice));
        for (handler, leg) in [
            (no_untrusted, "untrusted"),
            (no_private, "private"),
            (no_outside, "outside"),
        ] {
            let rule = RuleOfTwo::of(&handler);
            assert!(!rule.acts_as_ask, "without {leg}: {rule:?}");
            assert_eq!(rule.drop.len(), 2, "without {leg}: {rule:?}");
            assert_eq!(rule.why(), None);
        }
    }

    #[test]
    fn the_legs_name_every_place_tool_and_auto_action_to_drop() {
        let mut handler = Handler::new("reviews", "");
        handler.skills = vec!["release-notes".into(), "style".into()];
        handler.mcp.insert("tickets".into(), vec!["read".into()]);
        let mut approve = ActionPolicy::of(Policy::Auto);
        approve
            .repos
            .insert("github.com/contoso/widgets".into(), Policy::Auto);
        handler.actions.insert(ActionKind::Approve, approve);
        handler
            .actions
            .insert(ActionKind::Comment, ActionPolicy::of(Policy::Auto));
        let rule = RuleOfTwo::of(&handler);
        assert_eq!(
            rule.drop,
            vec![
                "untick Teams and Mail".to_owned(),
                "remove the skills release-notes and style, and remove the MCP tools of tickets"
                    .to_owned(),
                "Comment → Practice and Approve in github.com/contoso/widgets → Practice"
                    .to_owned(),
            ]
        );
        assert!(rule.acts_as_ask);
    }

    #[test]
    fn a_plan_at_auto_is_outside_proofkin() {
        let mut handler = three_legs();
        handler
            .actions
            .insert(ActionKind::Reply, ActionPolicy::of(Policy::Practice));
        handler
            .actions
            .insert(ActionKind::Plan, ActionPolicy::of(Policy::Auto));
        let rule = RuleOfTwo::of(&handler);
        assert!(rule.outside && rule.acts_as_ask, "{rule:?}");
        assert_eq!(rule.drop.last().unwrap(), "Plan → Practice");
    }
}
