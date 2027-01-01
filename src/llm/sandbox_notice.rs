//! The text that the Copilot runtime adds to a failed command's output when it guesses that the
//! sandbox blocked the command (#4915). It adds it to commands that failed for other reasons too,
//! so the reason is read from the command's own output instead. Only this module knows the text.

use std::net::IpAddr;
use std::sync::LazyLock;

use regex::{Captures, Regex};

/// How the text starts. What follows differs between the runtime's releases.
pub(crate) const FIRST_WORDS: &str = "sandbox is active and blocked this command";
/// How it ends in the releases known. Without these words only its first line is sure to be its.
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
/// `exit_code` is the command's, if it is known.
pub fn recognize(output: &str, failed: bool, exit_code: Option<i64>) -> Option<Recognized> {
    let output = failed.then(|| without_text(output)).flatten()?;
    let blocked = blocked(&output, exit_code);
    Some(Recognized { output, blocked })
}

/// `output` without the text, each time it is there. None if it has none.
fn without_text(output: &str) -> Option<String> {
    let blank = |line: &str| line.trim().is_empty();
    let lines: Vec<&str> = output.split_inclusive('\n').collect();
    let mut kept = String::with_capacity(output.len());
    let (mut at, mut found, mut after_blank) = (0, false, true);
    while let Some(line) = lines.get(at) {
        if line.starts_with(FIRST_WORDS) {
            found = true;
            at += text_lines(&lines[at..]);
            if after_blank && lines.get(at).is_some_and(|line| blank(line)) {
                at += 1;
            }
            continue;
        }
        after_blank = blank(line);
        kept.push_str(line);
        at += 1;
    }
    found.then_some(kept)
}

/// How many of `lines`, the first of which starts with the text, are the text: those to its last
/// words, if its paragraph has them. Else only the first, as the next can be the command's own.
fn text_lines(lines: &[&str]) -> usize {
    let ends = |line: &str| line.trim().ends_with(LAST_WORDS);
    if ends(lines[0]) {
        return 1;
    }
    lines[1..]
        .iter()
        .take_while(|line| !line.trim().is_empty() && !line.starts_with(FIRST_WORDS))
        .position(|line| ends(line))
        .map_or(1, |last| last + 2)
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

static URL: LazyLock<Regex> = LazyLock::new(|| regex(r#"(?i)\b[a-z][a-z0-9+.-]*://[^\s'"`<>]*"#));

/// A port below 1024.
const LOW_PORT: &str = r"(?:[1-9]\d{0,2}|10[01]\d|102[0-3])";

/// Permission for a port below 1024, which Unix gives only to its administrator. A part of an IPv6
/// address is no port: more of the address follows it, or it is right after a `::`.
static PRIVILEGED_PORT: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        concat!(
            r"(?i)(?:EACCES|permission denied).*{port}(?:[^\w:.%\]]|[:.](?:[^\w:]|$)|$)|",
            r"{port}:(?:[^\w:]|$).*permission denied",
        ),
        port = format_args!("(?:^|[^:]|::):{LOW_PORT}")
    ))
});

