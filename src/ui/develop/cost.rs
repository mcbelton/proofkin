//! What each turn's cost line on the Develop page says beside the tokens in and out: for a
//! Copilot session, how many premium requests a request to the turn's model counts as (its
//! multiplier, as the account of the agent the session runs on lists it, or none where that
//! list doesn't say), and what the session used up to and including the turn. And what keeping
//! watch costs a day (#2332, see [`watch_estimate`]).

use super::*;
use crate::llm::Usage;
use crate::models::{ModelChoice, Offered};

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

/// The models set for the session's provider on the agent its turns run on: this agent's, or
/// its peer's while it is connected (none otherwise).
fn choice(s: &Shared, session: &Session) -> ModelChoice {
    let models = match session.peer.as_deref() {
        None => s.agent.models(),
        Some(name) => s
            .agent
            .peers()
            .into_iter()
            .find(|peer| peer.name == name)
            .map(|peer| peer.models)
            .unwrap_or_default(),
    };
    crate::models::choice(&models, session.provider)
}

/// What keeping watch costs a day on Copilot (#2332), as the watch settings show it, at
/// `turns_per_day`: see [`estimate`]. None for a session on another provider, which bills its
/// own price.
pub(super) fn watch_estimate(s: &Shared, session: &Session, turns_per_day: u32) -> Option<Value> {
    (session.provider == Provider::Copilot).then(|| {
        estimate(
            session,
            &offered(s, session),
            &choice(s, session),
            turns_per_day,
        )
    })
}

/// What `session`'s turns cost a day at `turns_per_day`, with the models `offered` the account
/// of the agent they run on and those it lets them run on (`choice`): the model they run on
/// (`model`: the session's, else that agent's default, else the one its latest answer ran on;
/// null where none says), the premium requests a turn on it counts as (`multiplier`, as each
/// turn's cost line reads it: null where Proofkin doesn't know it, never a guess), the turns
/// (`turns_per_day`), and so the most premium requests they use a day
/// (`premium_requests_per_day`, null without a multiplier). When a turn counts as more than one
/// premium request, a lighter model to keep watch with (`lighter`: its `model`, `multiplier`
/// and `premium_requests_per_day`; null when none is, see [`lighter`]).
fn estimate(
    session: &Session,
    offered: &[Offered],
    choice: &ModelChoice,
    turns_per_day: u32,
) -> Value {
    let latest = || {
        let shown = session
            .messages
            .iter()
            .rev()
            .find_map(|m| m.model.as_deref())?;
        Some(model_id(shown).to_owned())
    };
    let model = session
        .model
        .clone()
        .or_else(|| choice.pick(None).ok().flatten())
        .or_else(latest)
        .filter(|m| !m.is_empty());
    let multiplier = model.as_deref().and_then(|m| multiplier(offered, m));
    let per_day = |x: f64| rounded(x * f64::from(turns_per_day));
    let lighter = match (&model, multiplier) {
        (Some(model), Some(x)) if x > 1.0 => lighter(offered, choice, model, x),
        _ => None,
    };
    json!({
        "model": model,
        "multiplier": multiplier,
        "turns_per_day": turns_per_day,
        "premium_requests_per_day": multiplier.map(per_day),
        "lighter": lighter.map(|(model, x)| json!({
            "model": model,
            "multiplier": x,
            "premium_requests_per_day": per_day(x),
        })),
    })
}

/// A lighter model than `current`, whose turns count as `x` premium requests each, to keep
/// watch with: of the models `offered` that are enabled and that `choice` lets a session ask
/// for, with a known multiplier under `x`, the dearest of those at one premium request a turn
/// or less (else of them all), of `current`'s vendor where one is, else the first listed. None
/// when there is none.
fn lighter(
    offered: &[Offered],
    choice: &ModelChoice,
    current: &str,
    x: f64,
) -> Option<(String, f64)> {
    let vendor = offered
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(current))
        .and_then(|m| m.vendor.as_deref());
    let cheaper: Vec<(&Offered, f64)> = offered
        .iter()
        .filter(|m| m.policy.is_none() && choice.allows(&m.id))
        .filter(|m| !m.id.eq_ignore_ascii_case(current))
        .filter_map(|m| Some((m, listed(m)?)))
        .filter(|(_, y)| *y < x)
        .collect();
    let standard: Vec<(&Offered, f64)> =
        cheaper.iter().copied().filter(|(_, y)| *y <= 1.0).collect();
    let pool = if standard.is_empty() {
        cheaper
    } else {
        standard
    };
    let best = pool.iter().map(|(_, y)| *y).reduce(f64::max)?;
    let dearest: Vec<&(&Offered, f64)> = pool.iter().filter(|(_, y)| best - y < 1e-9).collect();
    let (model, y) = dearest
        .iter()
        .find(|(m, _)| vendor.is_some() && m.vendor.as_deref() == vendor)
        .or(dearest.first())?;
    Some((model.id.clone(), *y))
}

/// `x` to two decimals, as premium requests are counted.
fn rounded(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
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
    listed(offered.iter().find(|m| m.id.eq_ignore_ascii_case(id))?)
}

