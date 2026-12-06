//! GitHub's rate limits for the tokens this program calls GitHub with (#1212).
//!
//! GitHub answers each API call with what is left of the token's rate limit (its
//! `x-ratelimit-*` headers). [`crate::tracker::GhApi`] asks the GitHub CLI to print them
//! (`gh api --include`) and notes them here, by host and account. Pull request polling asks
//! [`pace`] how long to wait: its usual interval while a fifth or more of a limit is left;
//! longer below that, so what is left lasts until the limit resets; and until the reset once
//! nothing is left. [`low_notice`] says so for the feed, once until the limit resets.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::llm::thousands;
use crate::pulls::duration_words;

/// The rate limits pull request polling uses: GraphQL's (states, checks, reviews) and REST's
/// (commit statuses, workflow runs, branch updates).
const POLLED: [&str; 2] = ["graphql", "core"];

/// Polling slows down once less than one in this many of a limit's calls is left.
const LOW: u64 = 5;

/// The longest polling waits for a limit to reset (GitHub's reset every hour).
const LONGEST: Duration = Duration::from_secs(3600);

/// What GitHub said is left of one of a token's rate limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimit {
    /// Which limit: `core` (REST), `graphql`, `search`...
    pub resource: String,
    pub limit: u64,
    pub remaining: u64,
    /// When it resets, in Unix seconds.
    pub reset: u64,
}

impl RateLimit {
    /// How low it is at `now`: 0 while a fifth or more is left (or it has reset), 1 below
    /// that, 2 once nothing is left.
    fn level(&self, now: u64) -> u8 {
        if self.reset <= now || self.limit == 0 || self.remaining.saturating_mul(LOW) >= self.limit
        {
            0
        } else if self.remaining == 0 {
            2
        } else {
            1
        }
    }

    /// How long polling waits at `now`, `every` being its usual interval.
    fn wait(&self, every: Duration, now: u64) -> Duration {
        let level = self.level(now);
        if level == 0 {
            return every;
        }
        let left = Duration::from_secs((self.reset - now).saturating_add(1)).min(LONGEST);
        if level == 2 {
            return left.max(every);
        }
        // At a fifth left, the usual interval; at a tenth, twice as long; and so on.
        let slower = self.limit as f64 / (self.remaining * LOW) as f64;
        Duration::try_from_secs_f64(every.as_secs_f64() * slower)
            .unwrap_or(left)
            .min(left)
            .max(every)
    }
}

/// Splits what `gh api --include` printed into the rate limit its headers report, if they
/// report one, and the answer's body. Output that doesn't start with a status line is all
/// body.
pub fn split(out: &[u8]) -> (Option<RateLimit>, &[u8]) {
    if !out.starts_with(b"HTTP/") {
        return (None, out);
    }
    // The status line ("HTTP/2.0 200 OK"), then a header a line up to an empty line.
    let Some(end) = out.iter().position(|b| *b == b'\n') else {
        return (None, &[]);
    };
    let mut rest = &out[end + 1..];
    let mut headers = HashMap::new();
    while let Some(end) = rest.iter().position(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(&rest[..end]);
        rest = &rest[end + 1..];
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            return (rate_limit(&headers), rest);
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(
                plain(name).trim().to_ascii_lowercase(),
                value.trim().to_owned(),
            );
        }
    }
    (rate_limit(&headers), &[])
}

/// `text` without the terminal color codes (`ESC [ ... m`) `gh` gives header names when it
/// is made to color what it prints.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut code = false;
    for c in text.chars() {
        if c == '\u{1b}' {
            code = true;
        } else if code {
            // A code ends with its first letter.
            code = !c.is_ascii_alphabetic();
        } else {
            out.push(c);
        }
    }
    out
}