/// A call in a Python traceback that opens a socket: the error's own line doesn't say so.
static SOCKET_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\.(?:bind|connect|connect_ex|create_connection|create_server|listen)\(|\bsocket\.socket\(",
    )
});
/// One that connects, with the other end if the call itself has it.
static CONNECT_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"\.(?:connect|connect_ex|create_connection)\(",
        r#"(?:\(?['"](?P<host>[^'"]*)['"])?"#,
    ))
});
/// One that listens on a port below 1024.
static LOW_PORT_CALL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"\.(?:bind|create_server)\(\s*\([^,()]*,\s*{LOW_PORT}\s*[,)]"
    ))
});
/// Python's errors, which pytest shows after an `E`.
static PYTHON_DENIED: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^(?:E\s+)?PermissionError: \[Errno \d+\] [A-Z][a-z ]+$"));
static PYTHON_NO_NETWORK: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^(?:E\s+)?(?:socket\.gaierror|OSError): \[Errno "));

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

/// Where a path may start: an absolute one, or one from `.` or `..`.
static PATH_START: LazyLock<Regex> = LazyLock::new(|| {
    regex(r#"(?:^|[\s('"`‘“=])(?P<path>(?:[A-Za-z]:[\\/]|\\\\|/|~/|\.{1,2}[\\/]))"#)
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| regex(r#"['"`‘“](?P<path>[^'"`‘’“”]+)['"`’”]"#));

static FAILS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)fail|error|unable|could not|couldn't|cannot|can't"));
/// A line that says what was under way when the error on a later one came.
static UNDER_WAY: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)download|fetch|request|connect|resolv|\bGET\b"));
/// A line that only points to a page.
static POINTS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(?:see|visit|help|note|documentation|information)\b"));

/// A server's answer, which the sandbox has no part in. The word `server` alone is no sign of one:
/// the command may have been starting its own.
static ANSWER: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)\bdenied for\b|\b(?:error from|connection to) server\b|",
        r"\bpublickey\b|\bremote:|",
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
    LazyLock::new(|| regex(r"(?i)^(?:[a-z]:|\\\\|\.{1,2}[\\/]).*\.(?:exe|dll|node|pdb)$"));
static REPLACES: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(?:remov|unlink|delet|renam|replac)"));
/// A path in Cargo's build folder, where each build replaces its programs.
static BUILT: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)[\\/]target[\\/]"));

/// The time that a log puts before a line, which reads as a search's hit.
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"^[\[(]?(?:\d{4}[-/]\d{2}[-/]\d{2}[T ])?\d{1,2}:\d{2}:\d{2}(?:[.,]\d+)?",
        r"(?:Z|[+-]\d{2}:?\d{2})?[\])]?:?\s",
    ))
});
/// A search's hit, a compared value, or a line of source, also as a compiler or a failed
/// assertion shows it, or what git passes on from a server: text the command printed, no error
/// of its own.
static PRINTED: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r#"^\S+?:\d+:(?:\S|\s{2})|^\s*(?:left: |right: |//)|^\s*"[^"]*",?\s*$|"#,
        r"^\s*\d+\s*\||^\s*assertion failed: |^[>E]?\s*assert\b|",
        r"^(?:fatal: )?remote(?: error)?:",
    ))
});

/// The start of a git diff's hunk, with how many lines it has of the old and the new file.
static HUNK: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^@@ -\d+(?:,(?P<old>\d+))? \+\d+(?:,(?P<new>\d+))? @@"));
/// The start of a commit as git shows it, and the fields between that and its message.
static COMMIT: LazyLock<Regex> = LazyLock::new(|| regex(r"^commit [0-9a-f]{7,64}\b"));
static COMMIT_FIELD: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^(?:Author|AuthorDate|Commit|CommitDate|Date|Merge|Notes):"));

/// Where a Python traceback says which line of source it shows next, further in.
static FRAME: LazyLock<Regex> = LazyLock::new(|| regex(r#"^[\s|]*File "[^"]+", line \d+"#));

/// A shell's error for a file it may not run or write to: it says the same for both.
static SHELL_DENIED: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)^\s*(?:(?:\S*/)?(?:ba|da|k|z)?sh(?:: (?:line )?\d+)?|\S+: line \d+): ",
        r"(?P<path>.+): permission denied\s*$",
    ))
});
static SCRIPT: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)\.(?:sh|bash|zsh|ksh|py|pl|rb)$"));
/// What a shell exits with when it found a command but couldn't run it.
const CANNOT_RUN: i64 = 126;

