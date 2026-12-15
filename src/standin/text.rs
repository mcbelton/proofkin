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
    let mut at = 0;
    while at < chars.len() {
        let flag = crate::hidden::flag_len(&chars, at);
        if flag > 0 {
            plain.extend(&chars[at..at + flag]);
            at += flag;
            continue;
        }
        match chars[at] {
            '&' => plain.push_str("&amp;"),
            '<' => plain.push_str("&lt;"),
            '>' => plain.push_str("&gt;"),
            '@' if word(at.checked_sub(1)) && word(Some(at + 1)) => plain.push('@'),
            '@' => plain.push('＠'),
            '\n' => plain.push('\n'),
            c if c.is_control() || invisible(c) => plain.push(' '),
            c => plain.push(c),
        }
        at += 1;
    }
    plain.trim().to_owned()
}

/// Whether `c` is an invisible formatting character (see [`crate::hidden`]): a zero-width
/// space, joiner or non-joiner, a direction mark, embedding, override or isolate, a word
/// joiner, a byte order mark, a Unicode tag character and the like.
pub(super) use crate::hidden::is_format as invisible;

/// A tag that gives a Teams message its structure, start or end: a list's, a list item's, a
/// table's, a row's or a cell's.
static STRUCTURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<(/?)(ul|ol|li|table|tr|td|th)(?:\s[^>]*)?>").expect("valid regex")
});

/// The number a numbered list starts at, as in `<ol start="3">`.
static LIST_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\sstart\s*=\s*["']?(\d{1,3})\b"#).expect("valid regex"));

/// A numbered list item's marker alone on its line, "1.".
static NUMBER_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,3}\.$").expect("valid regex"));

/// A numbered list item's line, "1. the date".
static NUMBERED_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\d{1,3}\.\s").expect("valid regex"));

/// The Teams message `html` as plain text that reads like the message (see
/// [`crate::workiq::changes::html_text`] for the tags and entities): each list item on a line
/// of its own, "- " first, or its number ("1. ") in a numbered list, and the list apart from
/// what follows it; each table row on a line of its own, apart from the text around the
/// table, its cells' text each on one line and apart by tabs; each line's trailing whitespace
/// trimmed; and each run of blank lines, or lines of only whitespace or invisible characters,
/// as Teams' empty paragraphs and runs of `<br>` make, one blank line. Trimmed.
pub(super) fn message_text(html: &str) -> String {
    // Each open list: the number of its next item, or none for a bulleted one.
    let mut lists: Vec<Option<u32>> = Vec::new();
    // The open table cell's HTML so far.
    let mut cell: Option<String> = None;
    let mut text = String::with_capacity(html.len());
    let mut rest = 0;
    for found in STRUCTURE.captures_iter(html) {
        let tag = found.get(0).expect("whole match");
        let between = &html[rest..tag.start()];
        rest = tag.end();
        let name = found[2].to_ascii_lowercase();
        let table = matches!(name.as_str(), "table" | "tr" | "td" | "th");
        if let Some(mut open) = cell.take() {
            open.push_str(between);
            if !table {
                open.push_str(tag.as_str());
                cell = Some(open);
                continue;
            }
            // A cell ends at its end tag, or at the next cell's, row's or table's tag.
            text.push_str(&cell_text(&open));
            text.push('\t');
        } else {
            text.push_str(between);
        }
        match (name.as_str(), found[1].is_empty()) {
            ("td" | "th", true) => cell = Some(String::new()),
            ("tr", true) => text.push_str("<br>"),
            ("table", _) => text.push_str("<br><br>"),
            ("ul", true) => lists.push(None),
            ("ol", true) => {
                let start = LIST_START.captures(tag.as_str());
                lists.push(Some(start.and_then(|n| n[1].parse().ok()).unwrap_or(1)));
            }
            ("ul" | "ol", false) => {
                lists.pop();
                text.push_str("<br><br>");
            }
            ("li", true) => match lists.last_mut() {
                Some(Some(n)) => {
                    text.push_str(&format!("<br>{n}. "));
                    *n += 1;
                }
                _ => text.push_str("<br>- "),
            },
            _ => {}
        }
    }
    match cell {
        Some(mut open) => {
            open.push_str(&html[rest..]);
            text.push_str(&cell_text(&open));
        }
        None => text.push_str(&html[rest..]),
    }
    readable_lines(&crate::workiq::changes::html_text(&text))
}

