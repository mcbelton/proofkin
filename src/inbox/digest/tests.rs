//! The Inbox's daily digest, against a fake Work IQ by a fake clock.

use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::{FixedOffset, NaiveDateTime};

use super::*;
use crate::inbox::{Arrived, Item, RepoChange, Sender, Source, Triage, repos};
use crate::profile::{WorkIqAccount, WorkIqConnection};
use crate::repo_account::{Connected, RepoAccount, RepoRef};
use crate::standin::chats::tests::NoWait;
use crate::workiq::audit::Audit;
use crate::workiq::client::{Client, FixedToken, Incoming, Outgoing, RequestIds, Transport};

/// A link a message can carry that the digest must never show.
const SCRIPT_LINK: &str = "javascript:alert(1)";
const WIDGETS_PR: &str = "https://github.com/contoso-labs/widgets/pull/12";

/// "2026-12-15 08:00", in UTC, in seconds since the Unix epoch.
fn utc(time: &str) -> i64 {
    NaiveDateTime::parse_from_str(&format!("{time}:00"), "%Y-%m-%d %H:%M:%S")
        .unwrap()
        .and_utc()
        .timestamp()
}

/// The owner's time zone in these tests: UTC+1.
fn plus_one() -> FixedOffset {
    FixedOffset::east_opt(3_600).unwrap()
}

/// Work IQ that takes each `do_action` and `create_entity` call and keeps its arguments.
#[derive(Default)]
struct FakeWorkIq {
    sent: Mutex<Vec<(String, Value)>>,
}

#[async_trait::async_trait]
impl Transport for FakeWorkIq {
    async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
        let message = &outgoing.message;
        let result = match message["method"].as_str().unwrap() {
            "initialize" | "notifications/initialized" => json!({}),
            "tools/list" => json!({ "tools": [
                { "name": "fetch" }, { "name": "do_action" }, { "name": "create_entity" },
            ]}),
            "tools/call" => {
                let tool = message["params"]["name"].as_str().unwrap().to_owned();
                assert!(matches!(tool.as_str(), "do_action" | "create_entity"));
                let arguments = message["params"]["arguments"].clone();
                self.sent.lock().unwrap().push((tool, arguments));
                let answer = json!({ "statusCode": 202 });
                json!({
                    "content": [{ "type": "text", "text": answer.to_string() }],
                    "structuredContent": answer,
                    "isError": false,
                })
            }
            method => panic!("unexpected method: {method}"),
        };
        let body = outgoing
            .expect_id
            .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        Ok(Incoming {
            body,
            session_id: None,
            ids: RequestIds::default(),
        })
    }
}

struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Local> {
        let now = self.0.load(Ordering::SeqCst);
        DateTime::from_timestamp(now, 0)
            .unwrap()
            .with_timezone(&Local)
    }
}

fn widgets() -> RepoRef {
    RepoRef {
        host: "github.com".into(),
        slug: "contoso-labs/widgets".into(),
    }
}

/// Alice, signed in to Work IQ as alice@contoso.com with sign-off notices `notices`, with
/// github.com/contoso-labs/widgets connected and on for her Inbox, and a digest watcher on a
/// fake Work IQ by a fake clock, in UTC+1.
struct Alice {
    _root: tempfile::TempDir,
    profile: Profile,
    work_iq: Arc<FakeWorkIq>,
    clock: Arc<FakeClock>,
    lines: Arc<Mutex<Vec<String>>>,
    watcher: Watcher<FixedOffset>,
}

