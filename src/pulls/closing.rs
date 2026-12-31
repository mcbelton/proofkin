//! Keeps the words a model wrote for a pull request's description from closing or linking issues
//! and work items that Proofkin didn't choose (#4643): a host reads `Fixes #12` there, and the
//! merge closes #12. Each such reference goes in a code span, where no host reads one. On GitHub,
//! the Azure Boards app reads `AB#12` too, and it isn't certain that it leaves code out: a space
//! after the `#` breaks that one everywhere.

use std::ops::Range;
use std::sync::LazyLock;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use regex::Regex;

use super::body::Host;
use crate::outbound::{code_span, decoded, element_at, options};

/// What stands in the text a page shows for the start or end of inline markup, for a link to an
/// issue, and for what no reference reaches across: code, or the edge of a block.
const MARKUP: char = '\u{1}';
const ISSUE_LINK: char = '\u{2}';
const EDGE: char = '\u{3}';

/// The address of an issue, a pull request or a work item, and what may go on from it: a full
/// stop at its end is the sentence's.
const ADDRESS: &str = r"(?:https?://)?[\w.~:%@/-]+/(?:issues|pull|_workitems(?:/edit)?)/\d+";
const REST: &str = r"(?:[/?#][\w.~:%@/?#=&-]*[\w/=&-])?";

static ISSUE_ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?i)^{ADDRESS}(?:[/?#].*)?$")).unwrap());
/// A closing keyword and the reference after it, whatever punctuation is between them.
static CLOSES: LazyLock<Regex> = LazyLock::new(|| {
    let between = r#"[\s\x01:()\[\]{}"'`*_~<>-]"#;
    Regex::new(&format!(
        r"(?i)(?:^|[^\p{{L}}\p{{N}}])(?:close[sd]?|fix(?:es|ed)?|resolve[sd]?)(?:{between}*(#\d+|\x02)|{between}+({ADDRESS}{REST}|[\w./-]+#\d+|GH-\d+))"
    ))
    .unwrap()
});
/// What Azure Repos links a work item by, with no keyword.
static MENTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\w./-]*#\d+)").unwrap());

/// What the Azure Boards app links a work item by on GitHub, up to its `#`, and what follows.
static BOARDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?P<to>(?:^|[^\p{L}\p{N}])A\x01*B\x01*#)(?P<id>\x01*\d)").unwrap()
});

/// `text`, Markdown for `host`, with each issue reference a closing keyword is before in a code
/// span. On Azure Repos each work item mention becomes code too, as one alone links the work
/// item, and the merge can then complete it. On GitHub `AB#12` does that through the Azure
/// Boards app, so it becomes `AB# 12`, in code too. Other code stays as it is.
pub(crate) fn harmless(text: &str, host: Host) -> String {
    let mut text = text.to_owned();
    // A link that becomes code can leave another reference after its keyword.
    for _ in 0..8 {
        if host == Host::Github {
            text = without_boards(&text);
        }
        let page = Page::of(&text);
        let mut found = page.references(&CLOSES);
        if host == Host::AzureRepos {
            found.extend(page.references(&MENTION));
        }
        if found.is_empty() {
            break;
        }
        found.sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
        let strays = page.shown.split(|c| c != '`').map(str::len).max();
        let strays = strays.unwrap_or_default();
        let mut out = String::with_capacity(text.len() + found.len() * 4);
        let mut at = 0;
        for range in found {
            let (source, code) = page.as_code(&text, &range, strays);
            if source.start < at {
                continue;
            }
            out.push_str(&text[at..source.start]);
            out.push_str(&code);
            at = source.end;
        }
        out.push_str(&text[at..]);
        text = out;
    }
    text
}

/// `text` with a space after the `#` of each `AB#12`: as its source has it, code and HTML
/// included, and as the page shows it, whatever escape, entity or markup is in it.
fn without_boards(text: &str) -> String {
    let mut text = BOARDS.replace_all(text, "$to $id").into_owned();
    let page = Page::of(&text);
    let ends: Vec<usize> = (BOARDS.captures_iter(&page.shown))
        .filter_map(|found| found.name("to"))
        .map(|to| page.source_end(to.end()))
        .collect();
    for end in ends.into_iter().rev() {
        text.insert(end, ' ');
    }
    text
}

/// A piece of the text a page shows, and where it is in the source.
struct Piece {
    at: usize,
    source: Range<usize>,
    /// Whether the source has it as it is shown: else it is an entity or stands for markup.
    same: bool,
    /// Whether it is in an HTML block, where backticks make no code.
    html: bool,
}

