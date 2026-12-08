//! Spacing what the tracker creates on GitHub across the plans an agent runs with one
//! GitHub account (see [`Pacer`]).

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use tokio::time::Instant;

use super::*;

/// The most content GitHub takes from an account in a minute, and in an hour: past about 80
/// and 500 it refuses more as "was submitted too quickly" (a secondary rate limit).
const PER_MINUTE: usize = 80;
const PER_HOUR: usize = 500;
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
/// How long each piece of content a request creates holds back the next request: content
/// goes no faster than [`PER_MINUTE`] a minute, spread over it.
const SPACING: Duration = Duration::from_millis(750);
/// How long no content goes after GitHub refused a change for a secondary rate limit
/// without saying how long: a minute, twice as long for each rate limit in a row before it,
/// at most 15 minutes.
const BACKOFF: Duration = Duration::from_secs(60);
const LONGEST_BACKOFF: Duration = Duration::from_secs(15 * 60);

/// Whether mutation `field` creates content on GitHub, which GitHub limits: an issue, a
/// sub-issue or blocked-by link, a comment or a label.
pub(super) fn creates_content(field: &str) -> bool {
    matches!(
        field,
        "createIssue" | "addSubIssue" | "addBlockedBy" | "addComment" | "createLabel"
    )
}

/// How long a request that creates content waits for the account's [`Pacer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    /// As long as the pacer holds it back.
    Paced,
    /// Not at all: one the pacer would hold back isn't sent, and fails with [`HeldBack`].
    Never,
    /// Until then at most, else as with [`Wait::Never`].
    Until(Instant),
}

/// A request that creates content wasn't sent: the account's [`Pacer`] would have held it
/// back longer than it could wait (see [`Wait`]). GitHub made none of it, so it can go later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HeldBack;

impl std::fmt::Display for HeldBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitHub's limit for creating content was reached")
    }
}

impl std::error::Error for HeldBack {}

/// Spaces the requests that create content on GitHub with one account, so the plans an
/// agent runs with it stay within GitHub's limits for creating content: every tracker with
/// the account shares it (see [`for_account`]). A request that creates content waits its
/// turn, in the order they came, until the content before it is spread out ([`SPACING`] for
/// each issue, link or comment of a batch) and no more than [`PER_MINUTE`] pieces went in
/// the last minute and [`PER_HOUR`] in the last hour. When GitHub refuses a change, or part
/// of a batch, for a secondary rate limit, no content goes until GitHub's retry-after, or
/// for a backoff when it gave none ([`BACKOFF`]). Reads, and changes that create nothing,
/// aren't paced.
#[derive(Default)]
pub struct Pacer {
    /// Held by the request whose turn it is while it waits: the others wait behind it.
    turn: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// When content went and how much, oldest first: the last hour's.
    sent: VecDeque<(Instant, usize)>,
    /// The next request goes no sooner: the content before it, spread out.
    next: Option<Instant>,
    /// No content goes until then: GitHub refused a change for a secondary rate limit.
    held: Option<Instant>,
    /// The secondary rate limits GitHub answered in a row: each doubles the backoff.
    limits: u32,
}

impl Pacer {
    /// Waits until a request that creates `content` pieces of content (issues, links,
    /// comments) may go, after the requests that came before it, and counts them as gone.
    /// A request that creates none goes at once.
    pub(super) async fn admit(&self, content: usize) {
        if content == 0 {
            return;
        }
        let _turn = self.turn.lock().await;
        loop {
            let at = {
                let mut state = self.state();
                let now = Instant::now();
                let at = state.free(content, now);
                if at <= now {
                    state.went(content, now);
                    return;
                }
                at
            };
            // Looked at again then: a rate limit GitHub answered meanwhile holds it longer.
            tokio::time::sleep_until(at).await;
        }
    }

    /// [`Pacer::admit`], waiting no later than `by`: false, counting nothing, if the request
    /// may not go by then.
    pub(super) async fn admit_by(&self, content: usize, by: Instant) -> bool {
        tokio::time::timeout_at(by, self.admit(content))
            .await
            .is_ok()
    }

    /// When a request that creates `content` pieces of content may go as things stand: now,
    /// or later. Requests that wait their turn before it may make it later still.
    pub(super) fn free_at(&self, content: usize) -> Instant {
        self.state().free(content, Instant::now())
    }

    /// GitHub refused a change, or part of a batch, for a secondary rate limit and asked to
    /// wait `retry_after` (none: it didn't say): no content goes until then, or for the
    /// backoff.
    pub(super) fn limited(&self, retry_after: Option<Duration>) {
        let mut state = self.state();
        let backoff = BACKOFF
            .saturating_mul(2u32.saturating_pow(state.limits))
            .min(LONGEST_BACKOFF);
        state.limits = state.limits.saturating_add(1);
        let until = Instant::now() + retry_after.unwrap_or(backoff);
        state.held = Some(state.held.map_or(until, |held| held.max(until)));
    }

