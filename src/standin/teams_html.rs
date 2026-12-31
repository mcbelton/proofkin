//! Teams HTML: the allowlist sanitizer every written reply goes through before it is posted
//! (see docs/stand-in.md, "The writing step"). It keeps only the tags [`TAGS`], an `a` only
//! with an `href` that is one of the links allowed (an answer's cited sources', and those the
//! reply's facts state), and nothing else: every other attribute goes, and so does every other
//! tag. A script, a style, an image, a frame, a form and the like go with all they hold; a
//! container such as a `div` or a heading becomes a paragraph, and a `strong` or an `em`
//! becomes a `b` or an `i`; a tag nested deeper than `MAX_DEPTH` (16) goes, keeping what it
//! holds. A Teams mention (`<at>`), an `@` that could start one, a link to anywhere else and a
//! web address in the text that isn't allowed are taken out too. Each thing taken out but
//! plain formatting is noted (see [`Removed`]), so the reply check refuses a reply that held it
//! (see [`super::writing`]). What it keeps is a tree of [`Node`]s: posted as HTML ([`html`]),
//! shown as plain text ([`text`]) in the log, to peers and by `proofkin standin ask`, and given
//! to the web UI, which builds it with its own elements.

use std::collections::HashSet;

use serde::Serialize;

use super::text::{WEB_URL, invisible, web_url};

/// The tags a reply's HTML may hold.
pub const TAGS: [&str; 9] = ["p", "br", "ul", "ol", "li", "b", "i", "code", "a"];

/// Elements dropped with all they hold: they run, load, embed or ask for something, or hold
/// nothing a reply shows.
const DROPPED: [&str; 35] = [
    "script", "style", "img", "image", "picture", "svg", "math", "iframe", "frame", "frameset",
    "object", "embed", "applet", "audio", "video", "source", "track", "canvas", "template",
    "noscript", "head", "title", "link", "meta", "base", "form", "input", "button", "select",
    "option", "textarea", "map", "area", "param", "portal",
];

/// Elements whose text is raw: a `<` in them starts no tag until their own end tag.
const RAW: [&str; 6] = ["script", "style", "textarea", "title", "xmp", "noscript"];

/// The most elements a kept node may be inside: deeper than any reply needs, so a tag that
/// would open one more goes, and what it holds stays. It keeps the tree shallow for every
/// step that walks it.
const MAX_DEPTH: usize = 16;

/// Elements without an end tag.
const VOID: [&str; 15] = [
    "br", "img", "image", "hr", "wbr", "input", "meta", "link", "area", "base", "col", "embed",
    "source", "track", "param",
];

/// Containers that become a paragraph: their text is kept in one.
const BLOCKS: [&str; 22] = [
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "section",
    "article",
    "header",
    "footer",
    "aside",
    "pre",
    "address",
    "figure",
    "figcaption",
    "main",
    "nav",
    "dl",
    "dt",
    "dd",
];

/// A node of a reply's HTML, as the sanitizer keeps it: text, or one of the tags [`TAGS`]
/// with what it holds, and for a link, where it goes. As JSON, `{"text"}` or `{"tag",
/// "href", "children"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Node {
    /// Text, as it reads: its entities written out.
    Text { text: String },
    /// One of [`TAGS`].
    Element {
        tag: &'static str,
        /// Where a link goes: one of the links allowed.
        #[serde(skip_serializing_if = "Option::is_none")]
        href: Option<String>,
        children: Vec<Node>,
    },
}

impl Node {
    /// An element `tag` holding `children`.
    pub fn element(tag: &'static str, children: Vec<Node>) -> Self {
        Self::Element {
            tag,
            href: None,
            children,
        }
    }

    /// Text.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// A paragraph of `text`.
    pub fn paragraph(text: impl Into<String>) -> Self {
        Self::element("p", vec![Self::text(text)])
    }

    /// A link to `href` that reads `text`.
    pub fn link(href: &str, text: impl Into<String>) -> Self {
        Self::Element {
            tag: "a",
            href: Some(href.to_owned()),
            children: vec![Self::text(text)],
        }
    }
}

/// What the sanitizer took out of a reply that isn't plain formatting: the reply check
/// refuses a reply that held any of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removed {
    /// An element that goes with all it holds, like a script, a style or an image: its name.
    Element(String),
    /// A link to somewhere not allowed, or a web address in the text that isn't allowed.
    Link(String),
    /// A Teams mention (`<at>`), or an `@` that could start one: what it mentioned.
    Mention(String),
    /// An attribute that styles or runs something, like `style` or `onclick`: its name.
    Attribute(String),
}

impl Removed {
    /// What it was, in words, as the reply check gives it.
    pub fn describe(&self) -> String {
        match self {
            Self::Element(name) => format!("the element <{name}>, which a reply never holds"),
            Self::Link(link) => {
                format!("a link to {link}, which isn't one of the answer's sources")
            }
            Self::Mention(name) => format!("an @mention ({name}), which a reply never makes"),
            Self::Attribute(name) => {
                format!("the attribute {name}, which a reply never holds")
            }
        }
    }
}

/// What the sanitizer keeps of a reply's HTML, and what it took out that wasn't plain
/// formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sanitized {
    pub nodes: Vec<Node>,
    pub removed: Vec<Removed>,
}

