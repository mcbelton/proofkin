//! GitHub's failures that pass in a moment (#1588): a TLS handshake that timed out, a
//! connection reset or refused, a timeout, a host name that didn't resolve, a server error
//! (HTTP 502, 503 or 504) or one of GitHub's secondary rate limits. One classifier reads them
//! in what git and the GitHub CLI say: git's pushes try again after them, and so do the calls
//! to GitHub of review and CI-fix rounds ([`retry_transient`]). Sign-in and permission errors
//! don't pass by waiting, so nothing tries them again.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use anyhow::Result;

use super::PUSH_PROGRESS;

/// How long a review or CI-fix round waits before it calls GitHub again after a failure that
/// passes, in seconds: three more tries, within a minute.
const RETRY_WAITS: [u64; 3] = [5, 15, 40];

/// A failure of GitHub's, or of the network to it, that passes in a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transient {
    /// The TLS handshake timed out: the request wasn't sent.
    TlsHandshake,
    /// The connection was reset.
    Reset,
    /// The connection was refused, or couldn't be made: the request wasn't sent.
    Refused,
    /// The call, or its connection, timed out.
    Timeout,
    /// The host's name didn't resolve: the request wasn't sent.
    NameNotResolved,
    /// GitHub answered with server error 502, 503 or 504.
    Server(u16),
    /// GitHub refused the request, carrying out none of it, for one of its secondary rate
    /// limits.
    SecondaryRateLimit,
    /// The GitHub CLI's answer wasn't JSON that could be read (see [`UNREADABLE`], #3351).
    Unreadable,
}

/// What the boss says of an answer of the GitHub CLI that isn't JSON it can read, or of the CLI
/// failing to read JSON itself (#3351): it may read whole the next time, so it passes.
pub(crate) const UNREADABLE: &str = "gh's answer couldn't be read";

/// The error for an answer of the GitHub CLI that couldn't be read (see [`UNREADABLE`]), with
/// the start of what it said, `said`, on one line.
pub(crate) fn unreadable(said: &str) -> anyhow::Error {
    let said = crate::runs::one_line(said);
    let mut cut: String = said.chars().take(200).collect();
    if said.chars().count() > 200 {
        cut.push('…');
    }
    if cut.is_empty() {
        anyhow::anyhow!("{UNREADABLE}")
    } else {
        anyhow::anyhow!("{UNREADABLE}: {cut}")
    }
}

/// Whether the GitHub CLI's failure `said` is about JSON it couldn't parse, in the words of Go
/// (the GitHub CLI's) or of Node.js (a fake's in tests): its own answer or input cut short or
/// half written, not GitHub's refusal.
pub(crate) fn unparsable_json(said: &str) -> bool {
    let said = said.to_lowercase();
    said.contains("unexpected end of json input")
        || said.contains("looking for beginning of value")
        || (said.contains("syntaxerror") && said.contains("json"))
}

impl Transient {
    /// The failure that passes `said` names: an error of git, of the GitHub CLI or of a call
    /// to GitHub, in any number of lines. None when it names none, or also names a failure
    /// that doesn't pass (see [`Said::Lasting`]).
    pub(crate) fn of(said: &str) -> Option<Self> {
        let mut passing = None;
        for line in said.lines() {
            match Said::of(line) {
                Said::Lasting => return None,
                Said::Passing(transient) => {
                    passing.get_or_insert(transient);
                }
                Said::Nothing => {}
            }
        }
        passing
    }

    /// Whether GitHub surely didn't take the request: it was never sent, or GitHub refused all
    /// of it. A call that changes something is then made again without making it twice.
    pub(crate) fn unsent(self) -> bool {
        matches!(
            self,
            Self::TlsHandshake | Self::Refused | Self::NameNotResolved | Self::SecondaryRateLimit
        )
    }
}