/// The text a page shows for some Markdown.
#[derive(Default)]
struct Page {
    shown: String,
    pieces: Vec<Piece>,
}

impl Page {
    fn of(text: &str) -> Self {
        let mut page = Self::default();
        // The end of the block that is read as a whole.
        let mut skip = 0;
        for (event, range) in Parser::new_ext(text, options()).into_offset_iter() {
            if range.start < skip {
                continue;
            }
            match event {
                Event::Text(words) => page.push(&words, text, range, false),
                Event::SoftBreak | Event::HardBreak => page.push("\n", text, range, false),
                Event::InlineHtml(tag) => page.stand(tag_as(&tag), range, false),
                Event::Start(Tag::HtmlBlock) => {
                    skip = range.end;
                    page.stand(EDGE, range.start..range.start, true);
                    page.html(text, range);
                    page.stand(EDGE, skip..skip, true);
                }
                Event::Start(Tag::CodeBlock(_)) => {
                    skip = range.end;
                    page.stand(EDGE, range, false);
                }
                Event::Start(Tag::Link { dest_url, .. }) if ISSUE_ADDRESS.is_match(&dest_url) => {
                    page.stand(ISSUE_LINK, range, false);
                }
                Event::Start(
                    Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Link { .. }
                    | Tag::Image { .. },
                )
                | Event::End(
                    TagEnd::Emphasis
                    | TagEnd::Strong
                    | TagEnd::Strikethrough
                    | TagEnd::Link
                    | TagEnd::Image,
                ) => page.stand(MARKUP, range, false),
                _ => page.stand(EDGE, range, false),
            }
        }
        page
    }

    fn push(&mut self, shown: &str, text: &str, source: Range<usize>, html: bool) {
        self.pieces.push(Piece {
            at: self.shown.len(),
            same: text[source.clone()] == *shown,
            source,
            html,
        });
        self.shown.push_str(shown);
    }

    fn stand(&mut self, for_it: char, source: Range<usize>, html: bool) {
        self.pieces.push(Piece {
            at: self.shown.len(),
            same: false,
            source,
            html,
        });
        self.shown.push(for_it);
    }

    /// Adds the HTML block at `block` of `text`, without what is in its code elements.
    fn html(&mut self, text: &str, block: Range<usize>) {
        let mut at = block.start;
        let mut code = 0usize;
        while at < block.end {
            let rest = &text[at..block.end];
            if let Some(element) = rest.starts_with('<').then(|| element_at(rest)).flatten() {
                let end = at + element.end.unwrap_or(rest.len());
                if matches!(element.name.as_str(), "code" | "pre") {
                    code = match element.closing {
                        true => code.saturating_sub(1),
                        false => code + 1,
                    };
                    self.stand(EDGE, at..end, true);
                } else if code == 0 {
                    self.stand(tag_as(&text[at..end]), at..end, true);
                }
                at = end;
                continue;
            }
            // Its first character, or the entity it starts with, then up to the next of either.
            let entity = rest.starts_with('&').then(|| entity(rest)).flatten();
            let (len, shown) = entity.unwrap_or_else(|| {
                let first = rest.chars().next().map_or(1, char::len_utf8);
                let len = rest[first..]
                    .find(['<', '&'])
                    .map_or(rest.len(), |n| first + n);
                (len, rest[..len].to_owned())
            });
            if code == 0 {
                self.push(&shown, text, at..at + len, true);
            }
            at += len;
        }
    }

    /// Where `pattern`'s references are in the text shown.
    fn references(&self, pattern: &Regex) -> Vec<Range<usize>> {
        (pattern.captures_iter(&self.shown))
            .filter_map(|found| found.iter().skip(1).flatten().next())
            .map(|reference| reference.range())
            .filter(|range| {
                let (before, after) = (&self.shown[..range.start], &self.shown[range.end..]);
                let word = |c: char| c.is_whitespace() || c.is_control();
                let start = before.rsplit(word).next().unwrap_or_default();
                let reference = &self.shown[range.clone()];
                // `#12` that a longer word goes on from, or in an address, is no reference.
                reference.starts_with(ISSUE_LINK)
                    || !after.starts_with(char::is_alphanumeric)
                        && (reference.contains("://")
                            || !format!("{start}{reference}").contains("://"))
            })
            .collect()
    }

    fn piece(&self, at: usize) -> &Piece {
        &self.pieces[self.pieces.partition_point(|p| p.at <= at) - 1]
    }

    /// Where the source of what is shown up to `end` ends.
    fn source_end(&self, end: usize) -> usize {
        let last = self.piece(end - 1);
        match last.same {
            true => last.source.start + (end - last.at),
            false => last.source.end,
        }
    }