static URL_HOST: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r#"(?i)\b(?P<scheme>[a-z][a-z0-9+.-]*)://(?:[^\s/@'"`<>]*@)?"#,
        r#"(?P<host>\[[0-9a-f:.]+\]|[^\s/:'"`<>()\[\]?#,;]+)"#,
    ))
});
/// Errors that have a host at a known place, where any valid name is one: also one without a dot,
/// or that ends as a source file does.
static SAID_HOST: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        (
            r"resolve (?:host|hostname|proxy):\s+|resolve hostname\s+|UnknownHostException:\s+",
            r"(?:\s*[;,()]|:\s|[.:]?\s*$)",
        ),
        (
            r"getaddrinfo (?:ENOTFOUND|EAI_AGAIN)\s+|\bdial (?:tcp|udp)[46]?: lookup\s+",
            r#"(?::\d{1,5})?[:,.)'"]*(?:\s|$)"#,
        ),
        (
            r"\bconnect (?:EPERM|EACCES|ENETUNREACH)\s+",
            r":\d{1,5}(?:[^\d:]|:?\s|$)",
        ),
        (
            concat!(
                r"(?:resolve host(?: address)?|translate host name|could not be resolved:|",
                r#"\bhost=)\s*['"`‘“]"#,
            ),
            r#"['"`’”]"#,
        ),
        (r"\bconnect(?:ing)? to (?:host )?", r" port \d"),
        (r"no such host is known\.? \(", r":\d"),
    ]
    .iter()
    .map(|(before, after)| {
        regex(&format!(
            r"(?i)(?:{before})(?P<host>[a-z0-9](?:[a-z0-9._-]*[a-z0-9])?){after}"
        ))
    })
    .collect()
});
static NAMED_HOST: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)\b(?:host(?: ?name| address)?[:=]?|resolving|ENOTFOUND|EAI_AGAIN|ENETUNREACH|",
        r"EPERM|EACCES|lookup|could not be resolved:|UnknownHostException:|",
        r#"connect(?:ing)? to(?: host)?)\s*[('"`‘“]*"#,
        r"(?P<host>[a-z0-9](?:[a-z0-9._-]*[a-z0-9])?)",
    ))
});
/// An IPv6 address needs no brackets here: what follows its last colon is then the port.
static HOST_AND_PORT: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)(?:^|[\s('])(?P<host>\[[0-9a-f:.]+\]|[0-9a-f:.]*::[0-9a-f:.]*|",
        r"(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}|[a-z0-9][a-z0-9.-]*)",
        r"(?::\d{1,5}(?:[^\d:]|:?\s|$)| port \d)",
    ))
});
/// A source file before its line's number, which reads as a host before its port.
static SOURCE_FILE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\.(?:rs|py|js|ts|cjs|mjs|jsx|tsx|go|sh|ps1|java|cs|c|cpp|h|rb)$"));

/// How many lines before an error are read for what it is about.
const LINES_BEFORE: usize = 6;

/// What the sandbox blocked, by the errors in a failed command's own `output`. In doubt none: a
/// refused connection to this computer, a server's answer, an error that names no path, or a
/// file that may only lack the permission to run.
pub fn blocked(output: &str, exit_code: Option<i64>) -> Option<Blocked> {
    let text = crate::step_activity::without_codes(output);
    let lines = own_lines(&text);
    let source = traceback_source(&lines);
    let mut found = (0..lines.len())
        .filter(|&at| !source[at] && !may_not_run(lines[at], exit_code))
        .filter_map(|at| blocked_at(&lines, at));
    let first = found.next()?;
    if first == Blocked::Network(None) {
        let named = found.find(|next| matches!(next, Blocked::Network(Some(_))));
        return named.or(Some(first));
    }
    Some(first)
}

/// The lines of `text` that can be an error, or say what one is about: none of a diff or a
/// commit's message, nor others that only show text. The time before one is left out.
fn own_lines(text: &str) -> Vec<&str> {
    let changed = |line: &str| line.starts_with(['+', '-']);
    let lines: Vec<&str> = text
        .split(['\n', '\r'])
        .filter(|line| !line.is_empty())
        .collect();
    let header = lines
        .iter()
        .position(|l| l.starts_with("diff --git ") || l.starts_with("@@ -"));
    // The output may start inside a hunk, whose header was cut off.
    let start = &lines[..header.unwrap_or(lines.len())];
    let cut = (header.is_some() || start.iter().any(|l| changed(l)))
        && start
            .iter()
            .all(|l| changed(l) || l.starts_with([' ', '<']) || l.trim().is_empty());
    let (mut old, mut new, mut message) = (0_usize, 0_usize, false);
    let mut own = Vec::new();
    for (at, &line) in lines.iter().enumerate() {
        if let Some(hunk) = HUNK.captures(line) {
            let count = |name: &str| {
                hunk.name(name)
                    .map_or(1, |count| count.as_str().parse().unwrap_or(usize::MAX))
            };
            (old, new, message) = (count("old"), count("new"), false);
            continue;
        }
        if line.starts_with(' ') {
            let in_hunk = old > 0 || new > 0;
            old = old.saturating_sub(1);
            new = new.saturating_sub(1);
            if in_hunk || message || (cut && at < start.len()) {
                continue;
            }
        } else if line.starts_with('-') {
            old = old.saturating_sub(1);
            continue;
        } else if line.starts_with('+') {
            new = new.saturating_sub(1);
            continue;
        } else if !line.starts_with('\\') {
            // Any other line ends a hunk, which may have been cut short.
            (old, new) = (0, 0);
            message = COMMIT.is_match(line) || (message && COMMIT_FIELD.is_match(line));
        }
        let said = TIME.find(line).map_or(line, |time| &line[time.end()..]);
        if !said.trim().is_empty() && !PRINTED.is_match(said) {
            own.push(said);
        }
    }
    own
}