impl Alice {
    fn new(notices: Option<WorkIqNotices>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(root.path(), "alice").unwrap();
        profile.config.workiq = Some(WorkIqAccount {
            connection: WorkIqConnection::Hosted {
                tenant: "contoso.onmicrosoft.com".into(),
                client_id: "client".into(),
            },
            upn: "alice@contoso.com".into(),
            display_name: "Alice Smith".into(),
            tenant_id: "tenant".into(),
            added: 0,
        });
        profile.config.workiq_notices = notices;
        profile.save().unwrap();
        let accounts = RepoAccounts {
            accounts: vec![Connected {
                repo: widgets(),
                account: RepoAccount::GhAuth {
                    user: "alice".into(),
                },
            }],
        };
        std::fs::write(
            RepoAccounts::path(&profile.dir),
            serde_json::to_string(&accounts).unwrap(),
        )
        .unwrap();
        let on = RepoChange {
            on: Some(true),
            ..RepoChange::default()
        };
        repos::set(&profile, &widgets(), on).unwrap();
        let work_iq = Arc::new(FakeWorkIq::default());
        let clock = Arc::new(FakeClock(AtomicI64::new(0)));
        let connect: Connect = {
            let (profile, work_iq, clock) = (profile.clone(), work_iq.clone(), clock.clone());
            Box::new(move || {
                let audit = Audit::for_profile(&profile).with_clock(clock.clone());
                let tokens = Arc::new(FixedToken("token".to_owned()));
                Ok(Client::with_transport(work_iq.clone(), tokens)
                    .with_audit(Arc::new(audit))
                    .with_sleeper(Arc::new(NoWait)))
            })
        };
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log: Log = {
            let lines = lines.clone();
            Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_owned()))
        };
        let watcher = Watcher::new(&profile, connect, clock.clone(), plus_one(), log);
        Self {
            _root: root,
            profile,
            work_iq,
            clock,
            lines,
            watcher,
        }
    }

    /// Looks at `time`, in UTC (see [`utc`]).
    async fn at(&mut self, time: &str) {
        self.clock.0.store(utc(time), Ordering::SeqCst);
        self.watcher.tick().await;
    }

    /// Keeps a Teams message `id` from Ada in the Inbox, asked and seen at `time`, with
    /// `triage` as its request's.
    fn ask(&self, id: &str, text: &str, link: &str, time: &str, triage: Option<Triage>) {
        let at = u64::try_from(utc(time)).unwrap();
        let arrived = Arrived {
            id: id.into(),
            at,
            sender: Sender {
                id: "ada@contoso.com".into(),
                name: "Ada".into(),
            },
            place: "19:widgets@thread.v2".into(),
            link: Some(link.into()),
            text: text.into(),
            ..Arrived::default()
        };
        let item = Item::keep(Source::Teams, arrived, at);
        Requests::update(&self.profile, |requests| {
            let added = requests.add(item);
            if let Some(triage) = triage {
                let revision = requests.get(added.id()).unwrap().revision;
                requests.record_triage(added.id(), Triage { revision, ..triage })?;
            }
            Ok(())
        })
        .unwrap();
    }

    fn sent(&self) -> Vec<(String, Value)> {
        self.work_iq.sent.lock().unwrap().clone()
    }

    fn state(&self) -> DigestState {
        DigestState::load(&self.profile).unwrap()
    }

    fn set_notices(&self, notices: Option<WorkIqNotices>) {
        let mut profile = self.profile.reload().unwrap();
        profile.config.workiq_notices = notices;
        profile.save().unwrap();
    }
}

fn triage(verdict: Verdict, summary: &str) -> Triage {
    Triage {
        verdict,
        kind: None,
        repo: Some("github.com/contoso-labs/widgets".into()),
        missing: Vec::new(),
        confidence: 80,
        summary: summary.into(),
        why: "Ada asks Alice".into(),
        at: 0,
        model: Some("copilot/test".into()),
        revision: 0,
    }
}