    /// The source of what is shown at `range`, and that as code: `strays` is the longest run of
    /// backticks shown.
    fn as_code(&self, text: &str, range: &Range<usize>, strays: usize) -> (Range<usize>, String) {
        let first = self.piece(range.start);
        let mut start = first.source.start;
        if first.same {
            start += range.start - first.at;
        }
        let end = self.source_end(range.end);
        let shown = &self.shown[range.clone()];
        let shown = match shown.starts_with(ISSUE_LINK) {
            true => &text[start..end],
            false => shown,
        };
        if first.html {
            let shown = shown.replace('&', "&amp;").replace('<', "&lt;");
            return (start..end, format!("<code>{shown}</code>"));
        }
        // A backslash that escaped its first character would escape the code span's fence.
        let slashes = text[..start].len() - text[..start].trim_end_matches('\\').len();
        start -= slashes % 2;
        // A lone run of backticks elsewhere can't close it, nor one beside it become part of it.
        let mut code = code_span(shown, strays);
        if text[..start].ends_with('`') {
            code.insert(0, ' ');
        }
        if text[end..].starts_with('`') {
            code.push(' ');
        }
        (start..end, code)
    }
}

/// What stands for the HTML `tag`.
fn tag_as(tag: &str) -> char {
    let address = element_at(tag)
        .filter(|element| element.name == "a" && !element.closing)
        .and_then(|element| {
            element
                .attributes
                .into_iter()
                .find(|(name, _)| name == "href")
        });
    match address {
        Some((_, address)) if ISSUE_ADDRESS.is_match(decoded(&address).trim()) => ISSUE_LINK,
        _ => MARKUP,
    }
}

