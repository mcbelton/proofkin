//! A lead session's conversation by pages (#3182), as every paged list is (see
//! [`crate::ui::pages`]): `GET /api/develop/sessions/{id}` with `limit`, `cursor` or `q`
//! answers the session with its newest messages, newest first, each a summary of what the
//! conversation draws of it, with `total`, `next` and `limit`; `GET
//! /api/develop/sessions/{id}/messages/{at}` answers one message whole, including its
//! attachments and the links to its images.

use std::collections::HashMap;

use super::*;
use crate::ui::pages::Page;
use axum::extract::Query;

/// The most characters of a message's text its summary has.
pub(super) const PREVIEW_CHARS: usize = 1000;

/// `GET /api/develop/sessions/{id}`: a session with its messages and running turn (see
/// [`view`]); asked for a page (`limit`, `cursor` or `q`: words of a message's text), with
/// that page of its messages (see [`page`]). Asked for none of them, the whole session, as
/// before them.
pub(in crate::ui) async fn read(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let Some(asked) = Page::asked(&query, &[], None)? else {
        return get(State(s), Path(id)).await;
    };
    let session = find(&s, &id)?;
    let mut view = view(&s, &session);
    // A refresh can push an open request past the newest page, even at the
    // maximum limit. Update retained rows by approval ID without their messages.
    if !query.contains_key("cursor")
        && asked.words.is_empty()
        && let Some(messages) = view["messages"].as_array()
    {
        let mut earlier = serde_json::Map::new();
        for message in messages.iter().rev().skip(asked.limit) {
            let approval = &message["approval"];
            if let (Some(id), Some(target)) = (approval["id"].as_str(), approval.get("tasks")) {
                earlier.insert(id.to_owned(), target.clone());
            }
        }
        if !earlier.is_empty() {
            view["earlier_tasks"] = Value::Object(earlier);
        }
    }
    page(&mut view, &asked);
    Ok(Json(view))
}

