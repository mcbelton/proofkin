//! What each turn's cost line on the Develop page says beside the tokens in and out: for a
//! Copilot session, how many premium requests a request to the turn's model counts as (its
//! multiplier, as the account of the agent the session runs on lists it, or none where that
//! list doesn't say), and what the session used up to and including the turn.

use super::*;
use crate::llm::Usage;
use crate::models::Offered;

/// The models the session's provider offers the account of the agent its turns run on, as
/// last listed: this agent's, or its peer's while it is connected (none otherwise).
pub(super) fn offered(s: &Shared, session: &Session) -> Vec<Offered> {
    let offers = match session.peer.as_deref() {
        None => s.agent.listed(),
        Some(name) => s
            .agent
            .peers()
            .into_iter()
            .find(|peer| peer.name == name)
            .map(|peer| peer.offers)
            .unwrap_or_default(),
    };
    offers.get(&session.provider).cloned().unwrap_or_default()
}

/// Each message's cost, in order: none for one that used nothing, else `session`, what the
/// session's turns used up to and including it, and for a Copilot session `premium`: the
/// model the turn ran on (`null` where neither its provider nor the session names it) and
/// its `multiplier` in `offered` (`null` where Proofkin doesn't know it, never a guess).
pub(super) fn costs(session: &Session, offered: &[Offered]) -> Vec<Option<Value>> {
    let mut total: Option<Usage> = None;
    session
        .messages
        .iter()
        .map(|message| {
            let used = message.usage.as_ref()?;
            let now = total
                .as_ref()
                .map_or_else(|| used.clone(), |t| t.plus(used));
            total = Some(now.clone());
            let mut cost = json!({ "session": now });
            if session.provider == Provider::Copilot {
                let model = message
                    .model
                    .as_deref()
                    .map(model_id)
                    .or(session.model.as_deref())
                    .filter(|m| !m.is_empty());
                cost["premium"] = json!({
                    "model": model,
                    "multiplier": model.and_then(|m| multiplier(offered, m)),
                });
            }
            Some(cost)
        })
        .collect()
}

/// The model a message names, without the reasoning and context it ran with:
/// `claude-opus-5.5 (high reasoning, 1M context)` is `claude-opus-5.5`.
fn model_id(shown: &str) -> &str {
    shown.split(" (").next().unwrap_or(shown).trim()
}

