//! Listening on github.com (#2188): a pull request follow there listens to the pull request's
//! events instead of looking. Its subscription is `gh webhook forward` (gh's webhook extension,
//! `gh extension install cli/gh-webhook`) for the repository's `pull_request`,
//! `pull_request_review`, `pull_request_review_comment`, `check_suite` and `push` events, run
//! with the repository's account, which prints each event while it runs. An event wakes the
//! follow, which reads the pull request again (see [`super::read`]) when it is about it: a review
//! submitted, a comment on its lines, its state changed (closed, merged, reopened, a draft or
//! ready), its head changed, a check suite of its head completed, or its base branch moved,
//! which can make it conflict. What an event says is never kept nor given to a model: it only
//! wakes the follow.
//!
//! A repository has one subscription, which all its follows share (#2384): GitHub may let a
//! repository have only one forward at a time. It counts the follows that use it, and ends
//! once the last of them stops listening: gh and the extension it runs end together (see
//! [`tree`]). Each event it prints wakes each of those follows it is about.
//!
//! A subscription is renewed every 24 hours ([`RENEW_SECS`]), once the forward it replaces
//! ended, and one that ends is connected again, after a minute and then five; after each
//! connect, its follows read their pull requests again, for what they may have missed
//! meanwhile. While it doesn't run, its follows look every so often instead, as on GHE.com and
//! Azure Repos, and say why (see
//! [`super::Followed::looks_instead`]). One that can't connect ([`MAX_TRIES`] times in a row:
//! gh isn't installed or has no webhook extension, the account may not manage the repository's
//! webhooks) tries again a day later.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::{Notify, mpsc};

use super::{Followed, Listening, Seen, Thing};
use crate::inbox::actions::act::Repository;
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore};

mod tree;

use tree::Tree;

/// The host whose pull requests a follow listens to.
pub const HOST: &str = "github.com";
/// The repository events a subscription asks for.
pub const EVENTS: &str =
    "pull_request,pull_request_review,pull_request_review_comment,check_suite,push";
/// How long a subscription lasts before it is renewed: 24 hours.
pub const RENEW_SECS: u64 = 24 * 60 * 60;
/// The connects in a row that end soon before a follow looks instead.
pub const MAX_TRIES: u32 = 3;
/// How long a connection lasts before its end counts as a drop, not a failed connect.
const LASTED_SECS: u64 = 10 * 60;
/// How long a renewal waits for the forward it replaces to end, once killed.
const END_WAIT: Duration = Duration::from_secs(10);
/// The most of one event read, in bytes: a bigger one is skipped.
const MAX_EVENT_BYTES: usize = 1 << 20;
/// The most of gh's last words kept, in characters.
const MAX_WHY_CHARS: usize = 300;
/// Why a follow reads its pull request after it subscribed again once its subscription ended.
const RECONNECTED: &str = "it subscribed again after its subscription ended";
/// Why a follow reads its pull request once it subscribed to its events.
const SUBSCRIBED: &str = "it subscribed to the pull request's events";
/// What gh says when it has no webhook extension.
const NO_EXTENSION: &str = "unknown command \"webhook\"";

/// The subscriptions of the follows that listen, while the agent runs.
pub struct Listener {
    /// Told when an event comes, so the agent looks sooner.
    wake: Arc<Notify>,
    /// Each repository's subscription, by the repository (`host/slug`, in lowercase).
    subs: HashMap<String, Sub>,
}

/// A repository's subscription, which its follows share.
struct Sub {
    /// The follows that use it, by ID: it ends once there are none.
    follows: BTreeSet<String>,
    /// The `gh webhook forward` that runs it, with what it started: killed when dropped.
    child: Option<Tree>,
    heard: mpsc::UnboundedReceiver<Heard>,
    /// Whether it runs.
    open: bool,
    /// When it last connected.
    since: u64,
    /// How many times it connected.
    connects: u32,
    /// The connects in a row that ended soon.
    tries: u32,
    /// When it connects again, once it ended.
    retry_at: u64,
    /// Until when the follow looks instead, once it couldn't connect.
    off_until: Option<u64>,
    /// Why it doesn't run.
    why: Option<String>,
}