fn rate_limit(headers: &HashMap<String, String>) -> Option<RateLimit> {
    let number = |name: &str| -> Option<u64> { headers.get(name)?.parse().ok() };
    Some(RateLimit {
        resource: headers
            .get("x-ratelimit-resource")
            .cloned()
            .unwrap_or_else(|| "core".to_owned()),
        limit: number("x-ratelimit-limit")?,
        remaining: number("x-ratelimit-remaining")?,
        reset: number("x-ratelimit-reset")?,
    })
}

#[derive(Default)]
struct Account {
    limits: HashMap<String, RateLimit>,
    /// The reset and level each limit was last said to be low for.
    told: HashMap<String, (u64, u8)>,
}

type Accounts = Mutex<HashMap<(String, String), Account>>;

fn accounts() -> &'static Accounts {
    static ACCOUNTS: OnceLock<Accounts> = OnceLock::new();
    ACCOUNTS.get_or_init(Accounts::default)
}

fn account_key(host: &str, user: &str) -> (String, String) {
    (host.to_ascii_lowercase(), user.to_ascii_lowercase())
}

/// Notes what GitHub said is left of `user`'s rate limit on `host`. Answers can arrive out
/// of order: until the limit resets, the least left counts.
pub fn note(host: &str, user: &str, limit: RateLimit) {
    let mut accounts = accounts().lock().unwrap_or_else(PoisonError::into_inner);
    let limits = &mut accounts.entry(account_key(host, user)).or_default().limits;
    let kept = match limits.remove(&limit.resource) {
        Some(known) if known.reset > limit.reset => known,
        Some(known) if known.reset == limit.reset => RateLimit {
            remaining: known.remaining.min(limit.remaining),
            ..limit
        },
        _ => limit,
    };
    limits.insert(kept.resource.clone(), kept);
}

/// How long pull request polling with `user`'s token on `host` waits, `every` being its
/// usual interval: longer while less than a fifth of the token's GraphQL or REST rate limit
/// is left, so what is left lasts until it resets, and until it resets once nothing is left
/// (an hour at most).
pub fn pace(host: &str, user: &str, every: Duration) -> Duration {
    pace_at(host, user, every, unix_now())
}

fn pace_at(host: &str, user: &str, every: Duration, now: u64) -> Duration {
    let accounts = accounts().lock().unwrap_or_else(PoisonError::into_inner);
    let Some(account) = accounts.get(&account_key(host, user)) else {
        return every;
    };
    POLLED
        .iter()
        .filter_map(|resource| account.limits.get(*resource))
        .map(|limit| limit.wait(every, now))
        .fold(every, Duration::max)
}

/// What to tell the feed about `user`'s token on `host` when the GraphQL or REST rate limit
/// pull request polling uses runs low, and when it runs out: once each until it resets.
pub fn low_notice(host: &str, user: &str) -> Option<String> {
    low_notice_at(host, user, unix_now())
}

fn low_notice_at(host: &str, user: &str, now: u64) -> Option<String> {
    let mut accounts = accounts().lock().unwrap_or_else(PoisonError::into_inner);
    let account = accounts.get_mut(&account_key(host, user))?;
    for resource in POLLED {
        let Some(limit) = account.limits.get(resource) else {
            continue;
        };
        let level = limit.level(now);
        let told = account.told.get(resource).copied();
        if level == 0 || told.is_some_and(|(reset, was)| reset == limit.reset && was >= level) {
            continue;
        }
        account
            .told
            .insert(resource.to_owned(), (limit.reset, level));
        return Some(notice(user, limit, now));
    }
    None
}