/// Model `id`'s multiplier in `offered`, if it is listed with one that is a number.
fn multiplier(offered: &[Offered], id: &str) -> Option<f64> {
    offered
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(id))?
        .multiplier
        .as_deref()?
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::develop::{FollowThrough, NamedBy};

    fn used(premium: Option<f64>) -> Option<Usage> {
        Some(Usage {
            input_tokens: Some(1000),
            output_tokens: Some(50),
            premium_requests: premium,
            ..Default::default()
        })
    }

    fn session(provider: Provider, model: Option<&str>, messages: Vec<Message>) -> Session {
        Session {
            id: "s1".into(),
            title: "A question".into(),
            folder: "app".into(),
            peer: None,
            project: None,
            provider,
            model: model.map(Into::into),
            effort: None,
            created_ms: 1,
            updated_ms: 1,
            mode: Mode::AskFirst,
            messages,
            follow: FollowThrough::default(),
            named_by: NamedBy::Message,
            pinned: false,
            archived_ms: None,
            deleted_ms: None,
            watch: None,
        }
    }

    fn offer(id: &str, multiplier: Option<&str>) -> Offered {
        Offered {
            id: id.into(),
            multiplier: multiplier.map(Into::into),
            ..Default::default()
        }
    }

    fn answer(model: &str, usage: Option<Usage>) -> Message {
        Message::answer("Done.", Some(model.into()), Vec::new(), 3).with_usage(usage)
    }

    #[tokio::test]
    async fn a_sessions_view_gives_each_turn_its_cost_from_the_agents_listed_models() {
        let f = super::super::tests::fixture(false).await;
        f.agent.set_offers(
            Provider::Copilot,
            vec![offer("fake-model", Some("3")), offer("other", Some("1"))],
        );
        let id = f.session().await;
        f.script(vec![vec![], vec![]]);
        let _ = f.ask(&id, "What does the parser do?").await.unwrap();
        f.messages(&id, 2).await;
        let _ = f.ask(&id, "And the lexer?").await.unwrap();
        let session = f.messages(&id, 4).await;
        assert!(session["messages"][0].get("cost").is_none());
        assert_eq!(
            session["messages"][3]["cost"],
            json!({
                "session": { "input_tokens": 2000, "output_tokens": 100 },
                "premium": { "model": "fake-model", "multiplier": 3.0 },
            })
        );
        f.agent.shutdown().await;
    }

    #[test]
    fn a_copilot_turn_costs_its_models_multiplier_and_the_session_total_so_far() {
        let session = session(
            Provider::Copilot,
            Some("claude-opus-5.5"),
            vec![
                Message::owner("What does the parser do?", 2),
                answer("claude-opus-5.5 (high reasoning)", used(Some(3.0))),
                Message::owner("And the lexer?", 4),
                answer("gpt-5.5-mini", used(Some(0.5))),
            ],
        );
        let offered = [
            offer("Claude-Opus-5.5", Some("3")),
            offer("gpt-5.5-mini", Some("0.5")),
        ];
        let costs = costs(&session, &offered);
        assert_eq!(costs[0], None, "the owner's message used nothing");
        assert_eq!(
            costs[1],
            Some(json!({
                "session": { "input_tokens": 1000, "output_tokens": 50, "premium_requests": 3.0 },
                "premium": { "model": "claude-opus-5.5", "multiplier": 3.0 },
            }))
        );
        assert_eq!(costs[2], None);
        assert_eq!(
            costs[3],
            Some(json!({
                "session": { "input_tokens": 2000, "output_tokens": 100, "premium_requests": 3.5 },
                "premium": { "model": "gpt-5.5-mini", "multiplier": 0.5 },
            }))
        );
    }

    #[test]
    fn a_multiplier_proofkin_does_not_know_is_null_never_guessed() {
        // A turn that ended without an answer names no model: the session's is the one it
        // ran on.
        let stopped = Message::ended(Ended::Failed, "It stopped.", Vec::new(), 3);
        let named = session(
            Provider::Copilot,
            Some("mystery-model"),
            vec![
                stopped.clone().with_usage(used(None)),
                answer("unpriced", used(Some(1.0))),
            ],
        );
        let offered = [offer("unpriced", None), offer("other", Some("1"))];
        let listed = costs(&named, &offered);
        let premium = |i: usize| listed[i].as_ref().unwrap()["premium"].clone();
        assert_eq!(
            premium(0),
            json!({ "model": "mystery-model", "multiplier": null }),
            "not listed"
        );
        assert_eq!(
            premium(1),
            json!({ "model": "unpriced", "multiplier": null }),
            "listed without one"
        );

        // Nothing listed, and no model named: the provider's own default, not known.
        let unnamed = session(
            Provider::Copilot,
            None,
            vec![stopped.with_usage(used(None))],
        );
        assert_eq!(
            costs(&unnamed, &[])[0].as_ref().unwrap()["premium"],
            json!({ "model": null, "multiplier": null })
        );
    }

    #[test]
    fn a_claude_turn_has_no_premium_requests_only_the_session_total_so_far() {
        let mut usage = used(None).unwrap();
        usage.cost_usd = Some(0.25);
        let session = session(
            Provider::Claude,
            None,
            vec![
                answer("claude-opus-5.5", Some(usage.clone())),
                answer("claude-opus-5.5", Some(usage)),
            ],
        );
        let costs = costs(&session, &[offer("claude-opus-5.5", Some("3"))]);
        assert_eq!(
            costs[1],
            Some(json!({
                "session": { "input_tokens": 2000, "output_tokens": 100, "cost_usd": 0.5 },
            }))
        );
    }
}