impl fmt::Display for Transient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TlsHandshake => f.write_str("TLS handshake timeout"),
            Self::Reset => f.write_str("connection reset"),
            Self::Refused => f.write_str("connection refused"),
            Self::Timeout => f.write_str("timeout"),
            Self::NameNotResolved => f.write_str("host name didn't resolve"),
            Self::Server(code) => write!(f, "HTTP {code}"),
            Self::SecondaryRateLimit => f.write_str("secondary rate limit"),
            Self::Unreadable => f.write_str(UNREADABLE),
        }
    }
}

/// What a line of git's or the GitHub CLI's words says of a failure.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Said {
    /// A failure that waiting doesn't mend: signing in, a permission, an enterprise policy, or
    /// another refusal of GitHub's (HTTP 4xx).
    Lasting,
    /// A failure that passes in a moment.
    Passing(Transient),
    /// Nothing either way.
    Nothing,
}

/// A failure to sign in, or a permission refused, in the words of GitHub, git and the GitHub
/// CLI.
const SIGN_IN_OR_PERMISSION: [&str; 11] = [
    "bad credentials",
    "requires authentication",
    "authentication failed",
    "authentication required",
    "gh auth login",
    "permission denied",
    "denied to ",
    "resource not accessible",
    "must have admin",
    "must have push",
    "write access to repository not granted",
];

/// A timeout, in the words of curl (git's), Go (the GitHub CLI's), tokio and Proofkin's calls.
const TIMEOUTS: [&str; 10] = [
    "timed out",
    "timeout was reached",
    "connection timeout",
    "i/o timeout",
    "due to timeout",
    "timeout exceeded",
    "timeout awaiting",
    "deadline exceeded",
    "deadline has elapsed",
    "didn't answer within",
];

impl Said {
    /// What `line` says.
    pub(crate) fn of(line: &str) -> Self {
        let line = line.trim().to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| line.contains(word));
        // What follows the words is what the CLI printed, whatever it says.
        if line.contains(UNREADABLE) {
            return Self::Passing(Transient::Unreadable);
        }
        if crate::github_policy::Refusal::of(&line).is_some() {
            return Self::Lasting;
        }
        // GitHub refuses with 403 or 429 for a secondary rate limit, which passes.
        if secondary_rate_limit(&line) {
            return Self::Passing(Transient::SecondaryRateLimit);
        }
        match http_status(&line) {
            Some(400..=499) => return Self::Lasting,
            Some(code @ 502..=504) => return Self::Passing(Transient::Server(code)),
            _ => {}
        }
        if has(&SIGN_IN_OR_PERMISSION) {
            return Self::Lasting;
        }
        let transient = if has(&[
            "handshake timeout",
            "handshake timed out",
            "ssl connection timeout",
        ]) {
            Transient::TlsHandshake
        } else if has(&[
            "connection reset",
            "connection was reset",
            "forcibly closed",
        ]) {
            Transient::Reset
        } else if has(&[
            "connection refused",
            "actively refused",
            "couldn't connect to server",
        ]) {
            Transient::Refused
        } else if has(&[
            "could not resolve host",
            "no such host",
            "name or service not known",
            "temporary failure in name resolution",
            // What the GitHub CLI says of a name that didn't resolve.
            "error connecting to",
        ]) {
            Transient::NameNotResolved
        } else if has(&["bad gateway"]) {
            Transient::Server(502)
        } else if has(&["service unavailable"]) {
            Transient::Server(503)
        } else if has(&["gateway timeout", "gateway time-out"]) {
            Transient::Server(504)
        } else if has(&TIMEOUTS) || line.ends_with(": timeout") || line == "timeout" {
            Transient::Timeout
        } else {
            return Self::Nothing;
        };
        Self::Passing(transient)
    }
}