/// Which of `lines` a Python traceback shows of the source: they can have the words of an error
/// that never came.
fn traceback_source(lines: &[&str]) -> Vec<bool> {
    let mut frame = None;
    lines
        .iter()
        .map(|line| {
            let text = line.trim_start_matches(|c: char| c.is_whitespace() || c == '|');
            let indent = line.len() - text.len();
            if FRAME.is_match(line) {
                frame = Some(indent);
            } else if frame.is_some_and(|frame| indent <= frame) {
                frame = None;
            }
            frame.is_some()
        })
        .collect()
}

/// Whether `line` is a shell's error for a file that it may only lack the permission to run: by
/// the command's `exit_code`, or as the file is a script.
fn may_not_run(line: &str, exit_code: Option<i64>) -> bool {
    SHELL_DENIED
        .captures(line)
        .is_some_and(|denied| exit_code == Some(CANNOT_RUN) || SCRIPT.is_match(&denied["path"]))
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
    let connecting = |host: Option<String>| match host.filter(|host| !is_here(host)) {
        Some(host) => Blocked::Network(Some(host)),
        None => Blocked::Socket,
    };
    let forbidden = FORBIDDEN_SOCKET.is_match(line);
    if forbidden || (DENIED_SOCKET.is_match(line) && !ANSWER.is_match(line)) {
        if BINDS.is_match(&URL.replace_all(line, "")) {
            let privileged = !forbidden && PRIVILEGED_PORT.is_match(line);
            return (!privileged).then_some(Blocked::Socket);
        }
        return Some(connecting(host()));
    }
    if PYTHON_DENIED.is_match(line) {
        let call = before().take(3).find(|l| SOCKET_CALL.is_match(l))?;
        let Some(connect) = CONNECT_CALL.captures(call) else {
            let privileged = line.ends_with("Permission denied") && LOW_PORT_CALL.is_match(call);
            return (!privileged).then_some(Blocked::Socket);
        };
        return Some(connecting(match connect.name("host") {
            // What the call itself says, which can be a socket's path, goes before the lines above.
            Some(_) => called_host(call),
            None => host(),
        }));
    }
    if NO_NETWORK.is_match(line) {
        let called = PYTHON_NO_NETWORK
            .is_match(line)
            .then(|| before().find_map(called_host));
        let host = called.flatten().or_else(host);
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

/// The other end that a `call` in a Python traceback connects to, if the call itself has it.
fn called_host(call: &str) -> Option<String> {
    let named = CONNECT_CALL.captures(call)?.name("host")?;
    host_in(call).or_else(|| {
        let named = named.as_str().to_ascii_lowercase();
        is_host(&named, true).then_some(named)
    })
}

/// The other end that `line` names: one that an error names, which can be a proxy, before a URL's
/// host, or else one with a port.
fn host_in(line: &str) -> Option<String> {
    let host = |found: &Captures| {
        found["host"]
            .trim_matches(['[', ']', '.'])
            .to_ascii_lowercase()
    };
    let urls = URL_HOST
        .captures_iter(line)
        .map(|found| (host(&found), !found["scheme"].eq_ignore_ascii_case("file")));
    let said = SAID_HOST
        .iter()
        .flat_map(|hosts| hosts.captures_iter(line))
        .map(|found| (host(&found), true));
    let others = [&*NAMED_HOST, &*HOST_AND_PORT]
        .into_iter()
        .flat_map(|hosts| hosts.captures_iter(line))
        .map(|found| (host(&found), false));
    said.chain(urls)
        .chain(others)
        .find(|(host, said)| is_host(host, *said))
        .map(|(host, _)| host)
}

/// Whether `host` is an address or a name. Unless the line `said` that it is a host, a name
/// needs a dot, and not the end of a source file: it can be any word.
fn is_host(host: &str, said: bool) -> bool {
    if host == "localhost" || host.parse::<IpAddr>().is_ok() {
        return true;
    }
    host.contains(|c: char| c.is_ascii_alphabetic())
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        && (said || (host.contains('.') && !SOURCE_FILE.is_match(host)))
}

/// Whether `host` is this computer.
fn is_here(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<IpAddr>()
            .map(|ip| ip.to_canonical())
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
    let relative = path.starts_with(r".\") || path.starts_with(r"..\");
    if relative || path.as_bytes().get(1) == Some(&b':') {
        path.replace(r"\\", r"\")
    } else {
        path
    }
}

/// The path that `text` ends with, quoted or not.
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

/// The one path that `line` names, in quotes or at its end.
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
            let found = recognize(&said, true, None).expect("the text is found");
            assert_eq!(found.output, kept);
            assert_eq!(found.blocked, blocked(own, None), "{own}");
        }
        blocked(own, None)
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
    fn an_ipv6_address_without_brackets_is_named_without_its_port() {
        for (own, host) in [
            ("Error: connect EPERM 2001:db8::1:443", "2001:db8::1"),
            (
                "Error: connect EACCES fe80::a:1:443 - Local (:::0)",
                "fe80::a:1",
            ),
            (
                "Error: connect EPERM 2001:db8:0:0:0:0:0:1:443",
                "2001:db8:0:0:0:0:0:1",
            ),
            (
                "ssh: connect to host fe80::a:1 port 22: Operation not permitted",
                "fe80::a:1",
            ),
            ("Error: connect EPERM [2001:db8::1]:443", "2001:db8::1"),
        ] {
            assert_eq!(recognized(own), network(host), "{own}");
        }
        for here in ["::1", "::ffff:127.0.0.1"] {
            let own = format!("Error: connect EPERM {here}:443 - Local (:::0)");
            assert_eq!(recognized(&own), Some(Blocked::Socket), "{own}");
        }
    }

    #[test]
    fn a_host_that_an_error_names_needs_no_dot_and_may_end_as_a_source_file_does() {
        for host in ["artifact-proxy", "example.rs", "example.sh", "example.py"] {
            for own in [
                format!("curl: (6) Could not resolve host: {host}"),
                format!("curl: (5) Could not resolve proxy: {host}"),
                format!("ssh: Could not resolve hostname {host}: Name or service not known"),
                format!("Error: getaddrinfo ENOTFOUND {host}"),
                format!("dial tcp: lookup {host} on 127.0.0.53:53: no such host"),
                format!("java.net.UnknownHostException: {host}: Name or service not known"),
                format!("wget: unable to resolve host address ‘{host}’"),
                format!("The remote name could not be resolved: '{host}'"),
                format!("No such host is known. ({host}:443)"),
                format!("Error: connect EPERM {host}:443"),
                format!("ssh: connect to host {host} port 22: Operation not permitted"),
                format!("curl: (7) Failed to connect to {host} port 443 after 2 ms: No route"),
                format!("Failed to download https://{host}/x: (os error 10013)"),
            ] {
                assert_eq!(recognized(&own), network(host), "{own}");
            }
        }
        for (own, blocked) in [
            (
                "Failed to connect to bus: Operation not permitted",
                Blocked::Socket,
            ),
            (
                "java.net.UnknownHostException: No address associated with hostname",
                Blocked::Network(None),
            ),
            (
                "    at lookup (resolve.js:62:5)\nerror at x.rs:12: connect\nfailed to lookup \
                 address information",
                Blocked::Network(None),
            ),
            (
                "error: failed to fetch file://C:/x\nconnect: Network is unreachable",
                Blocked::Network(None),
            ),
        ] {
            assert_eq!(recognized(own), Some(blocked), "{own}");
        }
    }

    #[test]
    fn an_error_after_a_diff_is_read_and_none_in_the_diff_or_a_commits_message_is() {
        let diff = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n Could not resolve \
                    host: a.example.com\n-old\n+new\n cat: /etc/x: Permission denied";
        let build = "error: failed to run custom build command for `x v1.0.0`\n\nCaused by:\n  \
                     process didn't exit successfully\n  Failed to download \
                     https://registry.npmjs.org/x: (os error 10013)";
        let commit = "commit 0123456789abcdef\nAuthor: A <a@example.com>\nDate:   today\n\n    \
                      Could not resolve host: b.example.com\n";
        assert_eq!(recognized(diff), None);
        assert_eq!(recognized(&format!("{commit}\n{diff}")), None);
        let cut_short = diff.rsplit_once('\n').unwrap().0;
        let without_start = diff.split_once("@@\n").unwrap().1;
        for shown in [
            diff.to_owned(),
            format!("{commit}\n{diff}"),
            cut_short.to_owned(),
            format!("{without_start}\n{diff}"),
        ] {
            let own = format!("{shown}\n{build}");
            assert_eq!(recognized(&own), network("registry.npmjs.org"), "{own}");
        }
        let at_once = format!("{diff}\n  curl: (6) Could not resolve host: example.com");
        assert_eq!(recognized(&at_once), network("example.com"));
    }

    #[test]
    fn the_source_that_a_python_traceback_shows_is_no_error_but_says_what_was_called() {
        let trace = |source: &str, error: &str| {
            format!(
                "Traceback (most recent call last):\n  File \"/w/x.py\", line 3, in <module>\n    \
                 {source}\n{error}"
            )
        };
        let unprinted = trace(
            "print(\"Could not resolve host: example.com\", missing_name)",
            "NameError: name 'missing_name' is not defined",
        );
        assert_eq!(recognized(&unprinted), None);
        let called = trace(
            "sock.connect(address)",
            "PermissionError: [Errno 1] Operation not permitted",
        );
        assert_eq!(recognized(&called), Some(Blocked::Socket));
    }

    #[test]
    fn a_part_of_an_ipv6_address_is_no_privileged_port() {
        for address in [
            "[::1]:8080",
            "::1:8080",
            ":::8080",
            "[::1a]:8080",
            "2001:db8:1::5:8080",
            "[fe80::1%eth0]:8080",
            "::ffff:127.0.0.1:8080",
        ] {
            for own in [
                format!("Error: listen EACCES: permission denied {address}"),
                format!("listen tcp {address}: bind: permission denied"),
            ] {
                assert_eq!(recognized(&own), Some(Blocked::Socket), "{own}");
            }
        }
        for address in ["[::1]:80", "::1:80", ":::80", "127.0.0.1:1023", ":443"] {
            for own in [
                format!("Error: listen EACCES: permission denied {address}"),
                format!("listen tcp {address}: bind: permission denied"),
            ] {
                assert_eq!(recognized(&own), None, "{own}");
            }
        }
    }

    #[test]
    fn a_server_that_could_not_start_here_was_blocked_and_gave_no_answer() {
        let own = "Error starting server: listen tcp 127.0.0.1:8080: bind: permission denied";
        assert_eq!(recognized(own), Some(Blocked::Socket));
        let own = "Error starting server: open /etc/x: permission denied";
        assert_eq!(recognized(own), path("/etc/x"));
        for answer in [
            "Error from server: open /etc/x: permission denied",
            "psql: error: connection to server on socket \"/run/.s.PGSQL.5432\" failed: \
             Permission denied",
        ] {
            assert_eq!(recognized(answer), None, "{answer}");
        }
    }

    #[test]
    fn a_python_connection_names_the_other_machine_and_a_socket_here_stays_one() {
        for (call, blocked) in [
            ("sock.connect(address)", network("example.com")),
            (
                "sock.connect((\"other.example.com\", 443))",
                network("other.example.com"),
            ),
            ("sock.connect(('127.0.0.1', 80))", Some(Blocked::Socket)),
            ("sock.connect('/run/x.sock')", Some(Blocked::Socket)),
            ("sock.bind(address)", Some(Blocked::Socket)),
            ("sock.listen()", Some(Blocked::Socket)),
        ] {
            let own = format!(
                "Downloading https://example.com/x\nTraceback (most recent call last):\n  File \
                 \"/w/x.py\", line 3, in <module>\n    {call}\nPermissionError: [Errno 1] \
                 Operation not permitted"
            );
            assert_eq!(recognized(&own), blocked, "{own}");
        }
    }

    /// A shell says the same of a file that it may not write to.
    #[test]
    fn a_script_that_may_only_lack_the_permission_to_run_is_no_blocked_path() {
        for own in [
            "bash: line 1: /workspace/run.sh: Permission denied",
            "/usr/bin/bash: line 1: /workspace/run.py: Permission denied",
            "sh: 1: /workspace/run.sh: Permission denied",
            "/workspace/all.sh: line 3: /workspace/run.sh: Permission denied",
        ] {
            assert_eq!(recognized(own), None, "{own}");
        }
        let own = "bash: line 1: /workspace/run: Permission denied";
        assert_eq!(blocked(own, Some(126)), None);
        assert_eq!(blocked(own, Some(1)), path("/workspace/run"));
        let read = "cat: /etc/x.sh: Permission denied";
        assert_eq!(blocked(read, Some(126)), path("/etc/x.sh"));
    }

    #[test]
    fn the_text_is_found_by_its_first_words_whatever_follows_them() {
        for rest in [
            "",
            ": ask your admin.",
            " (policy 7). See 'C:\\x': Access is denied.",
        ] {
            for end in ["\n", "\r\n"] {
                let said = format!("no luck\n{FIRST_WORDS}{rest}\n{ENDED}").replace('\n', end);
                let found = recognize(&said, true, None).unwrap();
                assert_eq!(found.output, format!("no luck{end}{ENDED}"));
                assert_eq!(found.blocked, None, "the runtime's text is no reason");
            }
        }
    }

    #[test]
    fn output_right_after_a_text_with_an_unknown_end_is_kept_and_read() {
        let error = "curl: (6) Could not resolve host: example.com";
        for text in [
            format!("{FIRST_WORDS}: ask your admin."),
            format!("{FIRST_WORDS}.\nDon't retry,\n{LAST_WORDS}"),
        ] {
            for end in ["\n", "\r\n"] {
                let said = format!("{text}\n{error}\n{ENDED}").replace('\n', end);
                let found = recognize(&said, true, None).unwrap();
                assert_eq!(found.output, format!("{error}{end}{ENDED}"));
                assert_eq!(found.blocked, network("example.com"));
            }
        }
    }

    #[test]
    fn an_error_that_pytest_shows_is_read_with_the_call_before_it() {
        for (call, error, blocked) in [
            (
                "s.bind((\"127.0.0.1\", 0))",
                "PermissionError: [Errno 1] Operation not permitted",
                Some(Blocked::Socket),
            ),
            (
                "s.connect((\"example.com\", 443))",
                "socket.gaierror: [Errno -2] Name or service not known",
                network("example.com"),
            ),
        ] {
            let own = format!(
                "    def test_serves():\n        s = socket.socket()\n>       {call}\nE       \
                 {error}\n\ntests/test_x.py:5: Error"
            );
            assert_eq!(recognized(&own), blocked, "{own}");
        }
    }

    #[test]
    fn a_blocked_relative_path_is_named_but_no_program_that_may_still_run() {
        for (own, denied) in [
            (
                "PermissionError: [Errno 13] Permission denied: '../outside/report.txt'",
                "../outside/report.txt",
            ),
            ("cat: ./x/y: Permission denied", "./x/y"),
            (
                "PermissionError: [WinError 5] Access is denied: '..\\\\outside\\\\x'",
                "..\\outside\\x",
            ),
            (
                "Error: EPERM: operation not permitted, open '.\\x.json'",
                ".\\x.json",
            ),
        ] {
            assert_eq!(recognized(own), path(denied), "{own}");
        }
        let own = "Error: EPERM: operation not permitted, unlink '.\\node_modules\\x\\x.node'";
        assert_eq!(recognized(own), None);
    }

    #[test]
    fn a_path_that_git_itself_was_denied_is_named_and_one_of_its_servers_is_not() {
        let own = "fatal: could not create work tree dir '/outside/repo': Permission denied";
        assert_eq!(recognized(own), path("/outside/repo"));
        let own = "fatal: remote error: /srv/repo: Permission denied";
        assert_eq!(recognized(own), None);
    }

    #[test]
    fn a_network_error_that_git_passes_on_from_a_server_is_no_block_and_names_no_host() {
        let remote = "remote: curl: (6) Could not resolve host: internal.example.com";
        assert_eq!(recognized(remote), None);
        let own = format!("{remote}\nconnect: Network is unreachable");
        assert_eq!(recognized(&own), Some(Blocked::Network(None)));
    }

    #[test]
    fn an_error_after_a_logs_time_is_read_and_a_searchs_hit_after_one_is_not() {
        for time in [
            "[10:00:01]",
            "10:00:01.123",
            "10:12:34:",
            "2027-01-01T10:00:01Z",
            "[2027-01-01 10:00:01,123]",
            "2027-01-01T10:00:01+01:00",
        ] {
            let own = format!("{time} Error: connect EACCES 104.16.3.35:443");
            assert_eq!(recognized(&own), network("104.16.3.35"), "{own}");
            let own = format!("{time} listen tcp 127.0.0.1:8080: bind: permission denied");
            assert_eq!(recognized(&own), Some(Blocked::Socket), "{own}");
            let own = format!("{time} src/x.rs:12:    Could not resolve host: example.com");
            assert_eq!(recognized(&own), None, "{own}");
        }
    }

    #[test]
    fn a_url_with_the_word_bind_is_no_socket_here() {
        let forbidden = "An attempt was made to access a socket in a way forbidden by its access \
                         permissions. (os error 10013)";
        for package in ["function-bind", "bind"] {
            let own =
                format!("Failed to download https://registry.npmjs.org/{package}: {forbidden}");
            assert_eq!(recognized(&own), network("registry.npmjs.org"), "{own}");
        }
        let own = format!("Failed to listen on http://127.0.0.1:3000: {forbidden}");
        assert_eq!(recognized(&own), Some(Blocked::Socket));
    }

    #[test]
    fn a_python_bind_to_a_privileged_port_is_no_block() {
        let denied = "[Errno 13] Permission denied";
        let blocked = Some(Blocked::Socket);
        for (call, error, blocked) in [
            ("sock.bind(('127.0.0.1', 80))", denied, None),
            ("sock.bind((host, 1023))", denied, None),
            ("sock.bind(('::1', 443, 0, 0))", denied, None),
            ("socket.create_server(('', 80))", denied, None),
            ("sock.bind(('127.0.0.1', 0))", denied, blocked.clone()),
            ("sock.bind(('127.0.0.1', 1024))", denied, blocked.clone()),
            ("sock.bind(('127.0.0.1', 8080))", denied, blocked.clone()),
            (
                "sock.bind(('127.0.0.1', 80))",
                "[Errno 1] Operation not permitted",
                blocked.clone(),
            ),
        ] {
            let own = format!(
                "Traceback (most recent call last):\n  File \"/w/x.py\", line 3, in <module>\n    \
                 {call}\nPermissionError: {error}"
            );
            assert_eq!(recognized(&own), blocked, "{own}");
        }
    }

    #[test]
    fn a_python_network_error_names_the_host_that_only_its_call_has() {
        for error in [
            "socket.gaierror: [Errno -2] Name or service not known",
            "socket.gaierror: [Errno 11001] getaddrinfo failed",
            "OSError: [Errno 101] Network is unreachable",
        ] {
            for (call, blocked) in [
                (
                    "sock.connect((\"example.com\", 443))",
                    network("example.com"),
                ),
                ("sock.connect((\"localhost\", 443))", None),
                ("sock.connect(address)", network("other.example.com")),
            ] {
                let own = format!(
                    "Downloading https://other.example.com/x\nTraceback (most recent call \
                     last):\n  File \"/w/x.py\", line 3, in <module>\n    {call}\n{error}"
                );
                assert_eq!(recognized(&own), blocked, "{own}");
            }
        }
    }

    #[test]
    fn a_proxy_that_an_error_names_goes_before_the_host_of_the_url() {
        for proxy in ["corp-proxy", "proxy.example.com"] {
            let own = format!(
                "fatal: unable to access 'https://github.com/o/r/': Could not resolve proxy: \
                 {proxy}"
            );
            assert_eq!(recognized(&own), network(proxy), "{own}");
        }
    }

    #[test]
    fn a_command_that_succeeded_or_only_prints_the_words_in_a_line_is_left_as_it_is() {
        let said = format!("no luck\n{TEXT}\n{ENDED}");
        assert_eq!(recognize(&said, false, None), None);
        for line in [
            format!("+{TEXT}"),
            format!("> {TEXT}"),
            format!("x.rs:3:const T: &str = \"{TEXT}"),
        ] {
            let said = format!("{line}\n{ENDED}");
            assert_eq!(recognize(&said, true, None), None, "{line}");
        }
    }
}