/// A repository's follows that listen, as one sync finds them: the repository as the first of
/// them names it, and each follow with its pull request's number.
type Users<'a> = (&'a str, Vec<(&'a Followed, u64)>);

/// What a subscription's reader tells the listener.
enum Heard {
    Event(Event),
    /// It ended, as it says.
    Ended(String),
}

/// What kind of event an event is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Review,
    /// A comment on a pull request's lines: a review's, or a reply in one of its threads.
    Comment,
    PullRequest,
    CheckSuite,
    Push,
}

/// What Proofkin reads of an event: what it is about, never what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Event {
    kind: Kind,
    action: String,
    /// The pull requests it is about.
    numbers: Vec<u64>,
    /// A push's branch, as `refs/heads/<name>`.
    reference: Option<String>,
    /// A check suite's head commit.
    head: Option<String>,
}

impl Event {
    /// The event `value` is, as gh printed it: the event's payload, or one wrapped with its
    /// headers (`{"header": …, "body": …}`); none for what isn't one of the events asked for.
    fn of(value: &Value) -> Option<Self> {
        let body = value.get("body").or_else(|| value.get("Body"));
        let payload = match body {
            Some(Value::String(text)) => serde_json::from_str(text).ok()?,
            Some(body @ Value::Object(_)) => body.clone(),
            _ => value.clone(),
        };
        let kind = if payload.get("review").is_some() {
            Kind::Review
        } else if payload.get("check_suite").is_some() {
            Kind::CheckSuite
        } else if payload.get("comment").is_some() && payload.get("pull_request").is_some() {
            Kind::Comment
        } else if payload.get("pull_request").is_some() {
            Kind::PullRequest
        } else if payload.get("ref").is_some() && payload.get("before").is_some() {
            Kind::Push
        } else {
            return None;
        };
        let mut numbers: Vec<u64> = payload
            .pointer("/pull_request/number")
            .and_then(Value::as_u64)
            .into_iter()
            .collect();
        let suites = payload.pointer("/check_suite/pull_requests");
        for pull in suites.and_then(Value::as_array).into_iter().flatten() {
            numbers.extend(pull["number"].as_u64());
        }
        let text = |pointer: &str| {
            payload
                .pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Some(Self {
            kind,
            action: text("/action").unwrap_or_default(),
            numbers,
            reference: text("/ref"),
            head: text("/check_suite/head_sha"),
        })
    }

    /// Why it wakes the follow of pull request `number`, whose last look saw `seen`: none when
    /// it isn't about it (see the module's documentation).
    fn about(&self, number: u64, seen: Option<&Seen>) -> Option<&'static str> {
        let ours = self.numbers.contains(&number);
        let fact = |name: &str| seen.and_then(|seen| seen.fact(name));
        match self.kind {
            Kind::Review if ours && self.action == "submitted" => Some("a review was submitted"),
            Kind::Comment if ours && self.action == "created" => {
                Some("someone commented on its lines")
            }
            Kind::PullRequest if ours => match self.action.as_str() {
                "closed" | "reopened" | "converted_to_draft" | "ready_for_review" => {
                    Some("its state changed")
                }
                "synchronize" => Some("its head changed"),
                "edited" => Some("it was edited"),
                _ => None,
            },
            Kind::CheckSuite if self.action == "completed" => {
                let head = self.head.as_deref();
                let of_head = head.is_some_and(|head| fact("head") == Some(head));
                (ours || of_head).then_some("a check suite completed")
            }
            Kind::Push => {
                let base = fact("base")?;
                let moved = self.reference.as_deref() == Some(&format!("refs/heads/{base}"));
                moved.then_some("its base branch moved, so it may conflict now")
            }
            _ => None,
        }
    }
}

/// How long a subscription waits before connecting again after `tries` connects in a row
/// that ended soon: a minute after the first, then five.
fn retry_after(tries: u32) -> u64 {
    if tries <= 1 { 60 } else { 5 * 60 }
}

impl Listener {
    /// A listener with no subscription yet, which tells `wake` when an event comes.
    pub fn new(wake: Arc<Notify>) -> Self {
        Self {
            wake,
            subs: HashMap::new(),
        }
    }