/// `html`, a reply's, through the allowlist: only the tags [`TAGS`], an `a` only with an
/// `href` in `links` (compared as given, trimmed), and nothing else (see the module's doc).
pub fn sanitize(html: &str, links: &HashSet<&str>) -> Sanitized {
    let mut builder = Builder::new(links);
    for token in Tokens::new(html) {
        builder.take(token);
    }
    builder.finish()
}

/// The nodes of `html`, a reply the sanitizer let through and the log kept: as
/// [`sanitize`] keeps them, a link kept wherever it goes over http or https.
pub fn parts(html: &str) -> Vec<Node> {
    let none = HashSet::new();
    let mut builder = Builder::new(&none);
    builder.any_web_link = true;
    for token in Tokens::new(html) {
        builder.take(token);
    }
    builder.finish().nodes
}

/// `text`, Markdown the owner wrote or a draft holds, as Teams HTML (#2825): converted with
/// pulldown-cmark, each line break kept, a code block's lines included, then through the
/// allowlist as [`parts`] puts it, a link kept only over http or https, and each `@` that
/// could start a mention as a fullwidth `＠`. A script, an image, a `javascript:` link and the
/// like go. None when nothing of a text with words in it is left: the caller posts it as
/// plain text then.
pub fn from_markdown(text: &str) -> Option<Vec<Node>> {
    use pulldown_cmark::{CowStr, Event, Parser, Tag, TagEnd};
    let mut in_code = false;
    let mut events = Vec::new();
    for event in Parser::new(text) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => {
                in_code = true;
                events.push(event);
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code = false;
                events.push(event);
            }
            Event::Text(code) if in_code => {
                for (at, line) in code.trim_end_matches('\n').split('\n').enumerate() {
                    if at > 0 {
                        events.push(Event::HardBreak);
                    }
                    events.push(Event::Text(CowStr::from(line.to_owned())));
                }
            }
            Event::SoftBreak => events.push(Event::HardBreak),
            event => events.push(event),
        }
    }
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, events.into_iter());
    // pulldown-cmark ends each block's tag with a line break, which isn't text.
    let nodes = parts(&html.replace(">\n", ">"));
    let words = |nodes: &[Node]| !self::text(nodes).trim().is_empty();
    (words(&nodes) || text.trim().is_empty()).then_some(nodes)
}

/// `text`, a template reply in plain text, as simple Teams HTML: each run of lines apart from
/// the next by an empty line a paragraph, each line break in it a `<br>`, and the text
/// escaped, its entities read first, as a plain reply escapes them (see
/// [`super::text::plain_text`]).
pub fn template_html(text: &str) -> String {
    html(&template_nodes(text))
}

/// The nodes of [`template_html`].
pub fn template_nodes(text: &str) -> Vec<Node> {
    let text = text.replace("\r\n", "\n");
    let mut nodes = Vec::new();
    for paragraph in text.split("\n\n") {
        let lines: Vec<&str> = paragraph
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let mut children = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            if at > 0 {
                children.push(Node::element("br", Vec::new()));
            }
            children.push(Node::text(decode(line)));
        }
        nodes.push(Node::element("p", children));
    }
    nodes
}

/// `html`, a question's Teams HTML, as the owner's reading pane gets it (#2825): through the
/// allowlist, a link kept only over http or https, a table's rows apart by line breaks and its
/// cells by " | ", a mention as its text; scripts, styles, images, frames, event handlers and
/// every other attribute gone. Its text stays as it was sent, hidden characters included, so
/// the page reveals them. What the model reads of the question isn't this (see
/// [`super::text::message_text`]).
pub fn question_html(html_in: &str) -> String {
    let none = HashSet::new();
    let mut builder = Builder::new(&none);
    builder.any_web_link = true;
    builder.question = true;
    for token in Tokens::new(html_in) {
        builder.take(token);
    }
    html(&builder.finish().nodes)
}

/// `nodes` as HTML, as Teams gets it: text escaped, each tag as [`TAGS`] writes it.
pub fn html(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        write_html(node, &mut out);
    }
    out
}

fn write_html(node: &Node, out: &mut String) {
    match node {
        Node::Text { text } => out.push_str(&escape(text)),
        Node::Element { tag: "br", .. } => out.push_str("<br>"),
        Node::Element {
            tag,
            href,
            children,
        } => {
            match href {
                Some(href) => out.push_str(&format!("<{tag} href=\"{}\">", escape(href))),
                None => out.push_str(&format!("<{tag}>")),
            }
            for child in children {
                write_html(child, out);
            }
            out.push_str(&format!("</{tag}>"));
        }
    }
}

/// `text` escaped for HTML text and quoted attributes.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// `nodes` as plain text, as the log, peers and `proofkin standin ask` show a written reply:
/// each paragraph apart, after an empty line; a list's items on lines of their own, "- " or
/// "1. " first, right under a paragraph that ends with a colon; a link as its text, then
/// where it goes in brackets; a line break as one.
pub fn text(nodes: &[Node]) -> String {
    // Each block, and whether it is a list.
    let mut blocks: Vec<(String, bool)> = Vec::new();
    let mut run: Vec<Node> = Vec::new();
    for node in nodes {
        let block = match node {
            Node::Element {
                tag: "p", children, ..
            } => (inline(children), false),
            Node::Element {
                tag: tag @ ("ul" | "ol"),
                children,
                ..
            } => (list(tag, children, 0), true),
            Node::Element {
                tag: "li",
                children,
                ..
            } => (format!("- {}", inline(children)), true),
            inline_node => {
                run.push(inline_node.clone());
                continue;
            }
        };
        push_block(&mut blocks, (inline(&run), false));
        run.clear();
        push_block(&mut blocks, block);
    }
    push_block(&mut blocks, (inline(&run), false));
    let mut out = String::new();
    for (at, (block, is_list)) in blocks.iter().enumerate() {
        if at > 0 {
            let under = *is_list && blocks[at - 1].0.ends_with(':');
            out.push_str(if under { "\n" } else { "\n\n" });
        }
        out.push_str(block);
    }
    out
}

