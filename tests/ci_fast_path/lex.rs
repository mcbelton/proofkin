//! The words of a Rust or JavaScript file: names, strings and punctuation, without comments,
//! each bracket with its partner.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A name, a keyword or a number.
    Word,
    /// A string, with its quotes and prefix.
    Text,
    /// The text of a template between its `${}`s.
    Chunk,
    Punct,
    /// A character, a lifetime or a regular expression: nothing the scan follows.
    Other,
}

#[derive(Clone, Copy)]
pub struct Token {
    pub kind: Kind,
    pub start: u32,
    pub end: u32,
    /// For a bracket, its partner's index.
    pub pair: u32,
}

pub struct Lexed {
    pub text: String,
    pub tokens: Vec<Token>,
}

impl Lexed {
    pub fn word(&self, at: usize) -> &str {
        let token = &self.tokens[at];
        &self.text[token.start as usize..token.end as usize]
    }

    /// What the string or chunk at `at` says.
    pub fn string(&self, at: usize) -> String {
        let raw = self.word(at);
        if self.tokens[at].kind == Kind::Chunk {
            return raw.to_owned();
        }
        let body = raw.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let hashes = body.len() - body.trim_start_matches('#').len();
        let is_raw = raw.starts_with('r') || raw.starts_with("br");
        let body = &body[hashes + 1..body.len() - hashes - 1];
        if is_raw || !body.contains('\\') {
            return body.to_owned();
        }
        let mut said = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                said.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => said.push('\n'),
                Some('\n') => {
                    let rest = chars.as_str().trim_start();
                    chars = rest.chars();
                }
                Some(c) => said.push(c),
                None => {}
            }
        }
        said
    }

    pub fn line(&self, at: usize) -> usize {
        let start = self.tokens[at].start as usize;
        self.text[..start].matches('\n').count() + 1
    }
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    script: bool,
    tokens: Vec<Token>,
    open: Vec<usize>,
}

pub fn lex(text: String, script: bool) -> Lexed {
    let mut lexer = Lexer {
        text: &text,
        bytes: text.as_bytes(),
        at: 0,
        script,
        tokens: Vec::with_capacity(text.len() / 4),
        open: Vec::new(),
    };
    lexer.until_closed(false);
    let tokens = lexer.tokens;
    Lexed { text, tokens }
}

const PAIRS: [&[u8]; 12] = [
    b"::", b"=>", b"==", b"!=", b"<=", b">=", b"->", b"&&", b"||", b"..", b"?.", b"??",
];