    /// The subscription follow `id` uses, if any.
    fn of(&self, id: &str) -> Option<&Sub> {
        self.subs.values().find(|sub| sub.follows.contains(id))
    }

    /// Whether follow `id` listens now: its repository's subscription runs.
    pub fn listening(&self, id: &str) -> bool {
        self.of(id).is_some_and(|sub| sub.open)
    }

    /// Whether follow `id` listens, as it is kept with the follow.
    pub fn state(&self, id: &str) -> Option<Listening> {
        let sub = self.of(id)?;
        Some(Listening {
            on: sub.open,
            since: (sub.connects > 0).then_some(sub.since),
            connects: sub.connects,
            shared: u32::try_from(sub.follows.len()).unwrap_or(u32::MAX),
            why: if sub.open { None } else { sub.why.clone() },
        })
    }

    /// Subscribes the follows of `follows` that listen to their pull requests' events, one
    /// subscription per repository, through `gh` with each repository's account (read with `az`
    /// and `store` as an action reads it), renews each subscription a day old, connects again
    /// one that ended, and ends those no follow listens with any more, at `now`; returns the
    /// follows to read now, each with why: an event about its pull request, or a connect.
    pub async fn sync(
        &mut self,
        profile: &Profile,
        (gh, az, store): (&Cli, &Cli, &dyn CredentialStore),
        follows: &[&Followed],
        now: u64,
    ) -> BTreeMap<String, Vec<&'static str>> {
        let mut repos: BTreeMap<String, Users> = BTreeMap::new();
        for follow in follows {
            if !follow.following() || !follow.thing.listens() {
                continue;
            }
            let Thing::PullRequest { repo, number } = &follow.thing else {
                continue;
            };
            let (_, users) = repos
                .entry(repo.to_ascii_lowercase())
                .or_insert_with(|| (repo.as_str(), Vec::new()));
            users.push((follow, *number));
        }
        self.subs.retain(|key, _| repos.contains_key(key));
        let mut wakes: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
        let mut woke = |id: &str, why: &'static str| {
            let whys = wakes.entry(id.to_owned()).or_default();
            if !whys.contains(&why) {
                whys.push(why);
            }
        };
        for (key, (repo, users)) in repos {
            let ids: BTreeSet<String> = users.iter().map(|(f, _)| f.id.clone()).collect();
            let Some(sub) = self.subs.get_mut(&key) else {
                let mut sub = self
                    .connect(profile, (gh, az, store), repo, now, None)
                    .await;
                if sub.open {
                    ids.iter().for_each(|id| woke(id, SUBSCRIBED));
                }
                sub.follows = ids;
                self.subs.insert(key, sub);
                continue;
            };
            if sub.open {
                ids.difference(&sub.follows)
                    .for_each(|id| woke(id, SUBSCRIBED));
            }
            sub.follows = ids;
            while let Ok(heard) = sub.heard.try_recv() {
                match heard {
                    Heard::Event(event) => {
                        for (follow, number) in &users {
                            if let Some(why) = event.about(*number, follow.seen.as_ref()) {
                                woke(&follow.id, why);
                            }
                        }
                    }
                    Heard::Ended(why) if sub.open => {
                        sub.open = false;
                        sub.child = None;
                        sub.why = Some(why);
                        let lasted = now.saturating_sub(sub.since) >= LASTED_SECS;
                        sub.tries = if lasted { 1 } else { sub.tries + 1 };
                        sub.retry_at = now + retry_after(sub.tries);
                    }
                    Heard::Ended(_) => {}
                }
            }
            let why = if sub.open && now >= sub.since + RENEW_SECS {
                Some("it renewed its subscription")
            } else if sub.open {
                None
            } else if let Some(until) = sub.off_until {
                (now >= until).then_some("it subscribed again")
            } else if sub.tries >= MAX_TRIES {
                sub.off_until = Some(now + RENEW_SECS);
                let why = sub.why.take().unwrap_or_default();
                sub.why = Some(format!(
                    "{why}; it didn't connect {MAX_TRIES} times in a row, so it tries again in \
                     a day"
                ));
                None
            } else {
                (now >= sub.retry_at).then_some(RECONNECTED)
            };
            let Some(why) = why else {
                continue;
            };
            let mut old = self.subs.remove(&key).expect("it has a subscription");
            old.child = None;
            // A renewal starts the new forward once the old one ended, as GitHub may let the
            // repository have only one.
            if old.open {
                ended(&mut old.heard).await;
            }
            if why != RECONNECTED {
                old.tries = 0;
            }
            let mut sub = self
                .connect(profile, (gh, az, store), repo, now, Some(&old))
                .await;
            if sub.open {
                old.follows.iter().for_each(|id| woke(id, why));
            }
            sub.follows = old.follows;
            self.subs.insert(key, sub);
        }
        wakes
    }

    /// A subscription to the events of `repo` (`host/slug`) at `now`, after `old`: running,
    /// or else ended, saying why.
    async fn connect(
        &self,
        profile: &Profile,
        (gh, az, store): (&Cli, &Cli, &dyn CredentialStore),
        repo: &str,
        now: u64,
        old: Option<&Sub>,
    ) -> Sub {
        let (tx, heard) = mpsc::unbounded_channel();
        let mut sub = Sub {
            follows: BTreeSet::new(),
            child: None,
            heard,
            open: false,
            since: now,
            connects: old.map_or(0, |old| old.connects),
            tries: old.map_or(0, |old| old.tries),
            retry_at: now,
            off_until: None,
            why: None,
        };
        let spawned = match Repository::reached(profile, gh, az, store, repo).await {
            Ok(repository) => spawn(gh, &repository).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    "gh isn't installed, so gh webhook forward can't run".to_owned()
                }
                _ => format!("gh webhook forward didn't start: {e}"),
            }),
            Err(why) => Err(why),
        };
        match spawned {
            Ok(mut tree) => {
                let child = tree.child();
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                tokio::spawn(hear(stdout, stderr, tx, self.wake.clone()));
                sub.child = Some(tree);
                sub.open = true;
                sub.connects += 1;
            }
            Err(why) => {
                sub.tries += 1;
                sub.why = Some(crate::inbox::cut(&why, MAX_WHY_CHARS));
                sub.retry_at = now + retry_after(sub.tries);
            }
        }
        sub
    }
}