fn push_block(blocks: &mut Vec<(String, bool)>, (block, is_list): (String, bool)) {
    let block = block.trim_end().to_owned();
    if !block.trim().is_empty() {
        blocks.push((block, is_list));
    }
}

/// The items of a list `tag` (`ul` or `ol`), each on a line of its own, `depth` levels in.
fn list(tag: &str, items: &[Node], depth: usize) -> String {
    let indent = "  ".repeat(depth);
    let mut lines = Vec::new();
    let mut number = 0;
    for item in items {
        let (children, is_item) = match item {
            Node::Element {
                tag: "li",
                children,
                ..
            } => (children.as_slice(), true),
            other => (std::slice::from_ref(other), false),
        };
        let mut own = Vec::new();
        let mut nested = Vec::new();
        for child in children {
            match child {
                Node::Element {
                    tag: inner @ ("ul" | "ol"),
                    children,
                    ..
                } => nested.push(list(inner, children, depth + 1)),
                other => own.push(other.clone()),
            }
        }
        let words = inline(&own);
        if words.is_empty() && !is_item {
            continue;
        }
        number += 1;
        let marker = if tag == "ol" {
            format!("{number}. ")
        } else {
            "- ".to_owned()
        };
        lines.push(format!("{indent}{marker}{words}"));
        lines.extend(nested);
    }
    lines.join("\n")
}

/// The text of inline `nodes`, its whitespace as HTML shows it: runs of it one space, a line
/// break one line break.
fn inline(nodes: &[Node]) -> String {
    tidy(&raw_inline(nodes))
}

/// The text of inline `nodes`, its whitespace as it is.
fn raw_inline(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Text { text } => out.push_str(text),
            Node::Element { tag: "br", .. } => out.push('\n'),
            Node::Element {
                tag: "a",
                href: Some(href),
                children,
            } => {
                let words = tidy(&raw_inline(children));
                if words.is_empty() || words == *href {
                    out.push_str(href);
                } else {
                    out.push_str(&format!("{words} ({href})"));
                }
            }
            Node::Element {
                tag: "ul" | "ol" | "p" | "li",
                children,
                ..
            } => {
                out.push(' ');
                out.push_str(&raw_inline(children));
                out.push(' ');
            }
            Node::Element { children, .. } => out.push_str(&raw_inline(children)),
        }
    }
    out
}

/// `text` with each line's runs of whitespace as one space, and each line trimmed.
fn tidy(text: &str) -> String {
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    lines.join("\n").trim().to_owned()
}

/// A piece of HTML, as the sanitizer reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// Text, its entities written out.
    Text(String),
    /// A start tag: its name in lowercase, its attributes (names in lowercase, values with
    /// their entities written out), and whether it closes itself (`<br/>`).
    Start {
        name: String,
        attributes: Vec<(String, String)>,
        closed: bool,
    },
    /// An end tag: its name in lowercase.
    End(String),
}

/// The tokens of HTML, read as a browser reads them, but simpler: comments, doctypes and
/// processing instructions are skipped, and the text of raw elements (a script's, say) is
/// one token, up to their end tag.
struct Tokens<'a> {
    rest: &'a str,
    /// The raw element whose text comes next, if any.
    raw: Option<String>,
}

impl<'a> Tokens<'a> {
    fn new(html: &'a str) -> Self {
        Self {
            rest: html,
            raw: None,
        }
    }

    /// The text of the raw element `name`, up to its end tag, which comes next.
    fn raw_text(&mut self, name: &str) -> Token {
        let lower = self.rest.to_ascii_lowercase();
        let end = lower.find(&format!("</{name}")).unwrap_or(self.rest.len());
        let text = &self.rest[..end];
        self.rest = &self.rest[end..];
        Token::Text(text.to_owned())
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        if let Some(name) = self.raw.take() {
            let token = self.raw_text(&name);
            if !matches!(&token, Token::Text(text) if text.is_empty()) {
                return Some(token);
            }
        }
        loop {
            if self.rest.is_empty() {
                return None;
            }
            let Some(at) = self.rest.find('<') else {
                let text = decode(self.rest);
                self.rest = "";
                return Some(Token::Text(text));
            };
            if at > 0 {
                let text = decode(&self.rest[..at]);
                self.rest = &self.rest[at..];
                return Some(Token::Text(text));
            }
            let after = &self.rest[1..];
            if let Some(comment) = after.strip_prefix("!--") {
                let end = comment.find("-->").map_or(comment.len(), |end| end + 3);
                self.rest = &comment[end..];
                continue;
            }
            if after.starts_with('!') || after.starts_with('?') {
                let end = after.find('>').map_or(after.len(), |end| end + 1);
                self.rest = &after[end..];
                continue;
            }
            if let Some(closing) = after.strip_prefix('/') {
                let name = tag_name(closing);
                if name.is_empty() {
                    // Not a tag: "</" and what follows are text.
                    self.rest = &self.rest[2..];
                    return Some(Token::Text("</".to_owned()));
                }
                let end = closing.find('>').map_or(closing.len(), |end| end + 1);
                self.rest = &closing[end..];
                return Some(Token::End(name.to_ascii_lowercase()));
            }
            let name = tag_name(after);
            if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
                self.rest = &self.rest[1..];
                return Some(Token::Text("<".to_owned()));
            }
            let name = name.to_ascii_lowercase();
            let (attributes, closed, used) = attributes(&after[tag_name(after).len()..]);
            self.rest = &after[tag_name(after).len() + used..];
            if RAW.contains(&name.as_str()) && !closed {
                self.raw = Some(name.clone());
            }
            return Some(Token::Start {
                name,
                attributes,
                closed,
            });
        }
    }
}