/// From 08:00 in the owner's time zone, once a day, the Inbox's digest goes by mail in full:
/// each request waiting for her with what triage said, where it was asked and its https link
/// (never another link, nor a control character), and the counts of what came. It is one
/// Work IQ call with purpose inbox, and a later look that day sends nothing. In a Teams chat
/// it holds only the counts.
#[tokio::test]
async fn the_daily_digest_goes_once_each_morning_in_full_by_mail_and_only_counts_to_teams() {
    let mut alice = Alice::new(Some(WorkIqNotices::Mail));
    let review = triage(
        Verdict::Act,
        "Ada asks\u{1b}[31m for a review of pull request 12",
    );
    alice.ask(
        "m1",
        "Review this?",
        WIDGETS_PR,
        "2026-12-14 15:00",
        Some(review),
    );
    let note = triage(Verdict::Fyi, "The widgets release moved to Friday");
    alice.ask("m2", "FYI", SCRIPT_LINK, "2026-12-14 16:00", Some(note));
    alice.ask(
        "m3",
        "Hi?",
        "https://teams.example/m3",
        "2026-12-14 17:00",
        None,
    );

    // 06:59 UTC is 07:59 in UTC+1: not yet.
    alice.at("2026-12-15 06:59").await;
    assert!(alice.sent().is_empty());
    assert_eq!(alice.state().day, None);

    alice.at("2026-12-15 07:00").await;
    let sent = alice.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (tool, arguments) = &sent[0];
    assert_eq!(tool, "do_action");
    let message = &arguments["jsonBody"]["message"];
    assert_eq!(
        message["subject"],
        "Proofkin Inbox: 1 request waits for you"
    );
    assert_eq!(
        message["toRecipients"][0]["emailAddress"]["address"],
        "alice@contoso.com"
    );
    let text = message["body"]["content"].as_str().unwrap();
    assert!(
        text.contains(
            "1 request waits for you; 3 requests came in the last day, 1 of them for your \
             information; 1 request not triaged yet"
        ),
        "{text}"
    );
    assert!(text.contains("Ada asks [31m for a review"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert!(text.contains("(github.com/contoso-labs/widgets)"), "{text}");
    assert!(text.contains(WIDGETS_PR), "{text}");
    assert!(
        text.contains("asked in Teams: 19:widgets@thread.v2, 2026-12-14 16:00"),
        "{text}"
    );
    assert!(!text.contains("javascript"), "{text}");
    assert!(!text.contains("release moved"), "only what waits: {text}");
    assert!(
        text.contains("Nothing acts on these until you do"),
        "{text}"
    );

    let audit = crate::workiq::audit::read(&alice.profile.dir.join(crate::workiq::audit::FILE));
    let purposes: Vec<String> = audit.unwrap().into_iter().map(|e| e.purpose).collect();
    assert_eq!(purposes, ["inbox"]);
    let last = alice.state().last.unwrap();
    assert_eq!((last.waiting, last.delivery), (1, Delivery::Mail));
    let lines = alice.lines.lock().unwrap().clone();
    assert!(lines[0].contains("went by mail"), "{lines:?}");

    alice.at("2026-12-15 15:00").await;
    assert_eq!(alice.sent().len(), 1, "once a day");

    // The next morning, in Teams: only the counts, since the last digest.
    alice.set_notices(Some(WorkIqNotices::Teams {
        chat: "19:alice-notes@thread.v2".into(),
    }));
    alice.ask("m4", "And this one", WIDGETS_PR, "2026-12-15 12:00", None);
    alice.at("2026-12-16 07:30").await;
    let sent = alice.sent();
    assert_eq!(sent.len(), 2, "{sent:?}");
    let (tool, arguments) = &sent[1];
    assert_eq!(tool, "create_entity");
    assert_eq!(
        arguments["parentUrl"],
        "/chats/19:alice-notes@thread.v2/messages"
    );
    let text = arguments["jsonBody"]["body"]["content"].as_str().unwrap();
    assert!(
        text.starts_with(
            "Your Proofkin Inbox (profile alice): 1 request waits for you; 1 request came \
             since the last digest"
        ),
        "{text}"
    );
    assert!(!text.contains("review"), "{text}");
    assert!(!text.contains("19:widgets"), "{text}");
    assert_eq!(alice.state().last.unwrap().delivery, Delivery::Teams);
}

/// No digest is sent on a day when nothing waits and nothing came, nor without sign-off
/// notices (it is then noted for the web UI only), nor with the digest turned off, nor with no
/// repository on for the Inbox.
#[tokio::test]
async fn no_digest_goes_when_nothing_waits_without_notices_when_off_or_with_the_inbox_off() {
    let mut alice = Alice::new(None);
    alice.at("2026-12-15 07:00").await;
    assert_eq!(alice.state().day.as_deref(), Some("2026-12-15"));
    assert_eq!(alice.state().last, None, "nothing waited: no digest");

    let act = triage(Verdict::Act, "Ada asks for a review");
    alice.ask("m1", "Review?", WIDGETS_PR, "2026-12-15 09:00", Some(act));
    alice.at("2026-12-16 07:00").await;
    assert!(alice.sent().is_empty());
    assert_eq!(alice.state().last.unwrap().delivery, Delivery::WebOnly);

    set_daily(&alice.profile, false).unwrap();
    alice.set_notices(Some(WorkIqNotices::Mail));
    alice.at("2026-12-17 07:00").await;
    assert!(alice.sent().is_empty());
    assert_eq!(alice.state().day.as_deref(), Some("2026-12-16"));

    set_daily(&alice.profile, true).unwrap();
    let off = RepoChange {
        on: Some(false),
        ..RepoChange::default()
    };
    repos::set(&alice.profile, &widgets(), off).unwrap();
    alice.at("2026-12-17 08:00").await;
    assert!(alice.sent().is_empty());
    assert_eq!(alice.state().day.as_deref(), Some("2026-12-16"));
}
