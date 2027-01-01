//! The text that the Copilot runtime adds to a failed command's output when it guesses that the
//! sandbox blocked the command (#4915). It adds it to commands that failed for other reasons too,
//! so the reason is read from the command's own output instead. Only this module knows the text.

use std::net::IpAddr;
use std::sync::LazyLock;

use regex::Regex;

/// How the text starts. What follows differs between the runtime's releases.
pub(crate) const FIRST_WORDS: &str = "sandbox is active and blocked this command";
/// How it ends in the releases known. Without these words it goes on to a blank line.
const LAST_WORDS: &str = "say so once and stop.";

/// What the sandbox blocked, as a command's own output says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// The network, with the other machine's name or address if the output has it.
    Network(Option<String>),
    /// A socket on this computer.
    Socket,
    /// The file or folder at this path.
    Path(String),
}

/// A failed command's output that had the runtime's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recognized {
    /// The output without the text.
    pub output: String,
    /// What was blocked, by that output alone. None: nothing in it says that anything was.
    pub blocked: Option<Blocked>,
}

/// A command's `output` without the runtime's text, and what it says was blocked. None when the
/// command didn't fail or no line starts with the text: the output is then the command's own.
pub fn recognize(output: &str, failed: bool) -> Option<Recognized> {
    let output = failed.then(|| without_text(output)).flatten()?;
    let blocked = blocked(&output);
    Some(Recognized { output, blocked })
}

/// `output` without the text, each time it is there: from a line that starts with it to its last
/// words, or else to the end of its paragraph. None if it has none.
fn without_text(output: &str) -> Option<String> {
    let mut kept = String::with_capacity(output.len());
    let (mut found, mut inside, mut just_left) = (false, false, false);
    let mut after_blank = true;
    for line in output.split_inclusive('\n') {
        let said = line.trim();
        let blank = said.is_empty();
        // The tool's own last line, such as `<exited with exit code 1>`, may follow at once.
        let ending = said.starts_with('<') && said.ends_with('>');
        if line.starts_with(FIRST_WORDS) || (inside && !blank && !ending) {
            found = true;
            inside = !said.ends_with(LAST_WORDS);
            just_left = true;
            continue;
        }
        inside = false;
        if std::mem::take(&mut just_left) && blank && after_blank {
            continue;
        }
        after_blank = blank;
        kept.push_str(line);
    }
    found.then_some(kept)
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid regex")
}

/// An error that only a machine without the network, or without that name, gives.
static NO_NETWORK: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)could(?:n't| not) resolve (?:host|proxy)|unable to resolve host|",
        r"could not translate host name|temporary failure (?:in name resolution|resolving)|",
        r"name or service not known|nodename nor servname provided|no such host\b|",
        r"failed to lookup address information|getaddrinfo failed|\bUnknownHostException\b|",
        r"\b(?:ENOTFOUND|EAI_AGAIN|ENETUNREACH)\b|name could not be resolved|",
        r"server name or address could not be resolved|network is unreachable|",
        r"unreachable network|error:? 1100[1-4]\b",
    ))
});

/// A connection that failed for no reason given: a block only if it was to another machine.
static NOT_CONNECTED: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)\b(?:failed to|unable to|could(?:n't| not)|can(?:'t|not)) connect to\b")
});

/// Windows' error for a socket it forbids.
static FORBIDDEN_SOCKET: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)forbidden by its access permissions|\bWSAEACCES\b|",
        r"(?:error:?|errno|\bOs \{ code:|Exception \()\s*10013\b",
    ))
});

/// A denied call for a socket on Linux and macOS, with what it was for before the error.
static DENIED_SOCKET: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r#"(?i)(?:^|[^\w/\\.-])(?:connect(?:ing)?|listen(?:ing)?|bind(?:ing)?|socket)\b"#,
        r#"[^'"/\\]*\b(?:EPERM|EACCES|operation not permitted|permission denied)\b"#,
    ))
});

static BINDS: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)\b(?:bind|listen)(?:ing)?\b"));

