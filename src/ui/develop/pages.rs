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
/// unless it waits for the owner; the rest as it is.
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

    #[tokio::test]
    async fn every_page_has_what_the_session_made_even_before_a_message_is_opened() {
        use crate::ui::pages::http_get;

        let f = super::super::tests::fixture(false).await;
        let s = f.shared();
        let id = f.session().await;
        let store = Sessions::of(&s.info.profile);
        let call = |name: &str, result: Value| ToolCall {
            name: name.to_owned(),
            arguments: json!({}),
            result: result.to_string(),
            error: false,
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
        use crate::ui::pages::http_get;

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