/// Whether GitHub's `said` is about one of its secondary rate limits: something "was
/// submitted too quickly", "a secondary rate limit", or in its older words "an abuse
/// detection mechanism".
pub(crate) fn secondary_rate_limit(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "submitted too quickly",
        "secondary rate limit",
        "abuse detection",
    ]
    .iter()
    .any(|words| said.contains(words))
}

/// The HTTP status code in `detail`, lowercased words of git, curl or the GitHub CLI: "the
/// requested url returned error: 403", "http 502", "http/2 599", "(http 503)", "received http
/// code 502 from proxy".
pub(crate) fn http_status(detail: &str) -> Option<u16> {
    let code = if let Some((_, tail)) = detail.split_once("the requested url returned error:") {
        tail.split_ascii_whitespace().next()?
    } else {
        let mut words = detail.split_ascii_whitespace();
        words.find(|word| {
            let word = word.trim_start_matches('(');
            word == "http" || word.starts_with("http/")
        })?;
        let mut code = words.next()?;
        if code == "status" {
            code = words.next()?;
        }
        if code == "code" {
            code = words.next()?;
        }
        code
    };
    let code = code.trim_end_matches([')', ',', ':', ';']);
    if code.len() != 3 {
        return None;
    }
    code.parse().ok()
}

/// How long to wait before trying GitHub again after `secs` seconds of a push's or a round's
/// call's retry: `PROOFKIN_TEST_PUSH_RETRY_MS_PER_S` milliseconds per second in tests, which
/// keeps the waits' proportions and what the step reports.
pub(crate) fn retry_wait(secs: u64) -> Duration {
    std::env::var("PROOFKIN_TEST_PUSH_RETRY_MS_PER_S")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map_or(Duration::from_secs(secs), |ms| {
            Duration::from_millis(secs.saturating_mul(ms))
        })
}

/// Whether a call to GitHub is made again after a failure that passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeat {
    /// It reads, or making it again does no harm (resolving a thread): after any such failure.
    Safe,
    /// Made twice, it would show twice (a reply, a comment): only after a failure that shows
    /// GitHub didn't take it ([`Transient::unsent`]), as a server error or a lost answer may
    /// come after GitHub made it.
    IfUnsent,
}