/// Permission for a port below 1024, which Unix gives only to its administrator.
static PRIVILEGED_PORT: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)(?:EACCES|permission denied).*:(?:[1-9]\d{0,2}|10[01]\d|102[0-3])(?:\D|$)|",
        r":(?:[1-9]\d{0,2}|10[01]\d|102[0-3]):.*permission denied",
    ))
});

/// A call in a Python traceback that opens a socket: the error's own line doesn't say so.
static SOCKET_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\.(?:bind|connect|connect_ex|create_connection|create_server|listen)\(|\bsocket\.socket\(",
    )
});
static PYTHON_DENIED: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^PermissionError: \[Errno \d+\] [A-Z][a-z ]+$"));

const DENIED: &str =
    r"(?:permission denied|access is denied|operation not permitted|read-only file system)";

/// A denied path that the error names after it, or PowerShell in it.
static PATH_IN_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        concat!(
            r#"(?i)access to the path ['"](?P<net>[^'"]+)['"] is denied|"#,
            r#"start process ['"](?P<start>[^'"]+)['"].*access is denied|"#,
            r#"{denied}(?: \((?:os )?error \d+\))?[:,]?(?: at path| [a-z]+)? "#,
            r#"['"`‘“](?P<after>[^'"`’”]+)['"`’”]"#,
        ),
        denied = DENIED
    ))
});

/// An error right after what it is about.
static ERROR_AFTER: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"(?i)(?: for (?:writing|reading|appending))?:\s*{DENIED}"
    ))
});

/// An error on a line of its own, as the cause of one before it.
static ERROR_ALONE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"(?i)^\s*(?:\d+: |caused by: )?{DENIED}\.?(?P<os> \(os error \d+\))?\.?\s*$"
    ))
});

/// Where an absolute path may start.
static PATH_START: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?:^|[\s('"`‘“=])(?P<path>(?:[A-Za-z]:[\\/]|\\\\|/|~/))"#));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| regex(r#"['"`‘“](?P<path>[^'"`‘’“”]+)['"`’”]"#));

static FAILS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)fail|error|unable|could not|couldn't|cannot|can't"));
/// A line that says what was under way when the error on a later one came.
static UNDER_WAY: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)download|fetch|request|connect|resolv|\bGET\b"));
/// A line that only points to a page.
static POINTS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(?:see|visit|help|note|documentation|information)\b"));

/// A server's answer, which the sandbox has no part in.
static ANSWER: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)\bdenied for\b|\bserver\b|\bFATAL:|\bpublickey\b|\bremote:|",
        r"\bHTTP/\d|\b40[13] (?:Forbidden|Unauthorized)\b",
    ))
});
/// A denied path that is a server's, or that wants an administrator rather than the sandbox's
/// leave.
static NOT_OUR_PATH: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"://|\b(?:GET|POST|PUT|PATCH|DELETE|HEAD)\b|\b40[13]\b|",
        r"^\s*(?:\S*/)?(?:scp|sftp|rsync|ssh|chown|chgrp|chmod|sudo|mount|umount)\b",
    ))
});

/// A program or library on Windows, which nobody can replace while it runs.
static PROGRAM: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^(?:[a-z]:|\\\\).*\.(?:exe|dll|node|pdb)$"));
static REPLACES: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(?:remov|unlink|delet|renam|replac)"));
/// A path in Cargo's build folder, where each build replaces its programs.
static BUILT: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)[\\/]target[\\/]"));

/// A search's hit, a compared value, or a line of source, also as a compiler or a failed
/// assertion shows it: text the command printed, no error.
static PRINTED: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r#"^\S+?:\d+:(?:\S|\s{2})|^\s*(?:left: |right: |//)|^\s*"[^"]*",?\s*$|"#,
        r"^\s*\d+\s*\||^\s*assertion failed: |^[>E]?\s*assert\b",
    ))
});