    /// GitHub took content without a rate limit: the next backoff is a minute again.
    pub(super) fn took(&self) {
        self.state().limits = 0;
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// When `content` more pieces may go, `now` or later.
    fn free(&self, content: usize, now: Instant) -> Instant {
        let from = [self.next, self.held]
            .into_iter()
            .flatten()
            .fold(now, Instant::max);
        [(MINUTE, PER_MINUTE), (HOUR, PER_HOUR)]
            .into_iter()
            .map(|(window, most)| self.room(window, most, content.min(most), from))
            .fold(from, Instant::max)
    }

    /// When `content` more pieces fit in the `window` up to then with no more than `most`
    /// in it, `from` or later: once enough of those in it at `from` have left it.
    fn room(&self, window: Duration, most: usize, content: usize, from: Instant) -> Instant {
        let first = self.sent.partition_point(|(at, _)| *at + window <= from);
        let within = self.sent.range(first..);
        let mut over =
            (within.clone().map(|(_, n)| n).sum::<usize>() + content).saturating_sub(most);
        let mut free = from;
        for (at, n) in within {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(*n);
            free = *at + window;
        }
        free
    }

    /// Counts `content` pieces as gone `now`, and holds the next request back after them.
    fn went(&mut self, content: usize, now: Instant) {
        while self.sent.front().is_some_and(|(at, _)| *at + HOUR <= now) {
            self.sent.pop_front();
        }
        self.sent.push_back((now, content));
        let pieces = u32::try_from(content).unwrap_or(u32::MAX);
        self.next = Some(now + SPACING.saturating_mul(pieces));
    }
}

type Pacers = Mutex<HashMap<(String, String), Arc<Pacer>>>;

/// The pacer of `user`'s GitHub account on `host`, which every tracker with the account
/// shares.
pub(super) fn for_account(host: &str, user: &str) -> Arc<Pacer> {
    static PACERS: OnceLock<Pacers> = OnceLock::new();
    let mut pacers = PACERS
        .get_or_init(Pacers::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let account = (host.to_ascii_lowercase(), user.to_ascii_lowercase());
    pacers.entry(account).or_default().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, config};
    use crate::tracker::tracking::start_with;

    /// Five plans of 17 steps, each after the one before, submitted at once with one GitHub
    /// account start their steps within seconds, without waiting for their step issues, and
    /// make their 90 issues, their blocked-by links and their plan records in the background,
    /// spaced across the plans: each request that creates content goes 750 ms after the one
    /// before it for each piece that one created, whichever plan it was for, so no more than
    /// 80 go in any minute. Every issue and link is made, and each run gets its step issues.
    #[tokio::test(start_paused = true)]
    async fn plans_submitted_at_once_make_their_issues_spaced_within_githubs_limits() {
        let fake = Arc::new(Fake {
            pacer: Some(Arc::default()),
            ..Fake::default()
        });
        let repo = TrackerConfig {
            repo: "acme/paced".into(),
            project: None,
            ..config()
        };
        let texts: Vec<String> = (1..=5)
            .map(|p| {
                let steps: Vec<String> = (1..=17)
                    .map(|s| match s {
                        1 => format!("s1 @worker Step 1 of plan {p}"),
                        s => format!("s{s} after s{} @worker Step {s} of plan {p}", s - 1),
                    })
                    .collect();
                steps.join("\n")
            })
            .collect();
        let plans: Vec<Plan> = texts.iter().map(|t| Plan::parse(t).unwrap()).collect();
        let start = Instant::now();
        let runs = plans.iter().enumerate().map(|(i, plan)| {
            let (fake, repo) = (fake.clone(), repo.clone());
            async move {
                let run = format!("r{i}");
                start_with(fake, repo, plan, &run, "boss", None)
                    .await
                    .unwrap()
            }
        });
        let trackings = futures_util::future::join_all(runs).await;
        // Only the runs' own issues went first: the step issues wait.
        let took = start.elapsed();
        assert!(took <= Duration::from_secs(3), "{took:?}");
        let waiting = "GitHub's limit for creating issues was reached; 17 step issues will be \
                       created when it allows";
        for tracking in &trackings {
            assert!(tracking.tracked.steps.is_empty());
            assert_eq!(tracking.tracked.problems, [waiting]);
        }
        tokio::time::sleep(10 * MINUTE).await;
        assert_eq!(fake.calls("createIssue").len(), 90);
        assert_eq!(fake.calls("addBlockedBy").len(), 80);
        // Each plan's issue, its steps' issues, its plan record and its links.
        let content = fake.content.lock().unwrap().clone();
        let pieces: usize = content.iter().map(|(_, n)| n).sum();
        assert_eq!(pieces, 5 * (1 + 17 + 1 + 16), "{content:?}");
        for pair in content.windows(2) {
            let ((sent, made), (next, _)) = (pair[0], pair[1]);
            let spacing = SPACING * u32::try_from(made).unwrap();
            assert!(next - sent >= spacing, "{content:?}");
        }
        for (i, (at, _)) in content.iter().enumerate() {
            let minute: usize = content[i..]
                .iter()
                .take_while(|(then, _)| *then < *at + MINUTE)
                .map(|(_, n)| n)
                .sum();
            assert!(minute <= PER_MINUTE, "{minute} from {:?}", *at - start);
        }
        // Spaced, not at once: the last went over a minute after the first.
        let last = content.last().unwrap().0;
        assert!(last - start > MINUTE, "{:?}", last - start);
        // Each run has its step issues, and its problems say they were made later.
        let made = "GitHub's limit for creating issues was reached; 17 step issues were created \
                    when it allowed";
        for ((tracking, plan), text) in trackings.into_iter().zip(&plans).zip(&texts) {
            let record = RunRecord::new("boss", "id", text, plan, &BTreeMap::new(), 0);
            let tracked = tracking.finish(&record).await;
            assert_eq!(tracked.steps.len(), 17);
            assert_eq!(tracked.problems, [made]);
        }
    }

    /// When GitHub refuses content for a secondary rate limit, a whole request or part of a
    /// batch, no tracker of the account creates any until GitHub's retry-after, or for a
    /// backoff when it didn't say how long: a minute, twice as long for each rate limit in a
    /// row before it, and a minute again once GitHub took content. Changes that create
    /// nothing go on.
    #[tokio::test(start_paused = true)]
    async fn a_rate_limit_holds_all_content_creation_until_githubs_retry_after_or_a_backoff() {
        let fake = Arc::new(Fake {
            pacer: Some(Arc::default()),
            // GitHub refuses a comment, asking to wait 90 seconds; makes the first of three
            // issues and refuses the others, not saying how long; refuses a comment again.
            too_quick: Mutex::new(VecDeque::from([
                (0, Some(Duration::from_secs(90))),
                (1, None),
                (0, None),
            ])),
            ..Fake::default()
        });
        let repo = TrackerConfig {
            project: None,
            ..config()
        };
        // Two plans' trackers with the account.
        let one = Tracker::connect(fake.clone(), repo.clone()).await.unwrap();
        let other = Tracker::connect(fake.clone(), repo).await.unwrap();
        let comment = || {
            let input = json!({ "subjectId": "I1", "body": "Done." });
            vec![op("addComment", "AddCommentInput", input)]
        };
        let start = Instant::now();
        let refused = one.run_ops("Comment", comment()).await.remove(0);
        let why = format!("{:#}", refused.unwrap_err());
        assert!(why.starts_with("was submitted too quickly"), "{why}");
        let input = json!({ "assignableId": "I1", "assigneeIds": ["U1"] });
        let assign = op(
            "addAssigneesToAssignable",
            "AddAssigneesToAssignableInput",
            input,
        );
        assert!(one.run_ops("Assign", vec![assign]).await[0].is_ok());
        assert_eq!(start.elapsed(), Duration::ZERO, "it creates nothing");
        let issues: Vec<NewIssue> = (1..=3)
            .map(|i| NewIssue {
                title: format!("Issue {i}"),
                ..NewIssue::default()
            })
            .collect();
        let (made, _) = other.create(&issues).await;
        assert!(made[0].is_ok());
        for refused in &made[1..] {
            let why = format!("{:#}", refused.as_ref().unwrap_err());
            assert!(why.contains("was submitted too quickly"), "{why}");
        }
        assert!(one.run_ops("Comment", comment()).await[0].is_err());
        assert!(other.run_ops("Comment", comment()).await[0].is_ok());
        fake.too_quick.lock().unwrap().push_back((0, None));
        assert!(one.run_ops("Comment", comment()).await[0].is_err());
        assert!(other.run_ops("Comment", comment()).await[0].is_ok());
        let content: Vec<(Duration, usize)> = fake
            .content
            .lock()
            .unwrap()
            .iter()
            .map(|(at, n)| (*at - start, *n))
            .collect();
        let (s, ms) = (Duration::from_secs, Duration::from_millis);
        // 90 seconds, as GitHub asked; 2 minutes for the second rate limit in a row, 4 for
        // the third; after a comment GitHub took, a minute.
        assert_eq!(
            content,
            [
                (s(0), 1),
                (s(90), 3),
                (s(210), 1),
                (s(450), 1),
                (ms(450_750), 1),
                (ms(510_750), 1),
            ]
        );
    }

    /// Each plan's tracker calls GitHub with a connection of its own, and those of one
    /// account (whatever the case of its login) share its pacer: past 500 pieces of content
    /// in an hour, through any of them, the next waits until the first are an hour old,
    /// while another account's go at once.
    #[tokio::test(start_paused = true)]
    async fn an_accounts_trackers_share_one_pacer_that_lets_500_pieces_go_an_hour() {
        let pacer = |user: &str| {
            let creds = GithubCredentials {
                user: user.into(),
                host: "pace.example".into(),
                token: String::new(),
            };
            GhApi::new(creds).pacer().expect("GitHub's API is paced")
        };
        let (one, other) = (pacer("alice"), pacer("Alice"));
        let start = Instant::now();
        for _ in 0..25 {
            one.admit(20).await;
        }
        // 500, spread out at 80 a minute: the last went 6 minutes in.
        assert_eq!(start.elapsed(), Duration::from_secs(360));
        other.admit(1).await;
        assert_eq!(start.elapsed(), HOUR);
        pacer("bob").admit(20).await;
        assert_eq!(start.elapsed(), HOUR);
    }
}