fn notice(user: &str, limit: &RateLimit, now: u64) -> String {
    let api = if limit.resource == "graphql" {
        "GraphQL"
    } else {
        "REST"
    };
    let resets = duration_words(Duration::from_secs(limit.reset.saturating_sub(now)));
    if limit.remaining == 0 {
        format!(
            "GitHub's rate limit for {user}'s token ran out: none of {} left on its {api} API \
             until it resets in {resets}; this agent checks pull requests again then",
            thousands(limit.limit)
        )
    } else {
        format!(
            "GitHub's rate limit for {user}'s token is low: {} of {} left on its {api} API \
             until it resets in {resets}; this agent checks pull requests less often until then",
            thousands(limit.remaining),
            thousands(limit.limit)
        )
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_limit_comes_from_the_headers_gh_prints() {
        let out = b"HTTP/2.0 200 OK\n\
            Content-Type: application/json\r\n\
            \x1b[1;34mX-Ratelimit-Limit\x1b[m: 5000\r\n\
            X-Ratelimit-Remaining: 4321\r\n\
            X-Ratelimit-Reset: 1700000000\r\n\
            X-Ratelimit-Resource: graphql\r\n\
            \r\n\
            {\"data\":{}}";
        let (limit, body) = split(out);
        let reported = RateLimit {
            resource: "graphql".into(),
            limit: 5_000,
            remaining: 4_321,
            reset: 1_700_000_000,
        };
        assert_eq!(limit, Some(reported));
        assert_eq!(body, b"{\"data\":{}}");
        // Without headers (an older GitHub CLI's answer), all of it is the body.
        assert_eq!(split(b"{\"data\":{}}"), (None, &b"{\"data\":{}}"[..]));
    }

    #[test]
    fn polling_slows_when_the_remaining_rate_limit_is_low() {
        let (host, user) = ("rate-limit-pace.example", "alice");
        let (every, now) = (Duration::from_secs(60), 1_000_000);
        let left = |resource: &str, remaining| RateLimit {
            resource: resource.into(),
            limit: 5_000,
            remaining,
            reset: now + 1_799,
        };
        let waits = |at| pace_at(host, user, every, at);
        // Nothing known, or a fifth or more left: its usual interval.
        assert_eq!(waits(now), every);
        note(host, user, left("graphql", 1_000));
        assert_eq!(waits(now), every);
        // Less: what is left lasts until it resets; at a tenth left, it waits twice as long.
        note(host, user, left("graphql", 500));
        assert_eq!(waits(now), every * 2);
        // An answer that arrives late doesn't leave more.
        note(host, user, left("graphql", 900));
        assert_eq!(waits(now), every * 2);
        // Nothing left: it waits until the limit resets.
        note(host, user, left("core", 0));
        assert_eq!(waits(now), Duration::from_secs(1_800));
        // Once it has reset, its usual interval again; other accounts never slowed.
        assert_eq!(waits(now + 1_800), every);
        assert_eq!(pace_at(host, "bob", every, now), every);
    }

    #[test]
    fn a_low_rate_limit_is_told_once_until_it_resets() {
        let (host, user) = ("rate-limit-notice.example", "alice");
        let now = 1_000_000;
        let core = |remaining, reset| RateLimit {
            resource: "core".into(),
            limit: 5_000,
            remaining,
            reset,
        };
        note(host, user, core(2_000, now + 600));
        assert_eq!(low_notice_at(host, user, now), None);
        note(host, user, core(400, now + 600));
        assert_eq!(
            low_notice_at(host, user, now).as_deref(),
            Some(
                "GitHub's rate limit for alice's token is low: 400 of 5,000 left on its REST API \
                 until it resets in 10 minutes; this agent checks pull requests less often until \
                 then"
            )
        );
        assert_eq!(low_notice_at(host, user, now), None);
        // Out: said once more.
        note(host, user, core(0, now + 600));
        assert_eq!(
            low_notice_at(host, user, now + 300).as_deref(),
            Some(
                "GitHub's rate limit for alice's token ran out: none of 5,000 left on its REST \
                 API until it resets in 5 minutes; this agent checks pull requests again then"
            )
        );
        assert_eq!(low_notice_at(host, user, now + 300), None);
        // Low again after it reset: said again.
        note(host, user, core(300, now + 4_200));
        assert!(low_notice_at(host, user, now + 700).is_some());
    }
}