/// `gh webhook forward` for the events of `repository`'s pull requests, with its account,
/// printing them, in a [`Tree`] with the extension it runs.
fn spawn(gh: &Cli, repository: &Repository) -> std::io::Result<Tree> {
    let repo = format!("--repo={}", repository.repo().slug);
    let events = format!("--events={EVENTS}");
    let mut cmd = gh.command(&["webhook", "forward", &repo, &events]);
    let token = repository.token();
    cmd.envs([
        ("GH_TOKEN", token),
        ("GH_ENTERPRISE_TOKEN", token),
        ("GH_HOST", HOST),
    ]);
    Tree::spawn(&mut cmd)
}

/// Waits for a killed subscription's reader to say it ended, [`END_WAIT`] at most; what it
/// heard meanwhile is let go, as a renewal reads every follow's pull request again.
async fn ended(heard: &mut mpsc::UnboundedReceiver<Heard>) {
    let _ = tokio::time::timeout(END_WAIT, async {
        while let Some(said) = heard.recv().await {
            if matches!(said, Heard::Ended(_)) {
                return;
            }
        }
    })
    .await;
}

/// Reads the events a subscription prints on `stdout`, each a JSON value on one line or more,
/// telling `tx` of each, and `wake`; then that it ended, with gh's last words on `stderr`.
async fn hear(
    stdout: Option<impl AsyncRead + Unpin>,
    stderr: Option<impl AsyncRead + Unpin>,
    tx: mpsc::UnboundedSender<Heard>,
    wake: Arc<Notify>,
) {
    let out = async {
        let Some(stdout) = stdout else {
            return;
        };
        let mut lines = BufReader::new(stdout).lines();
        let mut buffer = String::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if buffer.len() + line.len() > MAX_EVENT_BYTES {
                buffer.clear();
                continue;
            }
            buffer.push_str(&line);
            buffer.push('\n');
            if buffer.trim().is_empty() {
                buffer.clear();
                continue;
            }
            match serde_json::from_str::<Value>(&buffer) {
                Ok(value) => {
                    buffer.clear();
                    if let Some(event) = Event::of(&value) {
                        let _ = tx.send(Heard::Event(event));
                        wake.notify_one();
                    }
                }
                Err(e) if e.is_eof() => {}
                Err(_) => buffer.clear(),
            }
        }
    };
    let err = async {
        let (mut last, mut no_extension) = (None, false);
        if let Some(stderr) = stderr {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = line.trim();
                no_extension |= line.contains(NO_EXTENSION);
                if !line.is_empty() {
                    last = Some(line.to_owned());
                }
            }
        }
        (last, no_extension)
    };
    let ((), (last, no_extension)) = tokio::join!(out, err);
    let why = match last {
        _ if no_extension => {
            "gh has no webhook extension (gh extension install cli/gh-webhook)".to_owned()
        }
        Some(said) => {
            let said = crate::redact::redact(&said).0;
            format!("gh webhook forward ended: {}", crate::runs::one_line(&said))
        }
        None => "gh webhook forward ended".to_owned(),
    };
    let _ = tx.send(Heard::Ended(crate::inbox::cut(&why, MAX_WHY_CHARS)));
    wake.notify_one();
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Each event a subscription prints is read for what it is about only: a review submitted
    /// on the pull request, a comment made on its lines, its state or head changed, a check
    /// suite of it or of its head completed, and a push to its base branch wake its follow; the
    /// same events about another pull request, another branch's push, a review or a comment
    /// edited, and what isn't an event don't. A payload wrapped with its headers counts as the
    /// payload alone.
    #[test]
    fn an_event_wakes_a_follow_only_when_it_is_about_its_pull_request() {
        let seen = Seen {
            at: 0,
            facts: BTreeMap::from([
                ("head".to_owned(), "abc".to_owned()),
                ("base".to_owned(), "main".to_owned()),
            ]),
        };
        let woken = |value: Value| Event::of(&value).and_then(|e| e.about(12, Some(&seen)));
        let pull = |action: &str, number: u64| {
            json!({ "action": action, "number": number,
                    "pull_request": { "number": number } })
        };
        let review = |action: &str, number: u64| {
            json!({ "action": action, "review": { "state": "approved" },
                    "pull_request": { "number": number } })
        };
        let comment = |action: &str, number: u64| {
            json!({ "action": action, "comment": { "in_reply_to_id": 7 },
                    "pull_request": { "number": number } })
        };
        let suite = |numbers: &[u64], head: &str| {
            let pulls: Vec<Value> = numbers.iter().map(|n| json!({ "number": n })).collect();
            json!({ "action": "completed",
                    "check_suite": { "head_sha": head, "pull_requests": pulls } })
        };
        let push = |reference: &str| json!({ "ref": reference, "before": "a", "after": "b" });

        assert_eq!(
            woken(review("submitted", 12)),
            Some("a review was submitted")
        );
        assert_eq!(
            woken(comment("created", 12)),
            Some("someone commented on its lines")
        );
        assert_eq!(woken(pull("closed", 12)), Some("its state changed"));
        assert_eq!(woken(pull("synchronize", 12)), Some("its head changed"));
        assert_eq!(woken(suite(&[12], "fff")), Some("a check suite completed"));
        assert_eq!(woken(suite(&[], "abc")), Some("a check suite completed"));
        let moved = Some("its base branch moved, so it may conflict now");
        assert_eq!(woken(push("refs/heads/main")), moved);
        let wrapped = json!({
            "header": { "X-GitHub-Event": ["pull_request"] },
            "body": pull("reopened", 12).to_string(),
        });
        assert_eq!(woken(wrapped), Some("its state changed"));

        for other in [
            review("submitted", 13),
            review("edited", 12),
            comment("created", 13),
            comment("edited", 12),
            pull("closed", 13),
            pull("labeled", 12),
            suite(&[13], "fff"),
            push("refs/heads/feature"),
            json!({ "zen": "Keep it logically awesome." }),
        ] {
            assert_eq!(woken(other.clone()), None, "{other}");
        }
    }
}