/// `GET /api/develop/sessions/{id}/messages/{at}`: message `at` of the session whole, as the
/// whole session's view has it, with its place (`at`).
pub(in crate::ui) async fn message(
    State(s): State<AppState>,
    Path((id, at)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let at: usize = at.parse().map_err(|_| not_found())?;
    let session = find(&s, &id)?;
    if at >= session.messages.len() {
        return Err(not_found());
    }
    let mut view = view(&s, &session);
    let mut message = view["messages"][at].take();
    message["at"] = json!(at);
    Ok(Json(message))
}

/// Keeps of session view `view`'s messages the page `asked` asks for of those with the
/// search's words, newest first, each as [`summary`] has it, with how many have them
/// (`total`), the cursor of the earlier page (`next`, none when it has no earlier message) and
/// the page's `limit`.
pub(super) fn page(view: &mut Value, asked: &Page) {
    let messages = match view["messages"].take() {
        Value::Array(messages) => messages,
        _ => Vec::new(),
    };
    let newest_first: Vec<(String, (usize, Value))> = messages
        .into_iter()
        .enumerate()
        .rev()
        .filter(|(_, message)| asked.matches(message["text"].as_str()))
        .map(|(at, message)| (at.to_string(), (at, message)))
        .collect();
    let page = asked.slice(newest_first);
    view["messages"] = page
        .items
        .into_iter()
        .map(|(_, (at, message))| summary(message, at))
        .collect();
    asked.fill(view, page.total, page.next);
}

/// Message `message` (as the session's view has it) at place `at`, as a page has it: its text
/// cut at [`PREVIEW_CHARS`] (`cut` when it was), its tool calls and events counted
/// (`tool_calls`, `failed_tool_calls` and `event_count`), its images and attachments counted
/// (`image_count` and `attachment_count`), and its request for approval without its arguments
/// unless it waits for the owner. Keep the approval's compact `tasks` target from the
/// whole session even when the answer or the start event isn't on this page.
pub(super) fn summary(mut message: Value, at: usize) -> Value {
    message["at"] = json!(at);
    if let Some(text) = message["text"].as_str()
        && let Some((end, _)) = text.char_indices().nth(PREVIEW_CHARS)
    {
        message["text"] = json!(&text[..end]);
        message["cut"] = json!(true);
    }
    if let Some(Value::Array(tools)) = message.as_object_mut().and_then(|m| m.remove("tools")) {
        let failed = tools.iter().filter(|call| call["error"] == true).count();
        message["tool_calls"] = json!(tools.len());
        message["failed_tool_calls"] = json!(failed);
    }
    for (field, count) in [
        ("events", "event_count"),
        ("images", "image_count"),
        ("attachments", "attachment_count"),
    ] {
        if let Some(Value::Array(items)) = message.as_object_mut().and_then(|m| m.remove(field)) {
            message[count] = json!(items.len());
        }
    }
    if let Some(approval) = message["approval"].as_object_mut()
        && approval.get("state").and_then(Value::as_str) != Some("waiting")
        && approval.remove("arguments").is_some()
    {
        approval.insert("arguments_left_out".to_owned(), json!(true));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::pages::http_get;

    /// A session view of `n` messages, `text i` each, every third a lead's answer with two
    /// tool calls (one failed) and an answered request for approval.
    fn view_of(n: usize) -> Value {
        let messages: Vec<Value> = (0..n)
            .map(|i| {
                if i % 3 == 2 {
                    json!({
                        "role": "lead", "text": format!("text {i}"), "at_ms": i,
                        "tools": [
                            { "name": "state", "arguments": {}, "result": "ok", "error": false },
                            { "name": "run_plan", "arguments": {}, "result": "no", "error": true },
                        ],
                        "approval": {
                            "id": "a", "tool": "run_plan", "arguments": { "plan": "x" },
                            "state": "approved",
                        },
                        "cost": { "session": {} },
                    })
                } else {
                    json!({ "role": "owner", "text": format!("text {i}"), "at_ms": i })
                }
            })
            .collect();
        json!({ "id": "s", "title": "T", "messages": messages, "turn": null })
    }

    fn ats(view: &Value) -> Vec<u64> {
        view["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["at"].as_u64().unwrap())
            .collect()
    }

    /// The page the query `pairs` ask for.
    fn asked(pairs: &[(&str, &str)]) -> Page {
        let query: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Page::of(&query, &[], None).unwrap()
    }

    /// #3182: a page has the newest messages before its cursor, newest first, the session's
    /// other fields as they are, how many messages it has and the cursor of the earlier page;
    /// walking the cursors gets every message once, and a search keeps the messages whose text
    /// has its words.
    #[test]
    fn a_sessions_page_has_its_newest_messages_first_and_the_cursor_walks_each_once() {
        let mut first = view_of(75);
        page(&mut first, &asked(&[]));
        assert_eq!(ats(&first), (45..75).rev().collect::<Vec<u64>>());
        assert_eq!(
            (first["total"].clone(), first["limit"].clone()),
            (json!(75), json!(30))
        );
        assert!(first["next"].is_string(), "{}", first["next"]);
        assert_eq!(
            (first["id"].clone(), first["title"].clone()),
            (json!("s"), json!("T"))
        );

        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut view = view_of(75);
            let mut pairs = vec![("limit", "20")];
            if let Some(cursor) = &cursor {
                pairs.push(("cursor", cursor.as_str()));
            }
            page(&mut view, &asked(&pairs));
            seen.extend(ats(&view));
            match view["next"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(seen, (0..75).rev().collect::<Vec<u64>>());

        let mut found = view_of(75);
        page(&mut found, &asked(&[("q", "TEXT 7")]));
        // Every word, anywhere in the text: "7" is in "text 67" too.
        assert_eq!(
            ats(&found),
            vec![74, 73, 72, 71, 70, 67, 57, 47, 37, 27, 17, 7]
        );
        assert_eq!(
            (found["total"].clone(), found["next"].clone()),
            (json!(12), Value::Null)
        );
    }

    /// #3182: a message on a page is a summary: its text cut, with `cut`, its tool calls and
    /// events counted, and an answered request for approval without its arguments; a request
    /// that waits keeps them, so its card can be answered.
    #[test]
    fn a_pages_message_is_a_summary_with_its_text_cut_and_its_calls_counted() {
        let mut view = view_of(3);
        page(&mut view, &asked(&[("limit", "10")]));
        let lead = &view["messages"][0];
        assert_eq!(lead["at"], 2);
        assert!(lead.get("tools").is_none());
        assert_eq!(
            (
                lead["tool_calls"].clone(),
                lead["failed_tool_calls"].clone()
            ),
            (json!(2), json!(1))
        );
        assert!(lead["approval"].get("arguments").is_none());
        assert_eq!(lead["approval"]["arguments_left_out"], true);
        assert_eq!(lead["approval"]["state"], "approved");
        assert_eq!(lead["cost"], json!({ "session": {} }));
        assert!(lead.get("cut").is_none());

        let long = "é".repeat(PREVIEW_CHARS + 5);
        let waiting = json!({
            "role": "lead", "text": long, "at_ms": 1,
            "events": [{ "kind": "pull_merged", "text": "merged" }],
            "approval": { "id": "b", "arguments": { "plan": "y" }, "state": "waiting" },
        });
        let shown = summary(waiting, 7);
        assert_eq!(
            shown["text"].as_str().unwrap().chars().count(),
            PREVIEW_CHARS
        );
        assert_eq!(shown["cut"], true);
        assert_eq!(shown["event_count"], 1);
        assert!(shown.get("events").is_none());
        assert_eq!(shown["approval"]["arguments"], json!({ "plan": "y" }));
    }

    /// The request alone must give the same target as its summary, with no read of
    /// the answer or event needed to expand it.
    async fn check_target(s: &AppState, path: &str, row: &Value, target: Value) {
        let approval = &row["approval"];
        if approval["state"] == "approved" {
            assert!(approval.get("tasks").is_some(), "{row}");
        }
        assert_eq!(approval["tasks"], target, "{row}");
        assert_eq!(approval["arguments_left_out"], true);
        assert!(approval.get("arguments").is_none());
        assert!(row.get("tools").is_none());
        assert!(row.get("events").is_none());
        let at = row["at"].as_u64().unwrap();
        let (status, _, full) = http_get(s, &format!("{path}/messages/{at}"), None).await;
        assert_eq!(status, 200);
        assert_eq!(full["approval"]["id"], approval["id"]);
        assert_eq!(full["approval"]["tasks"], target);
        assert!(full["approval"]["arguments"]["plan"].is_string());
    }

    #[tokio::test]
    async fn a_paged_approval_follows_its_waiting_id_to_a_pending_then_delivered_start() {
        use super::super::tests::{approve_asked, fixture, tools_of, use_tool};

        let f = fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let store = Sessions::of(&s.info.profile);
        let tools = tools_of(&f, &id, Mode::AskFirst);
        let plan = "ok approve @me Approve the release";
        let args = json!({ "issue": 5, "plan": plan });
        let (failed, text) = use_tool(&f, &tools, "run_plan_after", args).await;
        assert!(!failed, "{text}");
        let reply = approve_asked(&f, &tools).await;
        let waiting = &reply["result"]["waiting"];
        assert!(waiting.is_string());
        store
            .update(&id, |session| {
                for _ in 0..9 {
                    session.ask("How is it going?", now())?;
                    session.answer(Message::answer("Waiting.", None, vec![], now()));
                }
                Ok(())
            })
            .unwrap();

        let path = format!("/api/develop/sessions/{id}");
        let newest = format!("{path}?limit=20");
        let (_, _, first) = http_get(&s, &newest, None).await;
        assert_eq!(ats(&first), (1..=20).rev().collect::<Vec<_>>());
        let answer = &first["messages"][19];
        assert_eq!(answer["tool_calls"], 1);
        assert!(answer.get("tools").is_none());
        let older = format!("{newest}&cursor={}", first["next"].as_str().unwrap());
        let (_, tag, page) = http_get(&s, &older, None).await;
        assert_eq!(ats(&page), [0]);
        let row = &page["messages"][0];
        assert_eq!(row["approval"]["id"], answer["answers"]);
        let approval = answer["answers"].as_str().unwrap();
        assert_eq!(
            first["earlier_tasks"][approval],
            json!({ "waiting": waiting })
        );
        assert!(!page.to_string().contains(plan));
        check_target(&s, &path, row, json!({ "waiting": waiting })).await;

        f.github
            .items
            .lock()
            .unwrap()
            .insert((after::ItemKind::Issue, 5), after::ItemState::Completed);
        after::check(&s).await;
        s.develop.follow.stop();
        let plan = s.tasks.lock().unwrap().iter().find_map(|t| t.plan).unwrap();
        let target = json!({ "plan": plan });
        let (status, _, refreshed) = http_get(&s, &older, Some(&tag)).await;
        assert_eq!(status, 200);
        assert!(refreshed["follow"]["pending"].as_u64().unwrap() > 0);
        check_target(&s, &path, &refreshed["messages"][0], target.clone()).await;

        store
            .update(&id, |session| {
                assert!(session.wake(now()));
                Ok(())
            })
            .unwrap();
        let (_, _, reload) = http_get(&s, &newest, None).await;
        assert_eq!(reload["earlier_tasks"][approval], target);
        let event = &reload["messages"][0];
        assert!(event["event_count"].as_u64().unwrap() > 0);
        assert!(event.get("events").is_none());
        let (_, _, page) = http_get(&s, &older, None).await;
        check_target(&s, &path, &page["messages"][0], target.clone()).await;
        let (_, _, full) = http_get(&s, &path, None).await;
        assert_eq!(full["messages"][0]["approval"]["tasks"], target);
        assert_eq!(full["messages"][1]["tools"][0]["name"], "run_plan_after");
        assert!(full["messages"][21]["events"].is_array());
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_cancelled_pull_request_wait_does_not_link_to_a_later_immediate_start() {
        use super::super::tests::{approve_asked, fixture, tools_of, use_tool};

        let f = fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let path = format!("/api/develop/sessions/{id}");
        let newest = format!("{path}?limit=20");
        let args = json!({ "pull_request": 12, "plan": "ok approve @me Approve the release" });
        let tools = tools_of(&f, &id, Mode::AskFirst);
        let (failed, text) = use_tool(&f, &tools, "run_plan_after", args.clone()).await;
        assert!(!failed, "{text}");
        let reply = approve_asked(&f, &tools).await;
        let waiting = reply["result"]["waiting"].as_str().unwrap();
        let (_, tag, page) = http_get(&s, &newest, None).await;
        let row = page["messages"].as_array().unwrap().last().unwrap();
        check_target(&s, &path, row, json!({ "waiting": waiting })).await;
        let _ = after::cancel(State(s.clone()), Path(waiting.to_owned()))
            .await
            .unwrap();
        s.develop.follow.stop();
        let (status, _, cancelled) = http_get(&s, &newest, Some(&tag)).await;
        assert_eq!(status, 200);
        let row = cancelled["messages"].as_array().unwrap().last().unwrap();
        check_target(&s, &path, row, Value::Null).await;

        f.github
            .items
            .lock()
            .unwrap()
            .insert((after::ItemKind::PullRequest, 12), after::ItemState::Merged);
        let tools = tools_of(&f, &id, Mode::AskFirst);
        let (failed, text) = use_tool(&f, &tools, "run_plan_after", args).await;
        assert!(!failed, "{text}");
        let reply = approve_asked(&f, &tools).await;
        let plan = reply["result"]["plan"].as_u64().unwrap();
        let (_, _, reload) = http_get(&s, &newest, None).await;
        let requests: Vec<_> = reload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["approval"].is_object())
            .collect();
        assert_eq!(requests.len(), 2);
        check_target(&s, &path, requests[0], json!({ "plan": plan })).await;
        check_target(&s, &path, requests[1], Value::Null).await;
        f.agent.shutdown().await;
    }

    fn request(id: &str, state: Decision) -> Message {
        let approval = Approval {
            id: id.to_owned(),
            tool: "run_plan_after".to_owned(),
            arguments: json!({ "plan": "work @app Add X", "issue": 5 }),
            summary: format!("keep request {id}"),
            state,
            why: None,
            note: None,
            outcome: None,
            decided_ms: Some(10),
            error: None,
            problem: None,
        };
        Message::asking(approval, vec![], 1)
    }

    fn answered(id: &str, result: Value) -> Message {
        let call = ToolCall {
            name: "run_plan_after".to_owned(),
            arguments: json!({}),
            result: result.to_string(),
            error: false,
            read: Vec::new(),
        };
        Message::decided(id, "Ran plan 999.", Some(call), 10)
    }

    #[tokio::test]
    async fn only_the_approved_requests_own_successful_result_links_an_immediate_start() {
        let f = super::super::tests::fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        Sessions::of(&s.info.profile)
            .update(&id, |session| {
                let mut failed = answered("failed", json!({ "plan": 44 }));
                failed.tools[0].error = true;
                let mut other = answered("other", json!({ "plan": 45 }));
                other.tools[0].name = "run_plan".to_owned();
                let mut lead = answered("lead", json!({ "plan": 46 }));
                lead.role = Role::Lead;
                let large = "x".repeat(develop::MAX_TOOL_RESULT);
                session.messages = vec![
                    request("direct", Decision::Approved),
                    request("second", Decision::Approved),
                    request("rejected", Decision::Rejected),
                    request("failed", Decision::Approved),
                    request("other", Decision::Approved),
                    request("lead", Decision::Approved),
                    request("missing", Decision::Approved),
                    answered("second", json!({ "plan": 42 })),
                    answered(
                        "direct",
                        json!({ "plan": 41, "run": "r41", "steps": [large] }),
                    ),
                    answered("rejected", json!({ "plan": 43 })),
                    failed,
                    other,
                    lead,
                ];
                Ok(())
            })
            .unwrap();
        let path = format!("/api/develop/sessions/{id}");
        let (_, _, page) = http_get(&s, &format!("{path}?limit=20&q=request"), None).await;
        assert_eq!(ats(&page), [6, 5, 4, 3, 2, 1, 0]);
        for row in page["messages"].as_array().unwrap() {
            let target = match row["approval"]["id"].as_str().unwrap() {
                "direct" => json!({ "plan": 41 }),
                "second" => json!({ "plan": 42 }),
                _ => Value::Null,
            };
            check_target(&s, &path, row, target).await;
        }
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn shared_issue_and_pull_triggers_keep_exact_waits_but_never_guess_a_start() {
        use after::ItemKind::{Issue, PullRequest};
        use develop::{Event, EventKind};

        let f = super::super::tests::fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let store = Sessions::of(&s.info.profile);
        let origin = Origin::of(&store.get(&id).unwrap().unwrap());
        let trigger = after::Trigger {
            kind: Issue,
            repo: Some("ACME/app".to_owned()),
            number: 5,
        };
        let (_, kept) = after::keep(&s, &origin, "work @app Add X", &trigger)
            .await
            .unwrap();
        let waiting = kept.result["waiting"].as_str().unwrap();
        let result = |kind, repo: &str, number| {
            let after = json!({ "kind": kind, "repo": repo, "number": number });
            json!({ "waiting": develop::new_id(), "after": after })
        };
        let start = |plan, item: &str, at| {
            let text = format!(
                "The plan you kept with run_plan_after started as plan {plan} (run r{plan}): {item}."
            );
            Event::new(EventKind::PlanStarted, &text, at)
        };
        store
            .update(&id, |session| {
                let mut missing = request("missing", Decision::Approved);
                missing.approval.as_mut().unwrap().arguments["issue"] = json!("#9");
                session.messages = vec![
                    request("listed", Decision::Approved),
                    answered("listed", kept.result.clone()),
                    request("issue", Decision::Approved),
                    answered("issue", result(Issue, "acme/app", 5)),
                    request("pull", Decision::Approved),
                    answered("pull", result(PullRequest, "Acme/app", 5)),
                    request("another", Decision::Approved),
                    answered("another", result(PullRequest, "acme/App", 5)),
                    request("unique", Decision::Approved),
                    answered("unique", result(PullRequest, "acme/lib", 5)),
                    request("old", Decision::Approved),
                    answered("old", result(Issue, "acme/app", 6)),
                    request("multiple", Decision::Approved),
                    answered("multiple", result(Issue, "acme/app", 7)),
                    request("kind", Decision::Approved),
                    answered("kind", result(Issue, "acme/lib", 5)),
                    request("shared", Decision::Approved),
                    answered("shared", result(Issue, "acme/app", 8)),
                    Message::answer(
                        "Kept another.",
                        None,
                        vec![ToolCall {
                            name: "run_plan_after".to_owned(),
                            arguments: json!({ "issue": 8 }),
                            result: json!({
                                "done": "kept",
                                "result": result(Issue, "ACME/app", 8),
                            })
                            .to_string(),
                            error: false,
                            read: Vec::new(),
                        }],
                        11,
                    ),
                    request("earlier", Decision::Approved),
                    answered("earlier", result(Issue, "acme/app", 9)),
                    missing,
                ];
                session.follow.pending = vec![
                    start(1, "issue acme/app#5 closed as completed", 20),
                    start(2, "pull request acme/app#5 merged", 21),
                    start(3, "pull request ACME/LIB#5 merged", 22),
                    start(4, "issue acme/app#6 closed as completed", 9),
                    start(5, "issue acme/app#7 closed as completed", 23),
                    start(6, "issue acme/app#7 closed as completed", 24),
                    start(7, "issue acme/app#8 closed as completed", 25),
                    start(8, "issue acme/app#9 closed as completed", 26),
                ];
                assert!(session.wake(30));
                Ok(())
            })
            .unwrap();
        let path = format!("/api/develop/sessions/{id}");
        let query = format!("{path}?limit=20&q=keep+request");
        let (_, _, page) = http_get(&s, &query, None).await;
        assert_eq!(ats(&page), [21, 19, 16, 14, 12, 10, 8, 6, 4, 2, 0]);
        for row in page["messages"].as_array().unwrap() {
            let target = match row["approval"]["id"].as_str().unwrap() {
                "listed" => json!({ "waiting": waiting }),
                "unique" => json!({ "plan": 3 }),
                _ => Value::Null,
            };
            check_target(&s, &path, row, target).await;
        }
        let _ = after::cancel(State(s.clone()), Path(waiting.to_owned()))
            .await
            .unwrap();
        let (_, _, cancelled) = http_get(&s, &format!("{query}+listed"), None).await;
        assert_eq!(ats(&cancelled), [0]);
        check_target(&s, &path, &cancelled["messages"][0], Value::Null).await;
        f.agent.shutdown().await;
    }

    /// A long `about:` cuts the result of the lead's own wait before its trigger, and the words
    /// that ask the owner too. Only the first is another wait.
    #[tokio::test]
    async fn a_wait_whose_result_was_cut_before_its_trigger_still_rules_out_a_guessed_start() {
        use super::super::tests::{approve_asked, fixture, tools_of, use_tool};
        use after::{ItemKind::PullRequest, ItemState::Merged};

        let f = fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let store = Sessions::of(&s.info.profile);
        let path = format!("/api/develop/sessions/{id}");
        let about = "x".repeat(develop::MAX_TOOL_RESULT + 500);
        let plan = format!("about: {about}\nok approve @me Approve the release");
        let keep = |number: u64| json!({ "pull_request": number, "plan": plan });
        let mut waits = Vec::new();
        for number in [12, 13] {
            let tools = tools_of(&f, &id, Mode::AskFirst);
            let (failed, text) = use_tool(&f, &tools, "run_plan_after", keep(number)).await;
            assert!(!failed, "{text}");
            let reply = approve_asked(&f, &tools).await;
            waits.push(reply["result"]["waiting"].as_str().unwrap().to_owned());
        }
        let own = tools_of(&f, &id, Mode::OnItsOwn);
        let (failed, text) = use_tool(&f, &own, "run_plan_after", keep(12)).await;
        assert!(!failed, "{text}");
        let calls = own.calls().close();
        assert!(calls[0].result.contains("\n[... cut: "));
        assert_eq!(calls[0].change_result(), None);
        store
            .update(&id, |session| {
                session.answer(Message::answer("Kept another.", None, calls, now()));
                Ok(())
            })
            .unwrap();
        let requests = async || {
            let (_, _, page) = http_get(&s, &format!("{path}?limit=20"), None).await;
            let mut rows = page["messages"].as_array().unwrap().clone();
            rows.retain(|row| row["approval"].is_object());
            rows.reverse();
            assert_eq!(rows.len(), 2);
            rows
        };
        for (row, waiting) in requests().await.iter().zip(&waits) {
            check_target(&s, &path, row, json!({ "waiting": waiting })).await;
        }

        let _ = after::cancel(State(s.clone()), Path(waits[0].clone()))
            .await
            .unwrap();
        for number in [12, 13] {
            let mut items = f.github.items.lock().unwrap();
            items.insert((PullRequest, number), Merged);
        }
        after::check(&s).await;
        s.develop.follow.stop();
        let session = store.get(&id).unwrap().unwrap();
        let started = |number: u64| {
            let end = format!("#{number} merged.");
            let plans: Vec<u64> = session
                .messages
                .iter()
                .flat_map(|message| &message.events)
                .chain(&session.follow.pending)
                .filter(|event| {
                    event.kind == develop::EventKind::PlanStarted && event.text.ends_with(&end)
                })
                .map(|event| {
                    let (_, plan) = event.text.split_once("started as plan ").unwrap();
                    plan.split_once(' ').unwrap().0.parse().unwrap()
                })
                .collect();
            assert_eq!(plans.len(), 1, "one start for #{number}");
            plans[0]
        };
        started(12);
        let rows = requests().await;
        check_target(&s, &path, &rows[0], Value::Null).await;
        check_target(&s, &path, &rows[1], json!({ "plan": started(13) })).await;
        f.agent.shutdown().await;
    }

    /// A start names its waiting plan, so a request links to its own start only, whatever else
    /// waited for the same pull request: here also a wait the lead kept with a call its model
    /// stopped waiting for. Without the name (a start an older version saved), that call rules
    /// out a guess, and one that was refused doesn't.
    #[tokio::test]
    async fn a_start_links_only_the_request_that_kept_it_despite_a_call_the_model_abandoned() {
        use super::super::tests::{approve_asked, fixture, tools_of, use_tool};
        use after::{ItemKind::PullRequest, ItemState::Merged};

        let f = fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let store = Sessions::of(&s.info.profile);
        let path = format!("/api/develop/sessions/{id}");
        let args = json!({ "pull_request": 5, "plan": "ok approve @me Approve the release" });
        let mut waits = Vec::new();
        for _ in 0..2 {
            let tools = tools_of(&f, &id, Mode::AskFirst);
            let (failed, text) = use_tool(&f, &tools, "run_plan_after", args.clone()).await;
            assert!(!failed, "{text}");
            let reply = approve_asked(&f, &tools).await;
            waits.push(reply["result"]["waiting"].as_str().unwrap().to_owned());
        }
        let own = tools_of(&f, &id, Mode::OnItsOwn);
        let (failed, text) = use_tool(&f, &own, "run_plan_after", args).await;
        assert!(!failed, "{text}");
        let mut calls = own.calls().close();
        calls[0].error = true;
        calls[0].result = "run_plan_after timed out after 60 s: the model stopped waiting for its \
                           answer"
            .to_owned();
        store
            .update(&id, |session| {
                session.answer(Message::answer("It timed out.", None, calls, now()));
                Ok(())
            })
            .unwrap();
        let _ = after::cancel(State(s.clone()), Path(waits[0].clone()))
            .await
            .unwrap();
        f.github
            .items
            .lock()
            .unwrap()
            .insert((PullRequest, 5), Merged);
        after::check(&s).await;
        s.develop.follow.stop();

        let requests = async || {
            let (_, _, page) = http_get(&s, &format!("{path}?limit=20"), None).await;
            let mut rows = page["messages"].as_array().unwrap().clone();
            rows.retain(|row| row["approval"].is_object());
            rows.reverse();
            rows
        };
        let session = store.get(&id).unwrap().unwrap();
        let started: Vec<_> = session
            .messages
            .iter()
            .flat_map(|message| &message.events)
            .chain(&session.follow.pending)
            .filter_map(|event| Some((event.waiting.clone()?, event.started_plan()?.0)))
            .collect();
        assert_eq!(started.len(), 2, "the abandoned call's plan started too");
        let (_, plan) = started.iter().find(|(id, _)| *id == waits[1]).unwrap();
        let rows = requests().await;
        assert_eq!(rows.len(), 2);
        check_target(&s, &path, &rows[0], Value::Null).await;
        check_target(&s, &path, &rows[1], json!({ "plan": plan })).await;

        // As an older version saved it: the first request, its answer, the lead's call, one start.
        let refused = "the plan has errors";
        for (result, target) in [(None, Value::Null), (Some(refused), json!({ "plan": 77 }))] {
            store
                .update(&id, |session| {
                    let lead = session.messages.iter().rposition(|message| {
                        message.role == Role::Lead && !message.tools.is_empty()
                    });
                    let mut lead = session.messages[lead.unwrap()].clone();
                    if let Some(result) = result {
                        lead.tools[0].result = result.to_owned();
                    }
                    session.messages.truncate(2);
                    session.messages.push(lead);
                    let text = "The plan you kept with run_plan_after started as plan 77 (run \
                                r77): pull request acme/app#5 merged.";
                    session.follow.pending = vec![develop::Event::new(
                        develop::EventKind::PlanStarted,
                        text,
                        now(),
                    )];
                    Ok(())
                })
                .unwrap();
            check_target(&s, &path, &requests().await[0], target).await;
        }
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn every_page_has_what_the_session_made_even_before_a_message_is_opened() {
        let f = super::super::tests::fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let store = Sessions::of(&s.info.profile);
        let call = |name: &str, result: Value| ToolCall {
            name: name.to_owned(),
            arguments: json!({}),
            result: result.to_string(),
            error: false,
            read: Vec::new(),
        };
        store
            .update(&id, |session| {
                let run = call("run_plan", json!({ "plan": 3569, "run": "first" }));
                session
                    .messages
                    .push(Message::decided("a", "Ran it.", Some(run), 1));
                for i in 1..=10 {
                    session.ask("How is it going?", i * 2)?;
                    session.answer(Message::answer("Running.", None, vec![], i * 2 + 1));
                }
                let filed = call(
                    "file_issue",
                    json!({
                        "done": "filed #3603",
                        "result": { "repo": "mcbelton/proofkin", "number": 3603, "title": "Fix" }
                    }),
                );
                session.answer(Message::answer("Filed.", None, vec![filed], 22));
                Ok(())
            })
            .unwrap();
        let made = json!([
            { "kind": "plan", "plan": 3569 },
            { "kind": "issue", "repo": "mcbelton/proofkin", "number": 3603 },
        ]);
        assert_eq!(json!(store.list().unwrap()[0].made), made);
        // The first GET of a pre-#3689 file must recover and persist the same list.
        store
            .update(&id, |session| {
                session.made = None;
                Ok(())
            })
            .unwrap();
        let path = format!("/api/develop/sessions/{id}");
        let (status, _, first) = http_get(&s, &format!("{path}?limit=20"), None).await;
        assert_eq!(status, 200);
        assert_eq!(ats(&first), (2..22).rev().collect::<Vec<_>>());
        assert_eq!(first["messages"][0]["tool_calls"], 1);
        assert!(first["messages"][0].get("tools").is_none());
        assert_eq!(first["made"], made);
        assert_eq!(first["follow"]["plans"], 1);
        assert_eq!(first["follow"]["issues"], 1);
        assert_eq!(json!(store.list().unwrap()[0].made), made);
        let next = first["next"].as_str().unwrap();
        let (_, _, older) = http_get(&s, &format!("{path}?limit=20&cursor={next}"), None).await;
        assert_eq!(ats(&older), [1, 0]);
        assert_eq!(older["messages"][1]["tool_calls"], 1);
        assert_eq!(older["made"], made);
        assert_eq!(http_get(&s, &path, None).await.2["made"], made);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_shelf_action_before_the_first_get_recovers_cut_tool_results() {
        let f = super::super::tests::fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let store = Sessions::of(&s.info.profile);
        let call = |name: &str, result: Value| ToolCall {
            name: name.to_owned(),
            arguments: json!({}),
            result: serde_json::to_string_pretty(&result).unwrap(),
            error: false,
            read: Vec::new(),
        };
        let long = "x".repeat(develop::MAX_TOOL_RESULT);
        let run = call(
            "run_plan",
            json!({ "plan": 7, "run": "r", "steps": [long] }),
        );
        let filed = call(
            "file_issue",
            json!({
                "done": "filed #8",
                "result": {
                    "repo": "acme/app", "number": 8, "url": "https://github.com/acme/app/issues/8",
                    "title": "Fix it", "problems": [long]
                }
            }),
        );
        store
            .update(&id, |session| {
                session
                    .messages
                    .push(Message::decided("a", "Ran.", Some(run), 1));
                session.answer(Message::answer("Filed.", None, vec![filed], 2));
                Ok(())
            })
            .unwrap();
        store
            .update(&id, |session| {
                session.made = None;
                Ok(())
            })
            .unwrap();
        let pinned = store.pin(&id, true).unwrap().unwrap();
        let shown = view(&s, &pinned);
        let made = json!([
            { "kind": "plan", "plan": 7 },
            { "kind": "issue", "repo": "acme/app", "number": 8 },
        ]);
        assert_eq!(shown["made"], made);
        assert_eq!(shown["follow"]["plans"], 1);
        assert_eq!(shown["follow"]["issues"], 1);
        assert_eq!(json!(store.get(&id).unwrap().unwrap().made), made);
        f.agent.shutdown().await;
    }

    /// #3182: `GET /api/develop/sessions/{id}` without `limit`, `cursor` or `q` answers the
    /// whole session as before; with them, a page of summaries; and a message's own read
    /// answers it whole, as the whole session has it, or 404.
    #[tokio::test]
    async fn a_session_is_read_whole_by_pages_and_a_message_whole_by_itself() {
        use crate::attachments::{AttachedText, Source};
        use crate::images::{NewImage, tests::png};

        let f = super::super::tests::fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let long = "word ".repeat(PREVIEW_CHARS);
        let sessions = Sessions::of(&s.info.profile);
        let images = sessions.images(&id).unwrap();
        sessions
            .update(&id, |session| {
                for i in 0..4u64 {
                    session.ask_with(
                        &format!("{long}{i}"),
                        &[NewImage::new(format!("screen{i}.png"), png(64))],
                        &[AttachedText::new(
                            Source::Topic,
                            &format!("topic{i}"),
                            "notes",
                        )],
                        &images,
                        i * 10,
                    )?;
                    let tools = vec![ToolCall {
                        name: "state".to_owned(),
                        arguments: json!({ "why": i }),
                        result: "ok".to_owned(),
                        error: false,
                        read: Vec::new(),
                    }];
                    session.answer(Message::answer("Done.", None, tools, i * 10 + 1));
                }
                Ok(())
            })
            .unwrap();
        let paged = |pairs: &[(&str, &str)]| {
            let query: HashMap<String, String> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            read(State(s.clone()), Path(id.clone()), Query(query))
        };

        let Json(whole) = paged(&[]).await.unwrap();
        let Json(before) = get(State(s.clone()), Path(id.clone())).await.unwrap();
        assert_eq!(whole, before, "no limit: the answer is as it was");
        assert_eq!(whole["messages"].as_array().unwrap().len(), 8);
        assert!(whole.get("total").is_none());

        let path = format!("/api/develop/sessions/{id}");
        let (status, _, first) = http_get(&s, &format!("{path}?limit=3"), None).await;
        assert_eq!(status, 200);
        assert_eq!(ats(&first), vec![7, 6, 5]);
        assert_eq!(
            (first["total"].clone(), first["limit"].clone()),
            (json!(8), json!(3))
        );
        assert_eq!(first["messages"][0]["tool_calls"], 1);
        assert_eq!(first["messages"][1]["cut"], true);
        assert_eq!(first["messages"][1]["image_count"], 1);
        assert_eq!(first["messages"][1]["attachment_count"], 1);
        assert!(first["messages"][1].get("images").is_none());
        assert!(first["messages"][1].get("attachments").is_none());
        assert_eq!(first["id"], whole["id"]);
        let next = first["next"].as_str().unwrap().to_owned();
        let Json(older) = paged(&[("limit", "3"), ("cursor", next.as_str())])
            .await
            .unwrap();
        assert_eq!(ats(&older), vec![4, 3, 2]);
        let cursor = older["next"].as_str().unwrap();
        let (_, _, last) = http_get(&s, &format!("{path}?cursor={cursor}"), None).await;
        assert_eq!(ats(&last), vec![1, 0]);
        assert_eq!(last["next"], Value::Null);
        for (bad, field) in [([("limit", "0")], "limit"), ([("cursor", "x")], "cursor")] {
            let (status, body) = paged(&bad).await.unwrap_err();
            assert_eq!(
                (status, &body.0["field"]),
                (StatusCode::BAD_REQUEST, &json!(field))
            );
        }

        let one = |at: &str| message(State(s.clone()), Path((id.clone(), at.to_owned())));
        let (status, tag, full) = http_get(&s, &format!("{path}/messages/6"), None).await;
        assert_eq!(status, 200);
        let mut expected = whole["messages"][6].clone();
        expected["at"] = json!(6);
        assert_eq!(full, expected);
        assert_eq!(full["text"], format!("{long}3"));
        assert_eq!(full["attachments"][0]["name"], "topic3");
        assert_eq!(
            full["images"][0]["url"],
            format!("{path}/messages/6/images/0")
        );
        assert_eq!(
            http_get(&s, &format!("{path}/messages/6"), Some(&tag))
                .await
                .0,
            304
        );
        let Json(lead) = one("7").await.unwrap();
        assert_eq!(lead["tools"][0]["arguments"], json!({ "why": 3 }));
        for missing in ["8", "x"] {
            let (status, _) = one(missing).await.unwrap_err();
            assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        }
        f.agent.shutdown().await;
    }
}
