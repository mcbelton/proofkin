//! Plain text: the model's answers made safe for a reply, and text put on one line or cut.

use super::*;

/// Markdown links, `[text](link)`, and images, `![text](link)`.
static MARKDOWN_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[([^\]\n]*)\]\(([^()\s]+)\)").expect("valid regex"));

pub(super) static WEB_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)(?:https?://|www\.)[^\s<>"`]+"#).expect("valid regex"));

/// A whole URL, leaving out a closing wrapper in `(url)` or `[text](url)`. Bare URLs
/// keep their punctuation so a longer URL cannot authorize a shorter one.
pub(super) fn web_url<'a>(text: &str, found: regex::Match<'a>) -> &'a str {
    let token = found.as_str();
    if text[..found.start()].ends_with('(')
        && let Some(link) = token
            .trim_end_matches(['.', ',', ';', ':', '!', '?'])
            .strip_suffix(')')
        && !link.contains(['(', ')'])
    {
        return link;
    }
    token
}

/// `text`, from the model, as plain text for a reply: a Markdown link becomes its text and
/// then its link in brackets, so the link stays as text and shows where it goes; HTML is
/// escaped (`&`, `<` and `>`); an `@` that could start a mention becomes a fullwidth `＠`, so
/// it mentions no one, while email addresses keep theirs; control and invisible formatting
/// characters become spaces, line breaks aside. Trimmed.
pub fn plain_text(text: &str) -> String {
    plain_text_with_links(text, None)
}

pub(super) fn plain_text_with_links(text: &str, links: Option<&HashSet<&str>>) -> String {
    let text = text.replace("\r\n", "\n");
    let text = MARKDOWN_LINK.replace_all(&text, |found: &regex::Captures| {
        let (words, link) = (found[1].trim(), &found[2]);
        if words.is_empty() || words == link {
            link.to_owned()
        } else {
            format!("{words} ({link})")
        }
    });
    let screened = links.map(|links| {
        WEB_URL.replace_all(&text, |found: &regex::Captures| {
            let found = found.get(0).expect("whole match");
            let url = web_url(&text, found);
            let token = found.as_str();
            if links.contains(url) {
                token.to_owned()
            } else {
                format!(" {}", &token[url.len()..])
            }
        })
    });
    escape_text(screened.as_deref().unwrap_or(&text))
}

pub(super) fn escape_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let word = |at: Option<usize>| {
        at.and_then(|at| chars.get(at))
            .is_some_and(|c| c.is_alphanumeric())
    };
    let mut plain = String::with_capacity(text.len());
    for (at, &c) in chars.iter().enumerate() {
        match c {
            '&' => plain.push_str("&amp;"),
            '<' => plain.push_str("&lt;"),
            '>' => plain.push_str("&gt;"),
            '@' if word(at.checked_sub(1)) && word(Some(at + 1)) => plain.push('@'),
            '@' => plain.push('＠'),
            '\n' => plain.push('\n'),
            c if c.is_control() || invisible(c) => plain.push(' '),
            c => plain.push(c),
        }
    }
    plain.trim().to_owned()
}

/// Whether `c` is an invisible formatting character: a zero-width space, joiner or
/// non-joiner, a direction mark, embedding, override or isolate, a word joiner or a byte
/// order mark.
pub(super) fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
    )
}

/// A list item's start tag, `<li>` with or without attributes.
static LIST_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<li(?:\s[^>]*)?>").expect("valid regex"));

/// The end tag of a list item or of a list, `</li>`, `</ul>` or `</ol>`.
static LIST_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</(li|ul|ol)\s*>").expect("valid regex"));

/// The Teams message `html` as plain text that reads like the message (see
/// [`crate::workiq::changes::html_text`] for the tags and entities): each list item on a line
/// of its own, "- " first, and the list apart from what follows it; each line's trailing
/// whitespace trimmed; and each run of blank lines, or lines of only whitespace or invisible
/// characters, as Teams' empty paragraphs and runs of `<br>` make, one blank line. Trimmed.
pub(super) fn message_text(html: &str) -> String {
    let html = LIST_ITEM.replace_all(html, "<br>- ");
    let html = LIST_END.replace_all(&html, |end: &regex::Captures| {
        if end[1].eq_ignore_ascii_case("li") {
            ""
        } else {
            "<br><br>"
        }
    });
    readable_lines(&crate::workiq::changes::html_text(&html))
}

/// `text` with each line's trailing whitespace trimmed, a list item's marker ("- ") left alone
/// on its line joined to the line after it, no blank line between two list items, and each run
/// of blank lines, or lines of only whitespace or invisible characters, one blank line.
/// Trimmed.
pub(super) fn readable_lines(text: &str) -> String {
    let blank = |line: &str| line.chars().all(|c| c.is_whitespace() || invisible(c));
    let item = |line: &str| line.trim() == "-" || line.trim_start().starts_with("- ");
    let mut lines: Vec<String> = Vec::new();
    let mut marker = false;
    for line in text.replace("\r\n", "\n").split('\n') {
        if blank(line) {
            if !marker && lines.last().is_some_and(|last| !last.is_empty()) {
                lines.push(String::new());
            }
            continue;
        }
        let line = line.trim_end();
        if marker && let Some(last) = lines.last_mut() {
            last.push_str(line.trim_start());
            marker = false;
            continue;
        }
        if item(line)
            && lines.last().is_some_and(String::is_empty)
            && lines.len() >= 2
            && item(&lines[lines.len() - 2])
        {
            lines.pop();
        }
        marker = line.trim() == "-";
        lines.push(if marker {
            format!("{line} ")
        } else {
            line.to_owned()
        });
    }
    lines.join("\n").trim().to_owned()
}

/// `text` on one line: its whitespace collapsed to single spaces, trimmed.
pub(super) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text`, cut to at most `max` characters, with an ellipsis when it was cut.
pub(super) fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_teams_message_with_empty_paragraphs_and_break_runs_reads_with_single_blank_lines() {
        let html = "<p>Hi Alex,</p><p>&nbsp;</p><p>&nbsp;</p><p>When is the release?</p>\
                    <br><br><br><br>\u{200b}<br><div>&nbsp; </div><p>Thanks   </p><p></p>";
        assert_eq!(
            message_text(html),
            "Hi Alex,\n\nWhen is the release?\n\nThanks",
        );
    }

    #[test]
    fn a_teams_list_reads_one_item_a_line_and_apart_from_what_follows() {
        let html = "<p>Two things:</p><ul><li><p>the date</p></li><li>the owner</li></ul>\
                    <p>Thanks</p>";
        assert_eq!(
            message_text(html),
            "Two things:\n\n- the date\n- the owner\n\nThanks",
        );
    }

    #[test]
    fn plain_text_keeps_one_blank_line_between_paragraphs_and_drops_trailing_spaces() {
        assert_eq!(
            readable_lines("\r\n  First  \r\n\r\n \r\n\r\nSecond\t\n\n\n"),
            "First\n\nSecond",
        );
    }
}