/// The multiplier `model` is listed with, if it is a number.
fn listed(model: &Offered) -> Option<f64> {
    model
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
            made: Some(Vec::new()),
            follow: FollowThrough::default(),
            named_by: NamedBy::Message,
            pinned: false,
            archived_ms: None,
            deleted_ms: None,
            watch: None,
            factory: Default::default(),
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

    /// A Copilot model of `vendor`, at `multiplier` premium requests a request.
    fn priced(id: &str, vendor: &str, multiplier: &str) -> Offered {
        Offered {
            vendor: Some(vendor.into()),
            ..offer(id, Some(multiplier))
        }
    }

    /// Issue #2332: keeping watch costs a day its turns a day times its model's multiplier: 100
    /// turns on claude-opus-5.5 at 15 are 1,500 premium requests. A lighter model is suggested:
    /// the dearest at one premium request a turn or less that is enabled and the agent lets a
    /// session ask for, of the same vendor first; none for a model at one or less. The model
    /// is the session's, else its agent's default, else the one its latest answer ran on; where
    /// its multiplier isn't known, neither is the cost.
    #[test]
    fn keeping_watch_costs_its_turns_times_its_models_multiplier_and_names_a_lighter_model() {
        let offered = [
            priced("claude-opus-5.5", "Anthropic", "15"),
            priced("gpt-5.5", "OpenAI", "1"),
            priced("claude-sonnet-5.5", "Anthropic", "1"),
            priced("claude-haiku-5", "Anthropic", "0.33"),
            priced("gpt-5-mini", "OpenAI", "0"),
            Offered {
                policy: Some("disabled".into()),
                ..priced("claude-sonnet-6", "Anthropic", "1")
            },
        ];
        let any = ModelChoice::default();
        let opus = session(Provider::Copilot, Some("claude-opus-5.5"), Vec::new());
        assert_eq!(
            estimate(&opus, &offered, &any, 100),
            json!({
                "model": "claude-opus-5.5",
                "multiplier": 15.0,
                "turns_per_day": 100,
                "premium_requests_per_day": 1500.0,
                "lighter": {
                    "model": "claude-sonnet-5.5",
                    "multiplier": 1.0,
                    "premium_requests_per_day": 100.0,
                },
            })
        );
        let some = ModelChoice {
            allowed: vec![
                "claude-opus-5.5".into(),
                "gpt-5.5".into(),
                "claude-haiku-5".into(),
            ],
            ..ModelChoice::default()
        };
        assert_eq!(
            estimate(&opus, &offered, &some, 40)["lighter"],
            json!({ "model": "gpt-5.5", "multiplier": 1.0, "premium_requests_per_day": 40.0 }),
            "only a model the agent lets a session ask for"
        );
        let sonnet = session(Provider::Copilot, Some("claude-sonnet-5.5"), Vec::new());
        let light = estimate(&sonnet, &offered, &any, 100);
        assert_eq!(light["premium_requests_per_day"], 100.0);
        assert_eq!(light["lighter"], Value::Null, "light enough");

        let ran = answer("claude-opus-5.5 (high reasoning)", used(Some(15.0)));
        let unnamed = session(Provider::Copilot, None, vec![ran]);
        assert_eq!(
            estimate(&unnamed, &offered, &any, 10)["model"],
            "claude-opus-5.5"
        );
        let haiku = ModelChoice {
            default: Some("claude-haiku-5".into()),
            ..ModelChoice::default()
        };
        let by_default = estimate(&unnamed, &offered, &haiku, 30);
        assert_eq!(by_default["model"], "claude-haiku-5");
        assert_eq!(by_default["premium_requests_per_day"], 9.9);

        let mystery = session(Provider::Copilot, Some("o9"), Vec::new());
        assert_eq!(
            estimate(&mystery, &offered, &any, 100),
            json!({
                "model": "o9",
                "multiplier": null,
                "turns_per_day": 100,
                "premium_requests_per_day": null,
                "lighter": null,
            })
        );
    }

    /// Issue #2332: a Copilot session's watch says what keeping watch costs a day, from its
    /// model's multiplier as its agent lists it: at the 100 turns it would start with, then at
    /// the turns it keeps watch with.
    #[tokio::test]
    async fn a_sessions_watch_says_what_keeping_watch_costs_a_day() {
        let f = super::super::tests::fixture(false).await;
        f.agent.set_offers(
            Provider::Copilot,
            vec![
                offer("fake-model", Some("3")),
                offer("fake-mini", Some("0.5")),
            ],
        );
        let id = f.session().await;
        f.script(vec![vec![]]);
        let _ = f.ask(&id, "What does the parser do?").await.unwrap();
        let session = f.messages(&id, 2).await;
        assert_eq!(
            session["watch"]["estimate"],
            json!({
                "model": "fake-model",
                "multiplier": 3.0,
                "turns_per_day": 100,
                "premium_requests_per_day": 300.0,
                "lighter": {
                    "model": "fake-mini",
                    "multiplier": 0.5,
                    "premium_requests_per_day": 50.0,
                },
            })
        );
        let Json(keeping) = super::super::watch::set_scope(
            State(f.shared()),
            Path(id.clone()),
            Json(super::super::watch::ScopeBody {
                scope: crate::develop::Scope::Everything,
                runs_on: Some(crate::develop::WatchRunner::Executor),
                turns_per_day: Some(40),
            }),
        )
        .await
        .unwrap();
        assert_eq!(keeping["watch"]["keeping"], true, "{keeping}");
        let estimate = &keeping["watch"]["estimate"];
        assert_eq!(estimate["turns_per_day"], 40);
        assert_eq!(estimate["premium_requests_per_day"], 120.0);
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
