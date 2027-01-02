//! Reads a project folder's TOML file. What the tool that owns the file would refuse (a key set
//! twice, a value that is none, a string without an end) is refused here too, so that no version
//! is taken from it. What TOML 1.1 adds to 1.0 is taken, as some of those tools do.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

/// How deep the values of a file may nest, and how many parts a key may have.
const MAX_NESTING: usize = 32;

/// A table of a TOML file; the file itself is one.
#[derive(Debug, Default)]
pub(super) struct Table {
    made: Made,
    nodes: BTreeMap<String, Node>,
}

/// What made a table, which decides what may still add to it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Made {
    /// Its own header: no second one may.
    #[default]
    Header,
    /// The header of a table in it: its own may follow.
    Above,
    /// A key with dots: only more of those may, and the headers of tables in it.
    Dots,
    /// Braces: nothing may.
    Braces,
}

#[derive(Debug)]
enum Node {
    Text(String),
    /// A number, a date or a truth value.
    Other,
    List(Vec<Node>),
    /// What `[[name]]` adds to.
    Tables(Vec<Table>),
    Table(Table),
}

impl Table {
    /// None when `text` isn't TOML.
    pub(super) fn of(text: &str) -> Option<Self> {
        let mut root = Self::default();
        let mut table = &mut root;
        let mut text = Reader(text);
        loop {
            text.blank();
            if text.0.is_empty() {
                break;
            }
            if text.take("[") {
                let list = text.take("[");
                let key = text.key()?;
                text.must(if list { "]]" } else { "]" })?;
                table = root.header(&key, list)?;
            } else {
                text.setting(table, 0)?;
            }
            text.line_end()?;
        }
        Some(root)
    }

    /// The string at `key`. None when something else is there, a list too.
    pub(super) fn get(&self, key: &[&str]) -> Option<String> {
        self.find(key, false)
    }

    /// The string at `key`, or the first one of a list there.
    pub(super) fn first(&self, key: &[&str]) -> Option<String> {
        self.find(key, true)
    }

    fn find(&self, key: &[&str], lists: bool) -> Option<String> {
        let (name, rest) = key.split_first()?;
        self.nodes.get(*name)?.find(rest, lists)
    }

    fn made(made: Made) -> Self {
        Self {
            made,
            ..Self::default()
        }
    }

    /// The table that the header `key` starts.
    fn header(&mut self, key: &[String], list: bool) -> Option<&mut Self> {
        let (last, above) = key.split_last()?;
        let new = || Node::Table(Self::made(Made::Above));
        let mut table = self;
        for name in above {
            table = match table.nodes.entry(name.clone()).or_insert_with(new) {
                Node::Table(table) if table.made != Made::Braces => table,
                Node::Tables(tables) => tables.last_mut()?,
                _ => return None,
            };
        }
        let node = table.nodes.entry(last.clone());
        if list {
            let Node::Tables(tables) = node.or_insert_with(|| Node::Tables(Vec::new())) else {
                return None;
            };
            tables.push(Self::default());
            return tables.last_mut();
        }
        match node.or_insert_with(new) {
            Node::Table(table) if table.made == Made::Above => {
                table.made = Made::Header;
                Some(table)
            }
            _ => None,
        }
    }

    fn set(&mut self, key: &[String], value: Node) -> Option<()> {
        let (last, above) = key.split_last()?;
        let mut table = self;
        for name in above {
            let node = table.nodes.entry(name.clone());
            table = match node.or_insert_with(|| Node::Table(Self::made(Made::Dots))) {
                Node::Table(table) if table.made == Made::Dots => table,
                _ => return None,
            };
        }
        let before = table.nodes.insert(last.clone(), value);
        before.is_none().then_some(())
    }
}

impl Node {
    fn find(&self, key: &[&str], lists: bool) -> Option<String> {
        match self {
            Self::Text(text) => key.is_empty().then(|| text.clone()),
            Self::Table(table) => table.find(key, lists),
            Self::List(nodes) if lists => nodes.iter().find_map(|node| node.find(key, lists)),
            Self::Tables(tables) if lists => tables.iter().find_map(|t| t.find(key, lists)),
            Self::Other | Self::List(_) | Self::Tables(_) => None,
        }
    }
}

/// What is left to read.
struct Reader<'t>(&'t str);

impl<'t> Reader<'t> {
    fn take(&mut self, mark: &str) -> bool {
        let rest = self.0.strip_prefix(mark);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    fn must(&mut self, mark: &str) -> Option<()> {
        self.take(mark).then_some(())
    }

    fn next(&mut self) -> Option<char> {
        let c = self.0.chars().next()?;
        self.0 = &self.0[c.len_utf8()..];
        Some(c)
    }

    /// The characters up to the first that isn't `one`.
    fn run(&mut self, one: impl Fn(char) -> bool) -> &'t str {
        let end = self.0.find(|c| !one(c)).unwrap_or(self.0.len());
        let (run, rest) = self.0.split_at(end);
        self.0 = rest;
        run
    }

    fn spaces(&mut self) {
        self.run(|c| matches!(c, ' ' | '\t'));
    }

    fn newline(&mut self) -> bool {
        self.take("\n") || self.take("\r\n")
    }

    fn comment(&mut self) {
        self.spaces();
        if self.take("#") {
            self.run(in_line);
        }
    }

    /// Passes over empty lines and comments.
    fn blank(&mut self) {
        self.comment();
        while self.newline() {
            self.comment();
        }
    }

    fn line_end(&mut self) -> Option<()> {
        self.comment();
        (self.0.is_empty() || self.newline()).then_some(())
    }