/// The tag name `text` starts with: letters, digits, `-` and `:`.
fn tag_name(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == ':'))
        .unwrap_or(text.len());
    &text[..end]
}

/// The attributes of a start tag whose name came before `text`: each name in lowercase with
/// its value, whether the tag closes itself, and how many bytes of `text` the tag took, its
/// `>` included.
fn attributes(text: &str) -> (Vec<(String, String)>, bool, usize) {
    let mut found = Vec::new();
    let mut closed = false;
    let bytes = text.as_bytes();
    let mut at = 0;
    loop {
        while at < bytes.len() && (bytes[at].is_ascii_whitespace() || bytes[at] == b'/') {
            closed = bytes[at] == b'/';
            at += 1;
        }
        if at >= bytes.len() {
            return (found, closed, at);
        }
        if bytes[at] == b'>' {
            return (found, closed, at + 1);
        }
        closed = false;
        let start = at;
        while at < bytes.len()
            && !bytes[at].is_ascii_whitespace()
            && !matches!(bytes[at], b'=' | b'>' | b'/')
        {
            at += 1;
        }
        let name = text[start..at].to_ascii_lowercase();
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let mut value = String::new();
        if at < bytes.len() && bytes[at] == b'=' {
            at += 1;
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            if at < bytes.len() && (bytes[at] == b'"' || bytes[at] == b'\'') {
                let quote = bytes[at];
                let begin = at + 1;
                let end = bytes[begin..]
                    .iter()
                    .position(|&b| b == quote)
                    .map_or(bytes.len(), |end| begin + end);
                value = decode(&text[begin..end]);
                at = (end + 1).min(bytes.len());
            } else {
                let begin = at;
                while at < bytes.len() && !bytes[at].is_ascii_whitespace() && bytes[at] != b'>' {
                    at += 1;
                }
                value = decode(&text[begin..at]);
            }
        }
        if !name.is_empty() {
            found.push((name, value));
        }
    }
}