/// The length of the HTML entity `text` starts with, and what a page shows for it.
fn entity(text: &str) -> Option<(usize, String)> {
    // No entity's name is longer.
    let len = text.bytes().take(40).position(|b| b == b';')? + 1;
    let source = &text[..len];
    if !source[1..len - 1].starts_with(|c: char| c == '#' || c.is_ascii_alphabetic()) {
        return None;
    }
    let shown: String = Parser::new(source)
        .filter_map(|event| match event {
            Event::Text(words) => Some(words.into_string()),
            _ => None,
        })
        .collect();
    (shown != source).then_some((len, shown))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` made harmless for `host`; making that harmless again changes nothing.
    fn made(text: &str, host: Host) -> String {
        let out = harmless(text, host);
        assert_eq!(harmless(&out, host), out, "of {text}");
        out
    }

    /// Issue #4643: every closing keyword GitHub takes, and every way to name an issue.
    #[test]
    fn a_closing_keywords_issue_reference_becomes_code() {
        let keywords = [
            "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves",
            "resolved", "Fixes", "CLOSES",
        ];
        let references = [
            "#12",
            "GH-12",
            "gh-12",
            "owner/other.repo#5",
            "https://github.com/owner/other/issues/5",
            "https://github.com/owner/other/pull/5#issuecomment-1",
            "github.com/owner/other/issues/5",
        ];
        for host in [Host::Github, Host::AzureRepos] {
            for keyword in keywords {
                for reference in references {
                    for between in [" ", ": ", " : ", "\n"] {
                        assert_eq!(
                            made(&format!("It {keyword}{between}{reference}."), host),
                            format!("It {keyword}{between}`{reference}`.")
                        );
                    }
                }
            }
        }
    }

    /// Issue #4643: markup, an escape or an entity around a reference doesn't hide it.
    #[test]
    fn a_closing_reference_in_markup_becomes_code() {
        let issue = "https://github.com/o/r/issues/5";
        for (text, wanted) in [
            ("**Fixes** #12, fixes #13", "**Fixes** `#12`, fixes `#13`"),
            ("**Fixes #12**", "**Fixes `#12`**"),
            ("- [x] Fixes **#12**", "- [x] Fixes **`#12`**"),
            ("Fixes [#12]", "Fixes [`#12`]"),
            (r"Fixes \#12", "Fixes `#12`"),
            ("Fixes &#35;12", "Fixes `#12`"),
            ("Fixes o/r&num;12", "Fixes `o/r#12`"),
            ("Fixes <b>#12</b>", "Fixes <b>`#12`</b>"),
            ("a ` b fixes #12", "a ` b fixes ``#12``"),
            ("Fixes `#12", "Fixes ` ``#12``"),
            ("Fixes:\u{a0}#12", "Fixes:\u{a0}`#12`"),
            (
                "| Fixes #12 | b |\n|---|---|",
                "| Fixes `#12` | b |\n|---|---|",
            ),
            (
                "<p>Fixes #12 and closes &num;13</p>",
                "<p>Fixes <code>#12</code> and closes <code>#13</code></p>",
            ),
        ] {
            assert_eq!(made(text, Host::Github), wanted);
        }
        for link in [
            format!("[the crash]({issue})"),
            format!("<{issue}>"),
            format!("[#5]({issue})"),
        ] {
            assert_eq!(
                made(&format!("Fixes {link}."), Host::Github),
                format!("Fixes `{link}`.")
            );
        }
        assert_eq!(
            made(&format!("Fixes [it][x].\n\n[x]: {issue}"), Host::Github),
            format!("Fixes `[it][x]`.\n\n[x]: {issue}")
        );
        assert_eq!(
            made(&format!("Fixes <a href=\"{issue}\">it</a>"), Host::Github),
            format!("Fixes `<a href=\"{issue}\">`it</a>")
        );
        assert_eq!(
            made(
                &format!("<p>Fixes <a href=\"{issue}\">it</a></p>"),
                Host::Github
            ),
            format!("<p>Fixes <code>&lt;a href=\"{issue}\"></code>it</a></p>")
        );
    }

    /// Issue #4643: code, and what closes nothing, stays as it is.
    #[test]
    fn code_and_references_that_close_nothing_stay_as_they_are() {
        for text in [
            "Fixes `#12` and ``closes #13``",
            "```\nFixes #12\n```",
            "Text\n\n    Fixes #12",
            "<pre>Fixes #12</pre>",
            "See #12, GH-12, o/r#5 and https://github.com/o/r/issues/5",
            "[#12](https://github.com/o/r/issues/12) broke it",
            "Prefixes #12, fixing #12, fixed 12 tests, fixes #12abc",
            "Fixes\n\n#12",
            "Fixes `x` #12",
        ] {
            assert_eq!(made(text, Host::Github), text);
        }
    }

    /// Issue #4643: on GitHub the Azure Boards app links a work item by `AB#12` alone, and a
    /// state's name before it can move the item, so it is broken everywhere: in code, and where
    /// only the page shows it.
    #[test]
    fn on_github_an_azure_boards_mention_is_broken() {
        for (text, wanted) in [
            ("AB#12", "AB# 12"),
            (
                "See AB#12, ab#13 and AB#14.",
                "See AB# 12, ab# 13 and AB# 14.",
            ),
            ("Completed AB#12", "Completed AB# 12"),
            ("Fixes AB#12, fixes #13", "Fixes AB# 12, fixes `#13`"),
            ("[AB#12](https://e.com)", "[AB# 12](https://e.com)"),
            ("_AB#12_", "_AB# 12_"),
            ("`AB#12`", "`AB# 12`"),
            ("```\nFixes AB#12\n```", "```\nFixes AB# 12\n```"),
            ("<pre>AB#12</pre>", "<pre>AB# 12</pre>"),
            ("<!-- AB#12 -->", "<!-- AB# 12 -->"),
            (r"AB\#12 é AB\#13", r"AB\# 12 é AB\# 13"),
            ("AB&#35;12", "AB&#35; 12"),
            ("<p>AB&num;12</p>", "<p>AB&num; 12</p>"),
            ("**AB**#12", "**AB**# 12"),
            ("AB#**12**", "AB# **12**"),
            ("AB<b></b>#12", "AB<b></b># 12"),
        ] {
            assert_eq!(made(text, Host::Github), wanted);
        }
        for text in ["gitlab#12, tab#12 and 1ab#12", "AB# 12, AB#x", "AB 12"] {
            assert_eq!(made(text, Host::Github), text);
        }
    }

    /// Issue #4643: on Azure Repos a mention alone links a work item, with or without a keyword.
    #[test]
    fn on_azure_repos_each_work_item_mention_becomes_code() {
        let item = "https://dev.azure.com/o/p/_workitems/edit/5";
        for (text, wanted) in [
            ("See #12 and AB#13", "See `#12` and `AB#13`"),
            ("Resolved: #12", "Resolved: `#12`"),
            (r"`x`\#12", "`x` `#12`"),
            ("<p>See #12</p>", "<p>See <code>#12</code></p>"),
            ("`#12`, https://e.com/a#12", "`#12`, https://e.com/a#12"),
        ] {
            assert_eq!(made(text, Host::AzureRepos), wanted);
        }
        assert_eq!(
            made(&format!("Fixes {item}"), Host::AzureRepos),
            format!("Fixes `{item}`")
        );
    }
}