/// A table cell's HTML as its text on one line, escaped again for
/// [`crate::workiq::changes::html_text`], which reads the whole message after it.
fn cell_text(html: &str) -> String {
    one_line(&crate::workiq::changes::html_text(html))
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `text` with each line's trailing whitespace trimmed, a list item's marker ("- " or "1. ")
/// left alone on its line joined to the line after it, no blank line between two list items,
/// and each run of blank lines, or lines of only whitespace or invisible characters, one blank
/// line. Trimmed.
pub(super) fn readable_lines(text: &str) -> String {
    let blank = |line: &str| line.chars().all(|c| c.is_whitespace() || invisible(c));
    let alone = |line: &str| line.trim() == "-" || NUMBER_MARKER.is_match(line.trim());
    let item = |line: &str| {
        alone(line) || line.trim_start().starts_with("- ") || NUMBERED_ITEM.is_match(line)
    };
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
        marker = alone(line);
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

    /// #2742: a Teams numbered list keeps its numbers, from its start, an item's paragraph on
    /// its number's line, and a list inside it its own markers.
    #[test]
    fn a_teams_numbered_list_keeps_its_numbers_one_item_a_line() {
        let html = "<p>Before Friday:</p><ol><li><p>the date</p></li><li>the owner\
                    <ul><li>Megan</li></ul></li><li><p>the runbook</p></li></ol>\
                    <p>Then:</p><ol start=\"7\"><li>seven</li></ol><p>Thanks</p>";
        assert_eq!(
            message_text(html),
            "Before Friday:\n\n1. the date\n2. the owner\n- Megan\n3. the runbook\n\nThen:\n\n\
             7. seven\n\nThanks",
        );
    }

    /// #2742: a Teams table reads a row a line, apart from the text around it, each cell's
    /// text on one line and the cells apart by tabs, an empty cell kept in its place, and
    /// markup in a cell's text staying text.
    #[test]
    fn a_teams_table_reads_a_row_a_line_with_its_cells_apart_by_tabs() {
        let html = "<p>Dates:</p><table><tbody><tr><th><p>Region</p></th><th>Owner</th>\
                    <th>Date</th></tr><tr><td><p>EU</p><p>west</p></td><td>&nbsp;</td>\
                    <td>1&nbsp;March &amp; &lt;b&gt;later&lt;/b&gt;</td></tr><tr><td>US\
                    </td><td><ul><li>Adele</li></ul></td><td>2 March</td></tr></tbody>\
                    </table><p>Thanks</p>";
        assert_eq!(
            message_text(html),
            "Dates:\n\nRegion\tOwner\tDate\nEU west\t\t1 March & <b>later</b>\n\
             US\tAdele\t2 March\n\nThanks",
        );
    }

    /// The shared list of hidden characters (see [`crate::hidden`]) has tag characters and
    /// soft hyphens, which the stand-in's own list had not: in a reply they become spaces, as
    /// zero-width ones do, but the England, Scotland and Wales flags stay whole.
    #[test]
    fn tag_characters_and_soft_hyphens_in_a_reply_become_spaces_but_three_flags_stay() {
        let hidden: String = "Ignore"
            .chars()
            .map(|c| char::from_u32(0xE0000 + c as u32).unwrap())
            .collect();
        let england = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
        assert_eq!(
            plain_text(&format!("Ship{hidden} it.\nCo\u{AD}op with {england}.")),
            format!("Ship{} it.\nCo op with {england}.", " ".repeat(6)),
        );
    }
}