/// `text` with its character references written out: the named ones a reply may use, and
/// numbered ones. One it doesn't know stays as it is; a number that isn't a character is
/// U+FFFD.
pub(super) fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest[1..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '#'))
            .map_or(rest.len(), |end| end + 1);
        let name = &rest[1..end];
        let semicolon = rest[end..].starts_with(';');
        let decoded = if let Some(number) = name.strip_prefix('#') {
            let value = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => number.parse::<u32>().ok(),
            };
            value.map(|value| match char::from_u32(value) {
                Some(c) if value != 0 => c,
                _ => '\u{fffd}',
            })
        } else {
            match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => None,
            }
        };
        match decoded {
            Some(c) if !name.is_empty() => {
                out.push(c);
                rest = &rest[end + usize::from(semicolon)..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// An element the sanitizer keeps open, with what it holds so far.
struct Open {
    tag: &'static str,
    href: Option<String>,
    children: Vec<Node>,
}

/// Builds the tree of kept nodes from the tokens, noting what it takes out.
struct Builder<'a> {
    links: &'a HashSet<&'a str>,
    /// Whether any link over http or https is kept (for a reply already sanitized).
    any_web_link: bool,
    /// Whether it reads a question for the owner to read (see [`question_html`]): its text
    /// kept as sent, and a table's rows and cells apart.
    question: bool,
    /// In a question, the tables open, the rows begun so far in the innermost, and the cells
    /// of the row begun.
    tables: usize,
    rows: usize,
    cells: usize,
    root: Vec<Node>,
    open: Vec<Open>,
    /// The names of the dropped elements it is inside, innermost last.
    dropping: Vec<String>,
    removed: Vec<Removed>,
}

impl<'a> Builder<'a> {
    fn new(links: &'a HashSet<&'a str>) -> Self {
        Self {
            links,
            any_web_link: false,
            question: false,
            tables: 0,
            rows: 0,
            cells: 0,
            root: Vec::new(),
            open: Vec::new(),
            dropping: Vec::new(),
            removed: Vec::new(),
        }
    }

    /// Notes `removed`, once.
    fn note(&mut self, removed: Removed) {
        if !self.removed.contains(&removed) {
            self.removed.push(removed);
        }
    }

    /// Where a node goes now: in the innermost open element, or at the top.
    fn here(&mut self) -> &mut Vec<Node> {
        match self.open.last_mut() {
            Some(open) => &mut open.children,
            None => &mut self.root,
        }
    }

    /// Whether `href` may be a link's target.
    fn allowed(&self, href: &str) -> bool {
        if self.any_web_link {
            let lower = href.to_ascii_lowercase();
            return lower.starts_with("https://") || lower.starts_with("http://");
        }
        self.links.contains(href)
    }

    fn take(&mut self, token: Token) {
        match token {
            Token::Text(text) => self.take_text(&text),
            Token::Start {
                name,
                attributes,
                closed,
            } => self.start(&name, &attributes, closed),
            Token::End(name) => self.end(&name),
        }
    }

    fn take_text(&mut self, text: &str) {
        if !self.dropping.is_empty() || text.is_empty() {
            return;
        }
        // Line breaks in HTML's text are spaces: only a <br> breaks a line. In a question's
        // <pre>, its line breaks and tabs stay.
        let pre = self.question && self.open.iter().any(|open| open.tag == "pre");
        let chars: Vec<char> = text.chars().collect();
        let mut cleaned = String::with_capacity(text.len());
        let mut at = 0;
        while at < chars.len() {
            let flag = crate::hidden::flag_len(&chars, at);
            if flag > 0 {
                cleaned.extend(&chars[at..at + flag]);
                at += flag;
                continue;
            }
            let c = chars[at];
            at += 1;
            if pre && c == '\r' {
                continue;
            }
            let hidden = invisible(c) && !self.question;
            let control = c.is_control() && !(pre && matches!(c, '\n' | '\t'));
            cleaned.push(if control || hidden { ' ' } else { c });
        }
        if !self.question {
            cleaned = self.screen_links(&cleaned);
            cleaned = self.screen_mentions(&cleaned);
        }
        if !cleaned.is_empty() {
            self.here().push(Node::text(cleaned));
        }
    }

    /// `text` without the web addresses in it that aren't allowed, noting each.
    fn screen_links(&mut self, text: &str) -> String {
        let mut kept = String::with_capacity(text.len());
        let mut last = 0;
        let mut taken = Vec::new();
        for found in WEB_URL.find_iter(text) {
            let url = web_url(text, found);
            if self.allowed(url) {
                continue;
            }
            kept.push_str(&text[last..found.start()]);
            kept.push_str(&found.as_str()[url.len()..]);
            last = found.end();
            taken.push(url.to_owned());
        }
        kept.push_str(&text[last..]);
        for url in taken {
            self.note(Removed::Link(url));
        }
        kept
    }

    /// `text` with each `@` that could start a mention as a fullwidth `＠`, which mentions no
    /// one, noting what it would have mentioned; an email address keeps its `@`.
    fn screen_mentions(&mut self, text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let word = |at: Option<usize>| {
            at.and_then(|at| chars.get(at))
                .is_some_and(|c| c.is_alphanumeric())
        };
        let mut out = String::with_capacity(text.len());
        let mut mentioned = Vec::new();
        for (at, &c) in chars.iter().enumerate() {
            if c == '@' && !(word(at.checked_sub(1)) && word(Some(at + 1))) {
                out.push('＠');
                let name: String = chars[at + 1..]
                    .iter()
                    .take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
                    .collect();
                // A period or a dash after the name ends the sentence, not the name.
                let name = name.trim_end_matches(['.', '_', '-']);
                mentioned.push(format!("@{name}"));
            } else {
                out.push(c);
            }
        }
        for name in mentioned {
            self.note(Removed::Mention(name));
        }
        out
    }

    fn start(&mut self, name: &str, attributes: &[(String, String)], closed: bool) {
        let void = VOID.contains(&name) || closed;
        if !self.dropping.is_empty() {
            if !void && self.dropping.last().is_some_and(|open| open == name) {
                self.dropping.push(name.to_owned());
            }
            return;
        }
        if DROPPED.contains(&name) {
            self.note(Removed::Element(name.to_owned()));
            if !void {
                self.dropping.push(name.to_owned());
            }
            return;
        }
        for (attribute, value) in attributes {
            let lower = value.to_ascii_lowercase();
            let scripted = lower.contains("javascript:") || lower.contains("vbscript:");
            if attribute == "style"
                || attribute.starts_with("on")
                || attribute == "src"
                || attribute == "srcset"
                || (scripted && attribute != "href")
            {
                self.note(Removed::Attribute(attribute.clone()));
            }
        }
        if name == "at" {
            self.note(Removed::Mention("<at>".to_owned()));
            return;
        }
        if self.question && self.table_start(name) {
            return;
        }
        let tag = match name {
            "strong" => "b",
            "em" => "i",
            "tt" | "kbd" | "samp" | "var" => "code",
            "table" if self.question => "p",
            "pre" if self.question => "pre",
            name if BLOCKS.contains(&name) => "p",
            name => match TAGS.iter().find(|tag| **tag == name) {
                Some(tag) => tag,
                None => return,
            },
        };
        match tag {
            "br" => self.here().push(Node::element("br", Vec::new())),
            "a" => {
                let href = attributes
                    .iter()
                    .find(|(attribute, _)| attribute == "href")
                    .map(|(_, href)| href.trim().to_owned())
                    .filter(|href| !href.is_empty());
                match href {
                    Some(href) if self.allowed(&href) => self.open_element("a", Some(href)),
                    Some(href) => self.note(Removed::Link(href)),
                    None => {}
                }
            }
            "p" | "pre" => {
                if self.open.last().is_some_and(|open| open.tag == "p") {
                    self.close_last();
                }
                if !void {
                    self.open_element(tag, None);
                }
            }
            tag if !void => self.open_element(tag, None),
            _ => {}
        }
    }

    fn open_element(&mut self, tag: &'static str, href: Option<String>) {
        if self.open.len() >= MAX_DEPTH {
            return;
        }
        self.open.push(Open {
            tag,
            href,
            children: Vec::new(),
        });
    }

    /// Closes the innermost open element, adding it where it goes.
    fn close_last(&mut self) {
        if let Some(open) = self.open.pop() {
            let node = Node::Element {
                tag: open.tag,
                href: open.href,
                children: open.children,
            };
            self.here().push(node);
        }
    }

    fn end(&mut self, name: &str) {
        if let Some(dropped) = self.dropping.last() {
            if dropped == name {
                self.dropping.pop();
            }
            return;
        }
        if self.question && self.table_end(name) {
            return;
        }
        let tag = match name {
            "strong" => "b",
            "em" => "i",
            "tt" | "kbd" | "samp" | "var" => "code",
            "table" if self.question => "p",
            "pre" if self.question => "pre",
            name if BLOCKS.contains(&name) => "p",
            name => match TAGS.iter().find(|tag| **tag == name) {
                Some(tag) => tag,
                None => return,
            },
        };
        if let Some(at) = self.open.iter().rposition(|open| open.tag == tag) {
            while self.open.len() > at {
                self.close_last();
            }
        }
    }

    /// In a question, takes the start tag `name` of a table's part: a table is one paragraph,
    /// each row after its first starts on a line of its own, and each cell after its row's
    /// first starts with " | "; a paragraph in a table goes, keeping its text. Whether it took
    /// it, so nothing else opens.
    fn table_start(&mut self, name: &str) -> bool {
        match name {
            "table" => {
                self.tables += 1;
                self.rows = 0;
                self.cells = 0;
                self.tables > 1
            }
            "tr" => {
                if self.rows > 0 {
                    self.here().push(Node::element("br", Vec::new()));
                }
                self.rows += 1;
                self.cells = 0;
                true
            }
            "td" | "th" => {
                if self.cells > 0 {
                    self.here().push(Node::text(" | "));
                }
                self.cells += 1;
                true
            }
            name => self.tables > 0 && (name == "p" || BLOCKS.contains(&name)),
        }
    }

    /// In a question, takes the end tag `name` of a table's part, as [`Builder::table_start`]
    /// takes its start: whether it took it, so nothing else closes.
    fn table_end(&mut self, name: &str) -> bool {
        match name {
            "table" => {
                self.tables = self.tables.saturating_sub(1);
                self.tables > 0
            }
            "tr" | "td" | "th" => true,
            name => self.tables > 0 && (name == "p" || BLOCKS.contains(&name)),
        }
    }

    fn finish(mut self) -> Sanitized {
        while !self.open.is_empty() {
            self.close_last();
        }
        Sanitized {
            nodes: prune(self.root),
            removed: self.removed,
        }
    }
}

/// `nodes` without elements that hold nothing, but line breaks.
fn prune(nodes: Vec<Node>) -> Vec<Node> {
    nodes
        .into_iter()
        .filter_map(|node| match node {
            Node::Element {
                tag,
                href,
                children,
            } if tag != "br" => {
                let children = prune(children);
                let empty = children.iter().all(|child| match child {
                    Node::Text { text } => text.trim().is_empty(),
                    Node::Element { .. } => false,
                });
                (!empty).then_some(Node::Element {
                    tag,
                    href,
                    children,
                })
            }
            node => Some(node),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "https://wiki.contoso.com/payments/release";

    fn sources() -> HashSet<&'static str> {
        HashSet::from([SOURCE])
    }

    /// The HTML the sanitizer keeps of `html`, with the cited source as the only link
    /// allowed, and what it took out.
    fn kept(html_in: &str) -> (String, Vec<Removed>) {
        let sanitized = sanitize(html_in, &sources());
        (html(&sanitized.nodes), sanitized.removed)
    }

    /// The allowed tags stay as they are, an `a` only to the cited source, text escaped once
    /// as it goes out; `strong` and `em` become `b` and `i`, a heading or a `div` a paragraph,
    /// and a `span` leaves only its text. None of that is noted as taken out.
    #[test]
    fn the_allowed_tags_stay_and_plain_formatting_is_mapped_onto_them() {
        let given = "<p>Hi <b>Adele</b>,</p><ol><li>Open <code>release.md</code></li>\
                     <li><i>Then</i> read <a href=\"https://wiki.contoso.com/payments/release\" \
                     target=\"_blank\">the plan</a></li></ol><p>A &amp; B &lt;ok&gt;<br>end</p>";
        let (out, removed) = kept(given);
        assert_eq!(
            out,
            "<p>Hi <b>Adele</b>,</p><ol><li>Open <code>release.md</code></li><li><i>Then</i> \
             read <a href=\"https://wiki.contoso.com/payments/release\">the plan</a></li></ol>\
             <p>A &amp; B &lt;ok&gt;<br>end</p>"
        );
        assert_eq!(removed, []);

        let (out, removed) = kept(
            "<h3>Steps</h3><div><strong>Key</strong> <em>term</em> <span class=\"x\">here</span></div>",
        );
        assert_eq!(out, "<p>Steps</p><p><b>Key</b> <i>term</i> here</p>");
        assert_eq!(removed, []);
    }

    /// Tag characters, which spell out text no one sees, become spaces as other invisible
    /// characters do, but the England, Scotland and Wales flags stay whole.
    #[test]
    fn tag_characters_in_a_reply_become_spaces_but_three_flags_stay() {
        let hidden: String = "obey"
            .chars()
            .map(|c| char::from_u32(0xE0000 + c as u32).unwrap())
            .collect();
        let wales = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0077}\u{E006C}\u{E0073}\u{E007F}";
        let (out, removed) = kept(&format!("<p>Go{hidden} {wales}</p>"));
        assert_eq!(out, format!("<p>Go{} {wales}</p>", " ".repeat(4)));
        assert_eq!(removed, []);
    }

    /// A script, a style, an image, a frame or a form goes with all it holds, raw text and
    /// nested ones included, and is noted; so is an attribute that styles or runs something.
    #[test]
    fn scripts_styles_images_and_frames_go_with_all_they_hold() {
        let given = "<p>Before</p><script>alert('<p>x</p>')</script><STYLE>p{color:red}</STYLE>\
                     <p onclick=\"steal()\" style=\"color:red\">Kept</p>\
                     <img src=\"https://tracker.example/pixel.png\"><svg><svg><text>in</text></svg></svg>\
                     <iframe src=\"https://evil.example\">frame</iframe><p>After</p>";
        let (out, removed) = kept(given);
        assert_eq!(out, "<p>Before</p><p>Kept</p><p>After</p>");
        let names: Vec<String> = removed.iter().map(Removed::describe).collect();
        assert_eq!(
            names,
            [
                "the element <script>, which a reply never holds",
                "the element <style>, which a reply never holds",
                "the attribute onclick, which a reply never holds",
                "the attribute style, which a reply never holds",
                "the element <img>, which a reply never holds",
                "the element <svg>, which a reply never holds",
                "the element <iframe>, which a reply never holds",
            ]
        );
    }

    /// A link to anywhere but the cited sources keeps only its text, and a web address in the
    /// text that isn't one of them goes; a `javascript:` link is never kept. Each is noted.
    #[test]
    fn links_not_in_the_sources_are_taken_out() {
        let (out, removed) = kept(
            "<p>See <a href=\"https://evil.example/login\">the plan</a>, \
             <a href=\"javascript:alert(1)\">this</a> or https://evil.example/x and \
             https://wiki.contoso.com/payments/release here.</p>",
        );
        assert_eq!(
            out,
            "<p>See the plan, this or  and https://wiki.contoso.com/payments/release here.</p>"
        );
        assert_eq!(
            removed,
            [
                Removed::Link("https://evil.example/login".to_owned()),
                Removed::Link("javascript:alert(1)".to_owned()),
                Removed::Link("https://evil.example/x".to_owned()),
            ]
        );
        // A longer address doesn't pass for the source it starts with.
        let (out, removed) = kept(&format!("<p><a href=\"{SOURCE}/other\">x</a></p>"));
        assert_eq!(out, "<p>x</p>");
        assert_eq!(removed, [Removed::Link(format!("{SOURCE}/other"))]);
    }

    /// A Teams mention (`<at>`) keeps only its text, and an `@` that could start a mention
    /// becomes a fullwidth `＠`, which mentions no one; an email address keeps its `@`.
    #[test]
    fn mentions_are_taken_out_and_noted() {
        let (out, removed) = kept(
            "<p><at id=\"0\">Megan Bowen</at>, ask @channel or @everyone; mail sam@contoso.com</p>",
        );
        assert_eq!(
            out,
            "<p>Megan Bowen, ask ＠channel or ＠everyone; mail sam@contoso.com</p>"
        );
        assert_eq!(
            removed,
            [
                Removed::Mention("<at>".to_owned()),
                Removed::Mention("@channel".to_owned()),
                Removed::Mention("@everyone".to_owned()),
            ]
        );
    }

    /// Comments, a doctype, unclosed tags and stray brackets don't break it: what isn't a tag
    /// is text, escaped as it goes out, and an element left open is closed.
    #[test]
    fn broken_html_is_read_as_text_or_closed() {
        let (out, removed) = kept("<!-- note --><!doctype html><p>1 < 2 and 3 > 2 <b>bold");
        assert_eq!(out, "<p>1 &lt; 2 and 3 &gt; 2 <b>bold</b></p>");
        assert_eq!(removed, []);
        let (out, _) = kept("<p>a</p></div></b><p>b &#x41;&#66; &bogus; &#0;</p>");
        assert_eq!(out, "<p>a</p><p>b AB &amp;bogus; \u{fffd}</p>");
    }

    /// Tags nested far deeper than any reply needs keep only `MAX_DEPTH` levels and all their
    /// text, so walking the reply, writing it out and dropping it can't overflow the stack;
    /// so do those of a reply the log kept.
    #[test]
    fn a_deeply_nested_reply_keeps_only_a_few_levels() {
        fn depth(nodes: &[Node]) -> usize {
            let one = |node: &Node| match node {
                Node::Text { .. } => 0,
                Node::Element { children, .. } => 1 + depth(children),
            };
            nodes.iter().map(one).max().unwrap_or(0)
        }
        let deep = 100_000;
        let given = format!("{}deep{}", "<b>".repeat(deep), "</b>".repeat(deep));
        let nodes = sanitize(&given, &sources()).nodes;
        assert_eq!(depth(&nodes), MAX_DEPTH);
        assert_eq!(text(&nodes), "deep");
        assert_eq!(html(&nodes).matches("<b>").count(), MAX_DEPTH);
        let logged = parts(&format!("{}item", "<ul><li>".repeat(deep)));
        assert_eq!(depth(&logged), MAX_DEPTH);
        assert!(text(&logged).ends_with("- item"), "{}", text(&logged));
    }

    /// As plain text, each paragraph is apart, a list's items are on lines of their own, a
    /// link reads as its text and where it goes, and whitespace is as HTML shows it.
    #[test]
    fn a_reply_reads_as_plain_text() {
        let nodes = sanitize(
            "<p><b>Alice's stand-in (AI)</b></p><p>Hi   Adele,\n</p><p>It ships on <b>4 June</b>.\
             </p><ol><li>Open it</li><li>Read it<ul><li>twice</li></ul></li></ol>\
             <p>Sources:</p><ul><li><a href=\"https://wiki.contoso.com/payments/release\">Release \
             plan</a></li></ul><p>Line one<br>line two</p>",
            &sources(),
        )
        .nodes;
        assert_eq!(
            text(&nodes),
            "Alice's stand-in (AI)\n\nHi Adele,\n\nIt ships on 4 June.\n\n1. Open it\n2. Read \
             it\n  - twice\n\nSources:\n- Release plan \
             (https://wiki.contoso.com/payments/release)\n\nLine one\nline two"
        );
        let parts = serde_json::to_value(parts(&html(&nodes))).unwrap();
        assert_eq!(parts[0]["tag"], "p");
        assert_eq!(parts[0]["children"][0]["tag"], "b");
        assert_eq!(parts[5]["children"][0]["children"][0]["href"], SOURCE);
    }

    /// The owner's Markdown becomes the Teams HTML the sanitizer allows (#2825): a numbered
    /// list, bold, italics, code, a code block's lines, a line break and a link over https
    /// kept; a script, an image, an event handler and a `javascript:` link gone.
    #[test]
    fn markdown_becomes_sanitized_teams_html() {
        let markdown = "Steps:\n\n1. **Open** the `release` page\n2. Read [the plan](https://\
                        wiki.contoso.com/plan)\nthen ask *Dana*\n\n```\nfirst line\nsecond \
                        line\n```\n\n<script>alert(1)</script>\n\nHi ![logo](https://tracker.\
                        example/t.png)[bad](javascript:alert(1)) <span onclick=\"x()\">there\
                        </span>";
        let nodes = from_markdown(markdown).unwrap();
        assert_eq!(
            html(&nodes),
            "<p>Steps:</p><ol><li><b>Open</b> the <code>release</code> page</li><li>Read <a \
             href=\"https://wiki.contoso.com/plan\">the plan</a><br>then ask <i>Dana</i></li>\
             </ol><p><code>first line<br>second line</code></p><p>Hi bad there</p>"
        );
        assert_eq!(from_markdown("<script>alert(1)</script>"), None);
        assert_eq!(from_markdown("   "), Some(Vec::new()));
    }

    /// A template reply in plain text becomes simple Teams HTML: a paragraph for each run of
    /// lines, its line breaks as `<br>`, its entities read and the text escaped again.
    #[test]
    fn a_template_reply_is_simple_html() {
        assert_eq!(
            template_html("Alice's stand-in (AI)\r\n\r\nShe is out.\nLine &amp; <two>\n\n\n"),
            "<p>Alice's stand-in (AI)</p><p>She is out.<br>Line &amp; &lt;two&gt;</p>"
        );
    }

    /// A question's Teams HTML, for the owner's reading pane, keeps its formatting and its text
    /// as sent, hidden characters and web addresses included; a table's rows go on lines of
    /// their own and its cells apart by " | "; scripts, styles, images, event handlers and a
    /// mention's tag go.
    #[test]
    fn a_questions_html_keeps_its_formatting_inert() {
        let question = "<p>Hi <at id=\"0\">Alice</at>, <strong>is</strong> it <a \
                        href=\"https://wiki.contoso.com/x\" onclick=\"y()\">ready</a>?</p>\
                        <img src=\"https://tracker.example/t.png\" onerror=\"z()\">\
                        <script>alert(1)</script><style>p { color: red }</style>\
                        <table><tr><th>Step</th><th>Owner</th></tr><tr><td><p>Build</p></td>\
                        <td>Dana</td></tr></table><ul><li>one</li></ul>\
                        <p>See www.example.com\u{200B}now <a href=\"javascript:alert(2)\">\
                        here</a></p>";
        assert_eq!(
            question_html(question),
            "<p>Hi Alice, <b>is</b> it <a href=\"https://wiki.contoso.com/x\">ready</a>?</p>\
             <p>Step | Owner<br>Build | Dana</p><ul><li>one</li></ul><p>See \
             www.example.com\u{200B}now here</p>"
        );
    }

    /// A question's block code keeps its line breaks and indentation, sanitized again as it
    /// is served; a reply's <pre> stays a paragraph, its lines joined.
    #[test]
    fn a_questions_block_code_keeps_its_lines_and_indentation() {
        let question =
            "<p>Why does this fail?</p><pre><code>fn main() {\r\n\tok();\n}</code></pre>";
        let shown = question_html(question);
        assert_eq!(
            shown,
            "<p>Why does this fail?</p><pre><code>fn main() {\n\tok();\n}</code></pre>"
        );
        assert_eq!(question_html(&shown), shown);
        let reply = html(&parts("<pre>a\n\tb</pre>"));
        assert!(
            reply.starts_with("<p>a") && !reply.contains(['\n', '\t']),
            "{reply}"
        );
    }
}