    /// Reads `key = value` into `table`.
    fn setting(&mut self, table: &mut Table, depth: usize) -> Option<()> {
        let key = self.key()?;
        self.must("=")?;
        self.spaces();
        let value = self.value(depth)?;
        table.set(&key, value)
    }

    /// The parts of a key, with the spaces around it.
    fn key(&mut self) -> Option<Vec<String>> {
        let mut key = Vec::new();
        while key.len() < MAX_NESTING {
            self.spaces();
            key.push(if self.0.starts_with(['"', '\'']) {
                self.string(false)?
            } else {
                let name = self.run(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
                (!name.is_empty()).then(|| name.to_owned())?
            });
            self.spaces();
            if !self.take(".") {
                return Some(key);
            }
        }
        None
    }

    fn value(&mut self, depth: usize) -> Option<Node> {
        if self.0.starts_with(['"', '\'']) {
            return self.string(true).map(Node::Text);
        }
        if !self.0.starts_with(['[', '{']) {
            return self.plain();
        }
        if depth == MAX_NESTING {
            return None;
        }
        if self.take("[") {
            let mut nodes = Vec::new();
            self.items("]", |text| {
                nodes.push(text.value(depth + 1)?);
                Some(())
            })?;
            return Some(Node::List(nodes));
        }
        self.take("{");
        let mut table = Table::made(Made::Braces);
        self.items("}", |text| text.setting(&mut table, depth + 1))?;
        Some(Node::Table(table))
    }

    /// Reads each of the items up to `end`, which have commas between them.
    fn items(&mut self, end: &str, mut item: impl FnMut(&mut Self) -> Option<()>) -> Option<()> {
        loop {
            self.blank();
            if self.take(end) {
                return Some(());
            }
            item(self)?;
            self.blank();
            if !self.take(",") {
                return self.must(end);
            }
        }
    }

    /// A string; one in three quotes only where `long` ones may be.
    fn string(&mut self, long: bool) -> Option<String> {
        let quotes = ["\"\"\"", "'''", "\"", "'"].into_iter();
        let mut quotes = quotes.filter(|quote| long || quote.len() == 1);
        let quote = quotes.find(|quote| self.take(quote))?;
        let (long, escapes) = (quote.len() == 3, quote.starts_with('"'));
        if long {
            self.newline();
        }
        let mut text = String::new();
        loop {
            if self.take(quote) {
                // Up to two quotes before the three that end it are its own.
                for _ in 0..2 {
                    if long && self.take(&quote[..1]) {
                        text.push_str(&quote[..1]);
                    }
                }
                return Some(text);
            }
            if long && self.newline() {
                text.push('\n');
            } else if escapes && self.take("\\") {
                if !(long && self.joined()) {
                    text.push(self.escaped()?);
                }
            } else {
                text.push(self.next().filter(|c| in_line(*c))?);
            }
        }
    }

    /// Whether the line ends here, after a backslash: that joins it with what comes after the
    /// empty space below it.
    fn joined(&mut self) -> bool {
        let mut after = Reader(self.0);
        after.spaces();
        let joined = after.newline();
        if joined {
            after.spaces();
            while after.newline() {
                after.spaces();
            }
            self.0 = after.0;
        }
        joined
    }

    /// The character that the escape after a backslash stands for.
    fn escaped(&mut self) -> Option<char> {
        let digits = match self.next()? {
            'b' => return Some('\u{8}'),
            't' => return Some('\t'),
            'n' => return Some('\n'),
            'f' => return Some('\u{c}'),
            'r' => return Some('\r'),
            'e' => return Some('\u{1b}'),
            c @ ('"' | '\\') => return Some(c),
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => return None,
        };
        let code = self.0.get(..digits)?;
        self.0 = &self.0[digits..];
        // `from_str_radix` takes a sign too.
        let hex = code.bytes().all(|b| b.is_ascii_hexdigit());
        let code = u32::from_str_radix(code, 16).ok().filter(|_| hex)?;
        char::from_u32(code)
    }

    /// A number, a date or a truth value.
    fn plain(&mut self) -> Option<Node> {
        static PLAIN: LazyLock<Regex> = LazyLock::new(|| {
            let time = r"([01][0-9]|2[0-3]):[0-5][0-9](:([0-5][0-9]|60)(\.[0-9]+)?)?";
            let offset = r"([Zz]|[+-]([01][0-9]|2[0-3]):[0-5][0-9])";
            let whole = r"[+-]?(0|[1-9](_?[0-9])*)";
            let digits = r"[0-9](_?[0-9])*";
            Regex::new(&format!(
                r"(?x)^(
                    (?<date>[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}) ([Tt\ ]{time}{offset}?)?
                    | {time}
                    | 0x[0-9A-Fa-f](_?[0-9A-Fa-f])* | 0o[0-7](_?[0-7])* | 0b[01](_?[01])*
                    | {whole}(\.{digits})?([Ee][+-]?{digits})?
                    | [+-]?(inf|nan)
                    | true | false
                )"
            ))
            .expect("valid regex")
        });
        let found = PLAIN.captures(self.0)?;
        if let Some(date) = found.name("date") {
            NaiveDate::parse_from_str(date.as_str(), "%Y-%m-%d").ok()?;
        }
        self.0 = &self.0[found[0].len()..];
        // What goes on after it is no value: `1.2.3`, `truest`.
        let ends = |c: char| c.is_ascii_whitespace() || matches!(c, ',' | ']' | '}' | '#');
        (self.0.is_empty() || self.0.starts_with(ends)).then_some(Node::Other)
    }
}

/// Whether `c` may be in a comment or a string as itself, other than as the end of a line.
fn in_line(c: char) -> bool {
    c == '\t' || !c.is_ascii_control()
}