static URL_HOST: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r#"(?i)\b[a-z][a-z0-9+.-]*://(?:[^\s/@'"`<>]*@)?"#,
        r#"(?P<host>\[[0-9a-f:.]+\]|[^\s/:'"`<>()\[\]?#,;]+)"#,
    ))
});
static NAMED_HOST: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)\b(?:host(?: ?name| address)?[:=]?|resolving|ENOTFOUND|EAI_AGAIN|ENETUNREACH|",
        r"EPERM|EACCES|lookup|could not be resolved:|UnknownHostException:|",
        r#"connect(?:ing)? to(?: host)?)\s*[('"`‘“]*"#,
        r"(?P<host>[a-z0-9](?:[a-z0-9._-]*[a-z0-9])?)",
    ))
});
static HOST_AND_PORT: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)(?:^|[\s('])(?P<host>\[[0-9a-f:.]+\]|[a-z0-9][a-z0-9.-]*):\d{1,5}(?:[^\d:]|:?\s|$)")
});
/// A source file before its line's number, which reads as a host before its port.
static SOURCE_FILE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\.(?:rs|py|js|ts|cjs|mjs|jsx|tsx|go|sh|ps1|java|cs|c|cpp|h|rb)$"));

/// How many lines before an error are read for what it is about.
const LINES_BEFORE: usize = 6;

/// What the sandbox blocked, by the errors in a failed command's own `output`. In doubt none: a
/// refused connection to this computer, a server's answer, or an error that names no path.
pub fn blocked(output: &str) -> Option<Blocked> {
    let text = crate::step_activity::without_codes(output);
    let lines = own_lines(&text);
    let mut found = (0..lines.len()).filter_map(|at| blocked_at(&lines, at));
    let first = found.next()?;
    if first == Blocked::Network(None) {
        let named = found.find(|next| matches!(next, Blocked::Network(Some(_))));
        return named.or(Some(first));
    }
    Some(first)
}

/// The lines of `text` that can be an error: none of a diff, nor others that only show text.
fn own_lines(text: &str) -> Vec<&str> {
    let lines = || text.split(['\n', '\r']).filter(|l| !l.trim().is_empty());
    let changed = |line: &str| line.starts_with(['+', '-']);
    let is_diff = lines().any(|l| l.starts_with("diff --git ") || l.starts_with("@@ -"))
        || (lines().any(changed)
            && lines().all(|l| changed(l) || l.starts_with(' ') || l.starts_with('<')));
    lines()
        .filter(|l| !changed(l) && !(is_diff && l.starts_with(' ')) && !PRINTED.is_match(l))
        .collect()
}

/// What the error on line `at` says was blocked.
fn blocked_at(lines: &[&str], at: usize) -> Option<Blocked> {
    let line = lines[at];
    let before = || {
        lines[at.saturating_sub(LINES_BEFORE)..at]
            .iter()
            .rev()
            .copied()
    };
    if let Some(path) = denied_path(line, before()) {
        return Some(Blocked::Path(path));
    }
    let host = || {
        host_in(line).or_else(|| {
            before()
                .filter(|l| (FAILS.is_match(l) || UNDER_WAY.is_match(l)) && !POINTS.is_match(l))
                .find_map(host_in)
        })
    };
    let forbidden = FORBIDDEN_SOCKET.is_match(line);
    if forbidden || (DENIED_SOCKET.is_match(line) && !ANSWER.is_match(line)) {
        if BINDS.is_match(line) {
            let privileged = !forbidden && PRIVILEGED_PORT.is_match(line);
            return (!privileged).then_some(Blocked::Socket);
        }
        return Some(match host().filter(|host| !is_here(host)) {
            Some(host) => Blocked::Network(Some(host)),
            None => Blocked::Socket,
        });
    }
    if PYTHON_DENIED.is_match(line) {
        let call = before().take(3).find(|l| SOCKET_CALL.is_match(l));
        return call.map(|_| Blocked::Socket);
    }
    if NO_NETWORK.is_match(line) {
        let host = host();
        let here = host.as_deref().is_some_and(is_here);
        return (!here).then_some(Blocked::Network(host));
    }
    let lower = line.to_ascii_lowercase();
    if NOT_CONNECTED.is_match(line)
        && !["refused", "timed out", "timeout"]
            .iter()
            .any(|w| lower.contains(w))
    {
        let host = host_in(line).filter(|host| !is_here(host));
        return host.map(|host| Blocked::Network(Some(host)));
    }
    None
}

/// The other end that `line` names: a URL's host, one that an error names, or one with a port.
fn host_in(line: &str) -> Option<String> {
    [&*URL_HOST, &*NAMED_HOST, &*HOST_AND_PORT]
        .into_iter()
        .flat_map(|hosts| hosts.captures_iter(line))
        .map(|found| {
            found["host"]
                .trim_matches(['[', ']', '.'])
                .to_ascii_lowercase()
        })
        .find(|host| is_host(host))
}

/// Whether `host` is an address or a name with a dot, rather than a word or a source file.
fn is_host(host: &str) -> bool {
    if host == "localhost" || host.parse::<IpAddr>().is_ok() {
        return true;
    }
    host.contains('.')
        && host.contains(|c: char| c.is_ascii_alphabetic())
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        && !SOURCE_FILE.is_match(host)
}

/// Whether `host` is this computer.
fn is_here(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// The path that the error on `line` says was denied, which a line `before` it (the nearest
/// first) names when `line` is only its cause.
fn denied_path<'a>(line: &str, before: impl Iterator<Item = &'a str>) -> Option<String> {
    let ours = |line: &str, path: String| {
        // What the path itself says is no sign of a server: it can be `~/.ssh/config`.
        let rest = line.replace(&path, "");
        let may_run =
            PROGRAM.is_match(&path) && (REPLACES.is_match(&rest) || BUILT.is_match(&path));
        (!may_run && !ANSWER.is_match(&rest) && !NOT_OUR_PATH.is_match(&rest)).then_some(path)
    };
    if let Some(found) = PATH_IN_ERROR.captures(line) {
        let path = ["net", "start", "after"]
            .iter()
            .find_map(|name| found.name(name))?;
        if starts_a_path(path.as_str()) {
            return ours(line, path.as_str().to_owned()).map(unescaped);
        }
    }
    if let Some(error) = ERROR_AFTER.find(line)
        && let Some(path) = last_path(&line[..error.start()])
    {
        return ours(line, path);
    }
    let os = ERROR_ALONE.captures(line)?.name("os").is_some();
    let mut caused = os
        || line
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("caused by");
    for line in before {
        if line.trim().eq_ignore_ascii_case("caused by:") {
            caused = true;
        } else if FAILS.is_match(line)
            && let Some(path) = only_path(line)
        {
            return caused.then(|| ours(line, path)).flatten();
        }
    }
    None
}

fn starts_a_path(text: &str) -> bool {
    PATH_START
        .captures(text)
        .and_then(|found| found.name("path"))
        .is_some_and(|path| path.start() == 0)
}

/// A Windows path whose backslashes Python or Node doubled, as it is.
fn unescaped(path: String) -> String {
    if path.as_bytes().get(1) == Some(&b':') {
        path.replace(r"\\", r"\")
    } else {
        path
    }
}

/// The absolute path that `text` ends with, quoted or not.
fn last_path(text: &str) -> Option<String> {
    let text = text.trim_end().trim_end_matches(')');
    let quoted = QUOTED.captures_iter(text).last();
    if let Some(quoted) = quoted.filter(|q| q.get(0).is_some_and(|q| q.end() == text.len())) {
        let path = quoted["path"].to_owned();
        return starts_a_path(&path).then(|| unescaped(path));
    }
    let part = text.rsplit(": ").next()?;
    let start = PATH_START.captures(part)?.name("path")?.start();
    let path = &part[start..];
    // Of two paths, the error doesn't say which.
    let others = PATH_START.captures_iter(path).count() > 1;
    (!others).then(|| path.to_owned())
}

/// The one absolute path that `line` names, in quotes or at its end.
fn only_path(line: &str) -> Option<String> {
    let mut quoted = QUOTED
        .captures_iter(line)
        .map(|found| found["path"].to_owned())
        .filter(|path| starts_a_path(path));
    match (quoted.next(), quoted.next()) {
        (Some(path), None) => Some(unescaped(path)),
        (None, _) => last_path(line),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::policy::sandbox_notice_note;

    const TEXT: &str = "sandbox is active and blocked this command. Do not attempt workarounds \
                        (alternative paths, retries, fallback tools). If this command needs \
                        broader access, ask the user to update their sandbox policy \
                        (~/.copilot/settings.json) say so once and stop.";
    const ENDED: &str = "<exited with exit code 1>";

    /// What is recognized in a failed command's output, which printed `own`. All it printed and
    /// its exit code are kept, wherever the runtime's text is.
    fn recognized(own: &str) -> Option<Blocked> {
        let kept = format!("{own}\n{ENDED}");
        for (said, kept) in [
            (format!("{own}\n{TEXT}\n{ENDED}"), kept.clone()),
            (
                format!("{own}\n\n{TEXT}\n\n{ENDED}"),
                format!("{own}\n\n{ENDED}"),
            ),
            (format!("{TEXT}\n\n{own}\n{ENDED}"), kept.clone()),
            (format!("{TEXT}\n{own}\n{ENDED}"), kept.clone()),
            (format!("{kept}\n{TEXT}"), format!("{kept}\n")),
        ] {
            let found = recognize(&said, true).expect("the text is found");
            assert_eq!(found.output, kept);
            assert_eq!(found.blocked, blocked(own), "{own}");
        }
        blocked(own)
    }

    fn network(host: &str) -> Option<Blocked> {
        Some(Blocked::Network(Some(host.to_owned())))
    }

    fn path(path: &str) -> Option<Blocked> {
        Some(Blocked::Path(path.to_owned()))
    }

    #[test]
    fn a_build_script_that_downloads_has_no_network_and_its_model_is_told_to_read_that_error() {
        let own = "error: failed to run custom build command for `copilot-sdk v1.0.0`\n\n\
                   Caused by:\n  process didn't exit successfully: `build-script-build` (exit \
                   code: 101)\n  --- stderr\n\n  thread 'main' panicked at build.rs:45:10:\n  \
                   Failed to download https://registry.npmjs.org/@github/copilot: An attempt was \
                   made to access a socket in a way forbidden by its access permissions. \
                   (os error 10013)";
        assert_eq!(recognized(own), network("registry.npmjs.org"));
        let note = sandbox_notice_note(false);
        assert!(
            note.contains("read the command's own error first"),
            "{note}"
        );
        assert!(note.contains("Without a network, socket or access denied error"));
    }

    #[test]
    fn a_test_that_opens_a_socket_here_was_blocked_and_its_model_is_told_of_run_check() {
        let own = "running 1 test\ntest serves ... FAILED\n\nthread 'serves' panicked at \
                   tests/ui.rs:10:5:\ncalled `Result::unwrap()` on an `Err` value: Os { code: \
                   10013, kind: PermissionDenied, message: \"An attempt was made to access a \
                   socket in a way forbidden by its access permissions.\" }";
        assert_eq!(recognized(own), Some(Blocked::Socket));
        let run = "A test that needs a socket runs with `run_check`.";
        assert!(sandbox_notice_note(true).contains(run));
        assert!(!sandbox_notice_note(false).contains("run_check"));
    }

    /// The change it shows may itself have the words of an error.
    #[test]
    fn a_git_diff_was_not_blocked_and_its_model_is_told_to_go_on() {
        let change = " fn answers() {\n-    \"curl: (6) Could not resolve host: old.example.com\"\n\
                      +    \"cat: /etc/shadow: Permission denied\"\n     // Could not resolve host: \
                      a.example.com";
        let header = "diff --git a/src/x.rs b/src/x.rs\n@@ -1,4 +1,4 @@\n";
        assert_eq!(recognized(&format!("{header}{change}")), None);
        assert_eq!(recognized(change), None, "a part of it, without its header");
        let note = sandbox_notice_note(true);
        assert!(note.contains("commands that failed for other reasons too"));
        assert!(note.contains("the sandbox wasn't it"), "{note}");
    }

    #[test]
    fn a_failed_test_that_says_no_more_was_not_blocked_and_its_model_is_told_to_go_on() {
        let own = "test adds ... FAILED\n\nthread 'adds' panicked at src/sum.rs:9:5:\nassertion \
                   `left == right` failed\n  left: 3\n right: 4\n\ntest result: FAILED. 0 passed; \
                   1 failed";
        assert_eq!(recognized(own), None);
        let note = sandbox_notice_note(true);
        assert!(note.contains("go on as with any failed command"), "{note}");
    }

    #[test]
    fn a_blocked_host_is_named_as_windows_linux_and_macos_say_it() {
        for (own, host) in [
            (
                "curl: (6) Could not resolve host: example.com",
                "example.com",
            ),
            (
                "fatal: unable to access 'https://me:secret@github.com/o/r/': Could not resolve \
                 host: github.com",
                "github.com",
            ),
            (
                "warning: spurious network error (3 tries remaining): [6] Couldn't resolve host \
                 name (Could not resolve host: index.crates.io)",
                "index.crates.io",
            ),
            (
                "npm error code ENOTFOUND\nnpm error network request to \
                 https://registry.npmjs.org/x failed, reason: getaddrinfo ENOTFOUND \
                 registry.npmjs.org",
                "registry.npmjs.org",
            ),
            ("Error: connect EACCES 104.16.3.35:443", "104.16.3.35"),
            ("Error: getaddrinfo EAI_AGAIN nodejs.org", "nodejs.org"),
            (
                "dial tcp: lookup api.github.com on 127.0.0.53:53: no such host",
                "api.github.com",
            ),
            (
                "ssh: connect to host github.com port 22: Operation not permitted",
                "github.com",
            ),
            (
                "ssh: Could not resolve hostname github.com: nodename nor servname provided, or \
                 not known",
                "github.com",
            ),
            (
                "HTTPSConnectionPool(host='pypi.org', port=443): Max retries exceeded (Caused by \
                 NewConnectionError: [Errno -3] Temporary failure in name resolution)",
                "pypi.org",
            ),
            (
                "Invoke-WebRequest: No such host is known. (example.com:443)",
                "example.com",
            ),
            (
                "curl: (7) Failed to connect to example.com port 443 after 2 ms: Could not \
                 connect to server",
                "example.com",
            ),
            (
                "\u{1b}[31merror\u{1b}[0m: could not download \
                 https://static.rust-lang.org/x\n\nCaused by:\n  0: error trying to connect\n  \
                 1: No such host is known. (os error 11001)",
                "static.rust-lang.org",
            ),
        ] {
            assert_eq!(recognized(own), network(host), "{own}");
        }
        let unnamed = "connect: Network is unreachable";
        assert_eq!(recognized(unnamed), Some(Blocked::Network(None)));
    }

    #[test]
    fn a_blocked_path_is_named_as_windows_linux_and_macos_say_it() {
        for (own, denied) in [
            (
                "Set-Content: Access to the path 'C:\\Program Files\\x.txt' is denied.",
                "C:\\Program Files\\x.txt",
            ),
            (
                "PermissionError: [WinError 5] Access is denied: 'C:\\\\Users\\\\me\\\\x'",
                "C:\\Users\\me\\x",
            ),
            (
                "Error: EPERM: operation not permitted, open 'C:\\x\\y.json'",
                "C:\\x\\y.json",
            ),
            (
                "Copy-Item: Access to the path 'C:\\Program Files\\x\\x.dll' is denied.",
                "C:\\Program Files\\x\\x.dll",
            ),
            (
                "error: failed to open: /home/me/.cargo/.package-cache\n\nCaused by:\n  \
                 Permission denied (os error 13)",
                "/home/me/.cargo/.package-cache",
            ),
            (
                "error: failed to write `C:\\cache\\x`\n\nCaused by:\n  Access is denied. \
                 (os error 5)",
                "C:\\cache\\x",
            ),
            ("bash: line 1: /etc/x: Permission denied", "/etc/x"),
            (
                "touch: cannot touch '/usr/x': Read-only file system",
                "/usr/x",
            ),
            (
                "cat: /home/me/.ssh/config: Permission denied",
                "/home/me/.ssh/config",
            ),
            (
                "mkdir: /usr/local/x: Operation not permitted",
                "/usr/local/x",
            ),
            ("open /etc/x: permission denied", "/etc/x"),
            (
                "PermissionError: [Errno 13] Permission denied: '/etc/x'",
                "/etc/x",
            ),
        ] {
            assert_eq!(recognized(own), path(denied), "{own}");
        }
    }

    #[test]
    fn a_blocked_socket_here_is_told_as_windows_linux_and_macos_say_it() {
        for own in [
            "Error: listen EPERM: operation not permitted 127.0.0.1:3000",
            "Error: connect EPERM 127.0.0.1:80 - Local (undefined:undefined)",
            "listen tcp 127.0.0.1:0: bind: operation not permitted",
            "failed to bind 127.0.0.1:0: Operation not permitted (os error 1)",
            "OSError: [WinError 10013] An attempt was made to access a socket in a way forbidden \
             by its access permissions",
            "    self.socket.bind(self.server_address)\nPermissionError: [Errno 1] Operation not \
             permitted",
        ] {
            assert_eq!(recognized(own), Some(Blocked::Socket), "{own}");
        }
    }

    #[test]
    fn a_refusal_a_servers_answer_or_an_error_in_doubt_is_no_block() {
        for own in [
            "curl: (7) Failed to connect to localhost port 3000: Connection refused",
            "curl: (7) Failed to connect to 127.0.0.1 port 3000: Could not connect to server",
            "Error: connect ECONNREFUSED 127.0.0.1:3000",
            "No connection could be made because the target machine actively refused it. \
             (os error 10061)",
            "git@github.com: Permission denied (publickey).",
            "remote: Permission denied to octo.",
            "fatal: unable to access 'https://github.com/o/r/': The requested URL returned \
             error: 403",
            "GET /api/items: permission denied",
            "scp: /etc/x: Permission denied",
            "{\"error\": \"Access is denied\", \"path\": \"/api/items\"}",
            "connection to server failed: FATAL: permission denied for database \"x\"",
            "Error: listen EACCES: permission denied 0.0.0.0:80",
            "chown: /srv/x: Operation not permitted",
            "bash: ./run.sh: Permission denied",
            "Access is denied.",
            "src/x.rs:12:    Could not resolve host: example.com",
            "  left: \"Could not resolve host: example.com\"",
            "assertion failed: said.contains(\"Could not resolve host: example.com\")",
            "error[E0425]: cannot find value `x` in this scope\n --> src/x.rs:12:5\n   |\n12 |     \
             x(\"Could not resolve host: example.com\");",
            "error: failed to remove file `C:\\w\\target\\debug\\x.exe`\n\nCaused by:\n  Access \
             is denied. (os error 5)",
            "Error: EPERM: operation not permitted, unlink 'C:\\w\\node_modules\\x\\x.node'",
            "Copy-Item: Access to the path 'C:\\w\\target\\debug\\x.exe' is denied.",
        ] {
            assert_eq!(recognized(own), None, "{own}");
        }
    }

    #[test]
    fn the_text_is_found_by_its_first_words_whatever_follows_them() {
        for rest in [
            "",
            ": ask your admin.",
            " (policy 7).\nSee https://example.com/docs or 'C:\\x': Access is denied.",
        ] {
            for end in ["\n", "\r\n"] {
                let said = format!("no luck\n{FIRST_WORDS}{rest}\n{ENDED}").replace('\n', end);
                let found = recognize(&said, true).unwrap();
                assert_eq!(found.output, format!("no luck{end}{ENDED}"));
                assert_eq!(found.blocked, None, "the runtime's text is no reason");
            }
        }
    }

    #[test]
    fn a_command_that_succeeded_or_only_prints_the_words_in_a_line_is_left_as_it_is() {
        let said = format!("no luck\n{TEXT}\n{ENDED}");
        assert_eq!(recognize(&said, false), None);
        for line in [
            format!("+{TEXT}"),
            format!("> {TEXT}"),
            format!("x.rs:3:const T: &str = \"{TEXT}"),
        ] {
            assert_eq!(recognize(&format!("{line}\n{ENDED}"), true), None, "{line}");
        }
    }
}