/// Makes `call`, a review or CI-fix round's call to GitHub, and makes it again after a
/// failure that passes ([`Transient`]) as `repeat` allows: up to three more times, waiting 5,
/// 15 and 40 seconds first, within a minute. The step's card says why and how long it waits
/// (see [`PUSH_PROGRESS`]). It answers the first answer, or else the last failure; any other
/// failure, such as a sign-in or permission error, at once.
pub(crate) async fn retry_transient<T, F, Fut>(repeat: Repeat, mut call: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut waits = RETRY_WAITS.into_iter();
    loop {
        let error = match call().await {
            Ok(answer) => return Ok(answer),
            Err(error) => error,
        };
        let Some(transient) = Transient::of(&format!("{error:#}"))
            .filter(|transient| repeat == Repeat::Safe || transient.unsent())
        else {
            return Err(error);
        };
        let Some(secs) = waits.next() else {
            return Err(error);
        };
        let _ = PUSH_PROGRESS.try_with(|report| {
            report(format!(
                "a call to GitHub failed ({transient}); trying again in {secs} s"
            ));
        });
        tokio::time::sleep(retry_wait(secs)).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// What git, curl, the GitHub CLI and Proofkin's calls say when GitHub, or the network to
    /// it, fails for a moment: each names the failure that passes, whatever words Proofkin's
    /// own context adds.
    #[test]
    fn failures_that_pass_are_recognized_in_the_words_of_git_and_the_github_cli() {
        use Transient::*;
        for (said, transient) in [
            (
                r#"the GitHub CLI failed: Post "https://api.github.com/graphql": net/http: TLS handshake timeout"#,
                TlsHandshake,
            ),
            (
                "fatal: unable to access 'https://github.com/acme/app.git/': SSL connection timeout",
                TlsHandshake,
            ),
            (
                r#"couldn't check alice's repository permission: Post "https://api.github.com/graphql": net/http: TLS handshake timeout"#,
                TlsHandshake,
            ),
            (
                "read tcp 10.0.0.2:52914->140.82.112.6:443: read: connection reset by peer",
                Reset,
            ),
            (
                "error: RPC failed; curl 56 Recv failure: Connection was reset",
                Reset,
            ),
            (
                "wsarecv: An existing connection was forcibly closed by the remote host.",
                Reset,
            ),
            (
                "dial tcp 140.82.112.6:443: connect: connection refused",
                Refused,
            ),
            (
                "dial tcp 140.82.112.6:443: connectex: No connection could be made because the \
                 target machine actively refused it.",
                Refused,
            ),
            (
                "fatal: unable to access 'https://github.com/acme/app.git/': Failed to connect to \
                 github.com port 443 after 21 ms: Couldn't connect to server",
                Refused,
            ),
            ("dial tcp 140.82.112.6:443: i/o timeout", Timeout),
            (
                "context deadline exceeded (Client.Timeout exceeded while awaiting headers)",
                Timeout,
            ),
            ("error: RPC failed; curl 28 Operation timed out", Timeout),
            ("GitHub didn't answer within 60s", Timeout),
            (
                "GitHub didn't answer the collaborator permission request: deadline has elapsed",
                Timeout,
            ),
            (
                "error connecting to api.github.com\ncheck your internet connection or \
                 https://githubstatus.com",
                NameNotResolved,
            ),
            (
                "dial tcp: lookup api.github.com: no such host",
                NameNotResolved,
            ),
            (
                "fatal: unable to access 'https://github.com/acme/app.git/': Could not resolve \
                 host: github.com",
                NameNotResolved,
            ),
            (
                "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
                Server(502),
            ),
            (
                "the GitHub CLI failed: gh: Service Unavailable (HTTP 503)",
                Server(503),
            ),
            ("gh: HTTP 504", Server(504)),
            (
                "gh: You have exceeded a secondary rate limit. Please wait a few minutes before \
                 you try again. (HTTP 403)",
                SecondaryRateLimit,
            ),
            (
                "was submitted too quickly (a secondary rate limit; GitHub asked to wait 1 minute)",
                SecondaryRateLimit,
            ),
        ] {
            assert_eq!(Transient::of(said), Some(transient), "{said}");
        }
    }

    /// A failure that waiting doesn't mend never passes: signing in, a permission, an
    /// enterprise policy, GitHub's other refusals and errors, also beside the words of one that
    /// passes.
    #[test]
    fn sign_in_permission_and_other_failures_do_not_pass() {
        for said in [
            "HTTP 401: Bad credentials (https://api.github.com/graphql)\nTry authenticating \
             with:  gh auth login",
            "To get started with GitHub CLI, please run:  gh auth login",
            "fatal: Authentication failed for 'https://github.com/acme/app.git/'",
            "gh: Resource not accessible by integration (HTTP 403)",
            "remote: Permission to acme/app.git denied to mona.",
            "fatal: unable to access 'https://github.com/acme/app.git/': The requested URL \
             returned error: 403",
            "GitHub refused: the `acme` organization requires SAML single sign-on, and this \
             account's token isn't authorized for it.",
            "gh: API rate limit exceeded for user ID 1. (HTTP 403)",
            "gh: Not Found (HTTP 404)",
            "gh: Server Error (HTTP 500)",
            "GraphQL: Could not resolve to a node with the global id of 'PR_7'",
            "GitHub didn't confirm that it replied to the review thread",
            "",
            "dial tcp 140.82.112.6:443: i/o timeout\nHTTP 401: Bad credentials",
        ] {
            assert_eq!(Transient::of(said), None, "{said}");
        }
    }

    /// Makes a call that fails `fails` times saying `said`, then answers 7, through
    /// [`retry_transient`]: its answer, and when each try was made.
    async fn tries(fails: usize, repeat: Repeat, said: &str) -> (Result<u32>, Vec<Duration>) {
        let start = tokio::time::Instant::now();
        let made = Mutex::new(Vec::new());
        let answer = retry_transient(repeat, || {
            let mut made = made.lock().unwrap();
            made.push(start.elapsed());
            let fail = made.len() <= fails;
            async move {
                if fail {
                    anyhow::bail!("the GitHub CLI failed: {said}");
                }
                Ok(7)
            }
        })
        .await;
        (answer, made.into_inner().unwrap())
    }

    /// A call that fails for a moment is made again, and answers once GitHub does; the card
    /// says each wait. One that keeps failing so is made three more times, each wait longer
    /// than the one before and within a minute in all, then fails with its last error.
    #[tokio::test(start_paused = true)]
    async fn a_call_that_fails_for_a_moment_is_made_again_with_longer_waits_within_a_minute() {
        let blip = "net/http: TLS handshake timeout";
        let notes = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&notes);
        let report = Box::new(move |note| noted.lock().unwrap().push(note));
        let (answer, made) = PUSH_PROGRESS
            .scope(report, tries(2, Repeat::Safe, blip))
            .await;
        assert_eq!(answer.unwrap(), 7);
        assert_eq!(made.len(), 3);
        assert_eq!(
            *notes.lock().unwrap(),
            [
                "a call to GitHub failed (TLS handshake timeout); trying again in 5 s",
                "a call to GitHub failed (TLS handshake timeout); trying again in 15 s",
            ]
        );

        let (answer, made) = tries(usize::MAX, Repeat::Safe, blip).await;
        assert_eq!(made.len(), 4);
        let waits: Vec<Duration> = made.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(waits.windows(2).all(|w| w[0] < w[1]), "{waits:?}");
        assert!(made[3] <= Duration::from_secs(60), "{made:?}");
        let error = format!("{:#}", answer.unwrap_err());
        assert_eq!(error, format!("the GitHub CLI failed: {blip}"));
    }

    /// Other failures fail at once. A change (a reply, a comment) is made again only after a
    /// failure that shows GitHub didn't take it: after a server error, a reset connection or a
    /// timeout GitHub may have made it already.
    #[tokio::test(start_paused = true)]
    async fn other_failures_fail_at_once_and_a_change_is_made_again_only_if_github_didnt_take_it() {
        for said in ["HTTP 401: Bad credentials", "gh: Not Found (HTTP 404)"] {
            for repeat in [Repeat::Safe, Repeat::IfUnsent] {
                let (answer, made) = tries(1, repeat, said).await;
                assert!(answer.is_err(), "{said}");
                assert_eq!(made.len(), 1, "{said}");
            }
        }
        for unsent in [
            "net/http: TLS handshake timeout",
            "dial tcp: lookup api.github.com: no such host",
            "dial tcp 140.82.112.6:443: connect: connection refused",
            "gh: You have exceeded a secondary rate limit. (HTTP 403)",
        ] {
            let (answer, made) = tries(1, Repeat::IfUnsent, unsent).await;
            assert_eq!(answer.unwrap(), 7, "{unsent}");
            assert_eq!(made.len(), 2, "{unsent}");
        }
        for maybe_made in [
            "gh: HTTP 502",
            "read: connection reset by peer",
            "dial tcp 140.82.112.6:443: i/o timeout",
        ] {
            let (answer, made) = tries(1, Repeat::IfUnsent, maybe_made).await;
            assert!(answer.is_err(), "{maybe_made}");
            assert_eq!(made.len(), 1, "{maybe_made}");
            let (answer, made) = tries(1, Repeat::Safe, maybe_made).await;
            assert_eq!(answer.unwrap(), 7, "{maybe_made}");
            assert_eq!(made.len(), 2, "{maybe_made}");
        }
    }
}