fn is_word(byte: u8) -> bool {
    byte == b'_' || byte == b'$' || byte >= 128 || byte.is_ascii_alphanumeric()
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> u8 {
        self.bytes.get(self.at + ahead).copied().unwrap_or(0)
    }

    fn token(&mut self, kind: Kind, start: usize) {
        self.tokens.push(Token {
            kind,
            start: start as u32,
            end: self.at as u32,
            pair: u32::MAX,
        });
    }

    fn opened(&mut self) {
        self.open.push(self.tokens.len() - 1);
    }

    fn closed(&mut self) {
        let close = self.tokens.len() - 1;
        if let Some(open) = self.open.pop() {
            self.tokens[open].pair = close as u32;
            self.tokens[close].pair = open as u32;
        }
    }

    /// Goes past the next `end`, or to the end of the text.
    fn past(&mut self, end: &str) {
        self.at = self.text[self.at..]
            .find(end)
            .map_or(self.text.len(), |found| self.at + found + end.len());
    }

    /// Past a string's closing `quote`, minding escapes.
    fn quoted(&mut self, quote: u8) {
        self.at += 1;
        while self.at < self.bytes.len() && self.peek(0) != quote {
            self.at += if self.peek(0) == b'\\' { 2 } else { 1 };
        }
        self.at = (self.at + 1).min(self.bytes.len());
    }

    /// Lexes to the end, or for a template's `${` to the `}` that closes it.
    fn until_closed(&mut self, in_template: bool) {
        let depth = self.open.len();
        while self.at < self.bytes.len() {
            let start = self.at;
            let byte = self.peek(0);
            match byte {
                b' ' | b'\n' | b'\t' | b'\r' => self.at += 1,
                b'/' if self.peek(1) == b'/' => self.past("\n"),
                b'/' if self.peek(1) == b'*' => self.comment(),
                b'"' => {
                    self.quoted(b'"');
                    self.token(Kind::Text, start);
                }
                b'\'' if self.script => {
                    self.quoted(b'\'');
                    self.token(Kind::Text, start);
                }
                b'\'' => self.character(),
                b'`' if self.script => self.template(),
                b'/' if self.script && self.regex_may_start() => self.regex(),
                _ if is_word(byte) => self.word_or_raw(),
                b'}' if in_template && self.open.len() == depth => return,
                _ => self.punct(),
            }
        }
    }

    fn comment(&mut self) {
        self.at += 2;
        if self.script {
            return self.past("*/");
        }
        // Rust's nest.
        let mut depth = 1;
        while depth > 0 && self.at < self.bytes.len() {
            match (self.peek(0), self.peek(1)) {
                (b'*', b'/') => {
                    depth -= 1;
                    self.at += 2;
                }
                (b'/', b'*') => {
                    depth += 1;
                    self.at += 2;
                }
                _ => self.at += 1,
            }
        }
    }

    fn character(&mut self) {
        let start = self.at;
        let mut chars = self.text[self.at + 1..].chars();
        let first = chars.next().unwrap_or(' ');
        if first == '\\' {
            self.quoted(b'\'');
        } else if chars.next() == Some('\'') {
            self.at += first.len_utf8() + 2;
        } else {
            self.at += 1;
            while is_word(self.peek(0)) {
                self.at += 1;
            }
        }
        self.token(Kind::Other, start);
    }

    fn word_or_raw(&mut self) {
        let start = self.at;
        while self.at < self.bytes.len() && is_word(self.bytes[self.at]) {
            self.at += 1;
        }
        let word = &self.text[start..self.at];
        if !self.script && self.at - start <= 2 {
            let raw = ["r", "br", "cr"].contains(&word);
            let hashes = self.bytes[self.at..]
                .iter()
                .take_while(|&&byte| byte == b'#')
                .count();
            if raw && self.peek(hashes) == b'"' {
                self.at += hashes + 1;
                self.past(&format!("\"{}", "#".repeat(hashes)));
                return self.token(Kind::Text, start);
            }
            if ["b", "c"].contains(&word) && self.peek(0) == b'"' {
                self.quoted(b'"');
                return self.token(Kind::Text, start);
            }
            if word == "b" && self.peek(0) == b'\'' {
                return self.character();
            }
        }
        self.token(Kind::Word, start);
    }

    fn template(&mut self) {
        self.at += 1;
        self.token(Kind::Punct, self.at - 1);
        self.opened();
        let mut start = self.at;
        while self.at < self.bytes.len() {
            match (self.peek(0), self.peek(1)) {
                (b'`', _) => break,
                (b'\\', _) => self.at += 2,
                (b'$', b'{') => {
                    self.token(Kind::Chunk, start);
                    let open = self.at;
                    self.at += 2;
                    self.token(Kind::Punct, open);
                    self.opened();
                    self.until_closed(true);
                    let close = self.at;
                    self.at += 1;
                    self.token(Kind::Punct, close);
                    self.closed();
                    start = self.at;
                }
                _ => self.at += 1,
            }
        }
        self.at = self.at.min(self.bytes.len());
        self.token(Kind::Chunk, start);
        let close = self.at;
        self.at = (self.at + 1).min(self.bytes.len());
        self.token(Kind::Punct, close);
        self.closed();
    }

    /// Whether a `/` here starts a regular expression: after a value it divides.
    fn regex_may_start(&self) -> bool {
        let Some(last) = self.tokens.last() else {
            return true;
        };
        let word = &self.text[last.start as usize..last.end as usize];
        match last.kind {
            Kind::Word => ["return", "typeof", "case", "of", "in"].contains(&word),
            Kind::Punct => ![")", "]", "}", "`"].contains(&word),
            _ => false,
        }
    }

    fn regex(&mut self) {
        let start = self.at;
        let mut in_class = false;
        self.at += 1;
        while self.at < self.bytes.len() && (in_class || self.peek(0) != b'/') {
            match self.peek(0) {
                b'\\' => self.at += 1,
                b'[' => in_class = true,
                b']' => in_class = false,
                _ => {}
            }
            self.at += 1;
        }
        self.at += 1;
        while is_word(self.peek(0)) {
            self.at += 1;
        }
        self.at = self.at.min(self.bytes.len());
        self.token(Kind::Other, start);
    }

    fn punct(&mut self) {
        let start = self.at;
        let two = self.bytes.get(start..start + 2).unwrap_or(&[]);
        if self.bytes[start..].starts_with(b"...") {
            self.at += 3;
        } else if PAIRS.contains(&two) {
            self.at += 2;
        } else {
            self.at += 1;
        }
        self.token(Kind::Punct, start);
        match self.bytes[start] {
            b'(' | b'[' | b'{' => self.opened(),
            b')' | b']' | b'}' => self.closed(),
            _ => {}
        }
    }
}
