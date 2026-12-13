//! A PDF's text, for a document attached to a message ([`super`]), read with lopdf within
//! bounds. lopdf's own loading reads the file again from its start for each entry of its
//! cross-reference tables, reads another object for a stream's length while it parses the
//! stream (so a chain of them recurses as deep as it is long), parses an object stream's
//! objects wherever its index says, however often, and unpacks streams without limits; its
//! text extraction walks the whole page tree for each page and lists every code of a font's
//! character map. So a hostile PDF of a few kilobytes could take the agent's memory, time or
//! stack. The file is read here within bounds instead:
//! - its objects are found as a repair tool finds them (`12 0 obj`, see [`object_starts`]),
//!   and lopdf parses each on its own, from where it starts to where the next one does,
//!   following no reference ([`load`]); a stream whose length is another object gets it here,
//!   one level deep;
//! - object streams are unpacked within [`MAX_UNPACKED`] for the whole file, and each object
//!   in one is parsed once, from its own part of it ([`packed_objects`]);
//! - a page at a time, until there is more text than a model gets, the page's content and its
//!   fonts' ToUnicode maps are unpacked, and lopdf reads its text through a page tree of that
//!   page alone. Every other stream (pictures, embedded fonts) stays unread.
//!
//! What lopdf makes of the file is bounded too: [`MAX_OBJECTS`] objects and [`MAX_TOKENS`]
//! tokens parsed outside streams, and for the pages read [`MAX_PAGE_PARTS`] fonts and content
//! streams looked through, [`MAX_CONTENT_READ`] of content and [`MAX_MAP_READ`] character map
//! codes listed. A page with more than [`MAX_PAGE_CONTENT`] of content holds drawings and is
//! left out, as is a font whose map has more than [`MAX_MAP_CODES`] codes. A file nested more
//! than [`MAX_NESTING`] levels deep, with a page more than [`MAX_TREE_DEPTH`] levels below its
//! parents, or encrypted, is refused. The reading runs in a thread of its own, with a large
//! stack and a time limit, so a file that makes lopdf panic is refused rather than take the
//! agent down.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::ops::Range;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use lopdf::xref::XrefEntry;
use lopdf::{Dictionary, Document, Object, ObjectId, ObjectStream, Reader, Stream, dictionary};

/// The most a PDF's streams may unpack to, in all (64 MB).
pub(super) const MAX_UNPACKED: usize = 64 * 1024 * 1024;
/// The deepest arrays and dictionaries may nest; real files seldom pass 10.
const MAX_NESTING: usize = 100;
/// The most objects a PDF may hold, stored on their own or packed.
const MAX_OBJECTS: usize = 1_000_000;
/// The most tokens lopdf may parse outside streams, in all: it makes an object of each.
const MAX_TOKENS: usize = 4_000_000;
/// The furthest a page may be below its parents; real page trees seldom pass 10 levels.
const MAX_TREE_DEPTH: usize = 64;
/// The most fonts and content streams lopdf may look through for the pages it reads, in all.
const MAX_PAGE_PARTS: usize = 1_000_000;
/// The most content a page may have to be read (4 MB): a page with more holds drawings.
const MAX_PAGE_CONTENT: usize = 4 * 1024 * 1024;
/// The most page content lopdf may read, in all (64 MB).
const MAX_CONTENT_READ: usize = 64 * 1024 * 1024;
/// The most codes a font's ToUnicode map may map to be read; two-byte codes are 65,536.
const MAX_MAP_CODES: u64 = 1 << 18;
/// The most character map codes lopdf may list for the pages it reads, in all: it lists a
/// font's again for each page that uses it.
const MAX_MAP_READ: u64 = 1 << 25;
/// The longest literal string the nesting check skips; a longer one isn't taken as a string.
const MAX_STRING: usize = 64 * 1024;
/// The reading thread's stack, reserved rather than used.
const STACK_BYTES: usize = 256 * 1024 * 1024;
/// How long a PDF may take to read.
const TIME_LIMIT: Duration = Duration::from_secs(30);

/// What a PDF may take.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Bytes its streams may unpack to, in all.
    unpacked: usize,
    /// Characters of text after which no more pages are read.
    chars: usize,
}

/// Why a PDF isn't read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refusal {
    TooBig,
    TooDeep,
    /// It holds more of what this names than a PDF is read within.
    TooMany(&'static str),
    Encrypted,
    Damaged,
}

impl Refusal {
    /// In words, after the document's name.
    fn say(&self, limits: Limits) -> String {
        match self {
            Self::TooBig => format!(
                "unpacks to more than {} MB, so it isn't read",
                limits.unpacked / (1024 * 1024)
            ),
            Self::TooDeep => format!("nests more than {MAX_NESTING} levels deep, so it isn't read"),
            Self::TooMany(what) => {
                format!("holds more {what} than Proofkin reads in a PDF, so it isn't read")
            }
            Self::Encrypted => "is an encrypted PDF: save it without a password or restrictions \
                                and attach it again"
                .to_owned(),
            Self::Damaged => "can't be read as a PDF: it is damaged".to_owned(),
        }
    }
}

/// The text of the PDF `data`, page by page, and whether pages were left unread because it
/// already had more than `max_chars` characters. Refused, in words that follow the document's
/// name, when it can't be read within bounds.
pub(super) fn text(data: &[u8], max_chars: usize) -> Result<(String, bool)> {
    text_within(
        data,
        Limits {
            unpacked: MAX_UNPACKED,
            chars: max_chars,
        },
    )
}

fn text_within(data: &[u8], limits: Limits) -> Result<(String, bool)> {
    let data = data.to_vec();
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("pdf-text".to_owned())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            // The receiver is gone only once the time is up, when the result is of no use.
            let _ = sender.send(read(&data, limits));
        })
        .map_err(|e| anyhow!("can't be read now: {e}"))?;
    match receiver.recv_timeout(TIME_LIMIT) {
        Ok(Ok(read)) => Ok(read),
        Ok(Err(refusal)) => bail!(refusal.say(limits)),
        Err(RecvTimeoutError::Timeout) => bail!(
            "took longer than {} seconds to read, so it isn't read",
            TIME_LIMIT.as_secs()
        ),
        // lopdf panicked.
        Err(RecvTimeoutError::Disconnected) => bail!(Refusal::Damaged.say(limits)),
    }
}

fn read(pdf: &[u8], limits: Limits) -> Result<(String, bool), Refusal> {
    if nesting(pdf) > MAX_NESTING {
        return Err(Refusal::TooDeep);
    }
    if names(pdf).any(|(name, _)| name == b"Encrypt") {
        return Err(Refusal::Encrypted);
    }
    let mut budget = Budget(limits.unpacked);
    let mut document = load(pdf, &mut budget)?;
    extract(&mut document, &mut budget, limits.chars)
}

/// How many more bytes a PDF's streams may unpack to.
#[derive(Debug, Clone, Copy)]
struct Budget(usize);

impl Budget {
    fn take(&mut self, bytes: usize) -> Result<(), Refusal> {
        self.0 = self.0.checked_sub(bytes).ok_or(Refusal::TooBig)?;
        Ok(())
    }
}

/// The document in `pdf`. lopdf parses each indirect object on its own, from where it starts
/// to where the next one does (see [`object_starts`]), so no part of the file is parsed twice,
/// and with only that object in its reader's table, so the parse follows no reference; the
/// latest of an object wins, as a file's updates have it. A stream whose length is another
/// object gets its content here, one level deep. Object streams are unpacked within `budget`
/// and each object in them parsed once ([`packed_objects`]); an object stored on its own wins
/// over a packed one, as lopdf has it. Its catalog is the one its last trailer names
/// ([`catalog`]).
fn load(pdf: &[u8], budget: &mut Budget) -> Result<Document, Refusal> {
    let starts = object_starts(pdf);
    if starts.len() > MAX_OBJECTS {
        return Err(Refusal::TooMany("objects"));
    }
    let mut tokens = 0;
    let mut document = Document::new();
    let mut spans = BTreeMap::new();
    for (at, &(start, id)) in starts.iter().enumerate() {
        let end = starts.get(at + 1).map_or(pdf.len(), |&(next, _)| next);
        let bytes = &pdf[start..end];
        tokens += tokens_of(bytes);
        if tokens > MAX_TOKENS {
            return Err(Refusal::TooMany("objects"));
        }
        if let Some(object) = parse_object(bytes, id) {
            document.objects.insert(id, object);
            spans.insert(id, start..end);
        }
    }
    let lengths: Vec<(ObjectId, Range<usize>)> = document
        .objects
        .iter()
        .filter_map(|(id, object)| {
            let Object::Stream(stream) = object else {
                return None;
            };
            // lopdf left it without content: its length is another object's.
            let at = stream.start_position?;
            let length = stream
                .dict
                .get(b"Length")
                .and_then(Object::as_reference)
                .ok()?;
            let length = usize::try_from(document.objects.get(&length)?.as_i64().ok()?).ok()?;
            let span = spans.get(id)?;
            let from = span.start.checked_add(at)?;
            let to = from.checked_add(length)?;
            (to <= span.end).then_some((*id, from..to))
        })
        .collect();
    for (id, range) in lengths {
        if let Some(Object::Stream(stream)) = document.objects.get_mut(&id) {
            stream.set_content(pdf[range].to_vec());
        }
    }
    let packed: Vec<ObjectId> = document
        .objects
        .iter()
        .filter(|(_, object)| {
            matches!(object, Object::Stream(stream) if stream.dict.has_type(b"ObjStm"))
        })
        .map(|(id, _)| *id)
        .collect();
    let mut unpacked = BTreeMap::new();
    for id in packed {
        let Some(Object::Stream(stream)) = document.objects.get(&id) else {
            continue;
        };
        let content = match unpack(stream, budget)? {
            Some(content) => content,
            None => stream.content.clone(),
        };
        if nesting(&content) > MAX_NESTING {
            return Err(Refusal::TooDeep);
        }
        unpacked.extend(packed_objects(&stream.dict, &content, &mut tokens)?);
        if document.objects.len() + unpacked.len() > MAX_OBJECTS {
            return Err(Refusal::TooMany("objects"));
        }
    }
    for (id, object) in unpacked {
        document.objects.entry(id).or_insert(object);
    }
    let root = catalog(pdf, &document).ok_or(Refusal::Damaged)?;
    document.trailer.set("Root", root);
    Ok(document)
}

/// Object `id` as lopdf parses it from `bytes`, which start with it; none when they don't.
/// Only it is in the reader's table, so lopdf reads no other object while it parses it: a
/// stream whose length is another object's is left without its content.
fn parse_object(bytes: &[u8], id: ObjectId) -> Option<Object> {
    let mut document = Document::new();
    document.reference_table.insert(
        id.0,
        XrefEntry::Normal {
            offset: 0,
            generation: id.1,
        },
    );
    Reader {
        buffer: bytes,
        document,
        encryption_state: None,
        raw_objects: BTreeMap::new(),
        password: None,
        // lopdf's default, lenient parsing (0.38 had no strict mode); get_object never reads it.
        strict: false,
    }
    .get_object(id, &mut HashSet::new())
    .ok()
}

/// Where each indirect object of `pdf` starts (`12 0 obj`), in order, with its id, found as a
/// repair tool finds them: not through the file's cross-reference tables, whose entries a
/// hostile file can make as many and point where it likes.
fn object_starts(pdf: &[u8]) -> Vec<(usize, ObjectId)> {
    let mut starts = Vec::new();
    let mut from = 0;
    while let Some(at) = find(pdf, b"obj", from) {
        from = at + 3;
        if pdf
            .get(from)
            .is_some_and(|b| !is_white(*b) && !is_delimiter(*b))
        {
            continue;
        }
        starts.extend(object_header(pdf, at));
    }
    starts
}

/// Where the object whose `obj` keyword is at `at` in `pdf` starts, and its id: a number, white
/// space, a generation and white space before the keyword, after white space, a delimiter or
/// the start of the file.
fn object_header(pdf: &[u8], at: usize) -> Option<(usize, ObjectId)> {
    // Where a run of bytes `take` takes, of at most `most`, before `end` starts.
    let back = |end: usize, take: fn(&u8) -> bool, most: usize| {
        let run = pdf[..end]
            .iter()
            .rev()
            .take(most + 1)
            .take_while(|b| take(b))
            .count();
        (run <= most).then_some(end - run)
    };
    let generation_end = back(at, |b| is_white(*b), 64)?;
    let generation_start = back(generation_end, u8::is_ascii_digit, 5)?;
    let number_end = back(generation_start, |b| is_white(*b), 64)?;
    let number_start = back(number_end, u8::is_ascii_digit, 10)?;
    if generation_start == generation_end
        || number_end == generation_start
        || number_start == number_end
        || (number_start > 0
            && !is_white(pdf[number_start - 1])
            && !is_delimiter(pdf[number_start - 1]))
    {
        return None;
    }
    let number = std::str::from_utf8(&pdf[number_start..number_end])
        .ok()?
        .parse()
        .ok()?;
    let generation = std::str::from_utf8(&pdf[generation_start..generation_end])
        .ok()?
        .parse()
        .ok()?;
    Some((number_start, (number, generation)))
}

/// The objects object stream `dict` packs in `content`, unpacked: each parsed once, from where
/// its index says it starts to where the next one does, so an index that lists a place twice,
/// or one inside another object, has no part parsed twice. Their tokens count in `tokens`.
fn packed_objects(
    dict: &Dictionary,
    content: &[u8],
    tokens: &mut usize,
) -> Result<Vec<(ObjectId, Object)>, Refusal> {
    let first = dict
        .get(b"First")
        .and_then(Object::as_i64)
        .ok()
        .and_then(|first| usize::try_from(first).ok());
    let Some(index) = first.and_then(|first| content.get(..first)) else {
        return Ok(Vec::new());
    };
    let mut numbers = index
        .split(|b| is_white(*b))
        .filter(|number| !number.is_empty())
        .map(|number| std::str::from_utf8(number).ok()?.parse::<u64>().ok());
    let mut places = Vec::new();
    while let (Some(id), Some(at)) = (numbers.next(), numbers.next()) {
        let id = id.and_then(|id| u32::try_from(id).ok());
        let at = at
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| at.checked_add(index.len()))
            .filter(|at| *at < content.len());
        if let (Some(id), Some(at)) = (id, at) {
            places.push((at, id));
        }
        if places.len() > MAX_OBJECTS {
            return Err(Refusal::TooMany("objects"));
        }
    }
    places.sort_unstable();
    places.dedup_by_key(|(at, _)| *at);
    let mut objects = Vec::with_capacity(places.len());
    for (k, &(at, id)) in places.iter().enumerate() {
        let end = places.get(k + 1).map_or(content.len(), |&(next, _)| next);
        let part = &content[at..end];
        *tokens += tokens_of(part);
        if *tokens > MAX_TOKENS {
            return Err(Refusal::TooMany("objects"));
        }
        // An object stream of this one object, which lopdf parses as it parses one.
        let head = format!("{id} 0 ");
        let mut one = Stream::new(
            dictionary! { "Type" => "ObjStm", "N" => 1, "First" => head.len() as i64 },
            [head.as_bytes(), part].concat(),
        );
        if let Some(object) = ObjectStream::new(&mut one)
            .ok()
            .and_then(|mut one| one.objects.remove(&(id, 0)))
        {
            objects.push(((id, 0), object));
        }
    }
    Ok(objects)
}

/// About how many objects lopdf makes parsing `data`, an object's bytes: its tokens (each
/// number, name, string, keyword and bracket), up to its stream's data, which lopdf doesn't
/// parse, or its `endobj`. It counts more, never fewer.
fn tokens_of(data: &[u8]) -> usize {
    let (mut tokens, mut at) = (0, 0);
    while let Some(&b) = data.get(at) {
        at = if is_white(b) {
            at + 1
        } else if b == b'%' {
            line_end(data, at)
        } else {
            tokens += 1;
            match b {
                b'(' => string_end(data, at).unwrap_or(at + 1),
                b'<' | b'>' if data.get(at + 1) == Some(&b) => at + 2,
                b'<' => find(data, b">", at).map_or(at + 1, |end| end + 1),
                b'/' => regular_end(data, at + 1),
                _ if is_delimiter(b) => at + 1,
                _ => {
                    let end = regular_end(data, at);
                    if matches!(&data[at..end], b"stream" | b"endobj") {
                        return tokens;
                    }
                    end
                }
            }
        };
    }
    tokens
}

/// Where the run of regular characters (neither white space nor delimiters) at `at` ends.
fn regular_end(data: &[u8], at: usize) -> usize {
    data[at..]
        .iter()
        .position(|&b| is_white(b) || is_delimiter(b))
        .map_or(data.len(), |run| at + run)
}

/// The catalog of `document`, read from `pdf`: the dictionary the last trailer's `/Root`
/// names (a cross-reference stream's dictionary is a trailer), else one of type Catalog.
fn catalog(pdf: &[u8], document: &Document) -> Option<ObjectId> {
    let named: Vec<ObjectId> = names(pdf)
        .filter(|(name, _)| name == b"Root")
        .filter_map(|(_, end)| reference_after(pdf, end))
        .collect();
    named
        .into_iter()
        .rev()
        .find(|id| matches!(document.objects.get(id), Some(Object::Dictionary(_))))
        .or_else(|| {
            document
                .objects
                .iter()
                .find(|(_, object)| object.as_dict().is_ok_and(|dict| dict.has_type(b"Catalog")))
                .map(|(id, _)| *id)
        })
}

/// The reference (`12 0 R`) in `data` after `at` and any white space or comments.
fn reference_after(data: &[u8], at: usize) -> Option<ObjectId> {
    let (number, at) = integer_at(data, at)?;
    let (generation, at) = integer_at(data, at)?;
    let at = skip_space(data, at);
    if data.get(at) != Some(&b'R') {
        return None;
    }
    Some((u32::try_from(number).ok()?, u16::try_from(generation).ok()?))
}

/// The unsigned integer in `data` after `at` and any white space or comments, and where it
/// ends.
fn integer_at(data: &[u8], at: usize) -> Option<(u64, usize)> {
    let at = skip_space(data, at);
    let digits = data
        .get(at..)?
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 0 || digits > 19 {
        return None;
    }
    let value = std::str::from_utf8(&data[at..at + digits])
        .ok()?
        .parse()
        .ok()?;
    Some((value, at + digits))
}

/// The text of `document`'s pages, a page at a time, until it has more than `max_chars`
/// characters; and whether pages were left then. Every stream is emptied first, so lopdf
/// unpacks none: a page's content and its fonts' ToUnicode maps get theirs back as the page is
/// read, unpacked within `budget`. lopdf reads each page through a page tree of that page
/// alone, rather than walk the whole tree for each; a page the tree lists again is read once.
/// What it looks through, reads and lists for the pages is bounded (see the limits above).
fn extract(
    document: &mut Document,
    budget: &mut Budget,
    max_chars: usize,
) -> Result<(String, bool), Refusal> {
    let mut listed = HashSet::new();
    let pages: Vec<ObjectId> = document
        .page_iter()
        .filter(|page| listed.insert(*page))
        .collect();
    let mut packed = BTreeMap::new();
    for (id, object) in document.objects.iter_mut() {
        if let Object::Stream(stream) = object {
            packed.insert(*id, std::mem::take(&mut stream.content));
        }
    }
    let last = document.objects.keys().map(|(number, _)| *number).max();
    let after = |n: u32| last.unwrap_or(0).checked_add(n).ok_or(Refusal::Damaged);
    let (tree, root) = ((after(1)?, 0), (after(2)?, 0));
    document.objects.insert(
        root,
        Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => tree }),
    );
    document.trailer.set("Root", root);
    let mut text = String::new();
    let (mut chars, mut parts, mut content_read, mut map_read) = (0, 0, 0, 0_u64);
    let mut codes = BTreeMap::new();
    for page in pages {
        if chars > max_chars {
            return Ok((text, true));
        }
        let (depth, fonts) = tree_of(document, page);
        if depth > MAX_TREE_DEPTH {
            return Err(Refusal::TooDeep);
        }
        parts += fonts + contents_listed(document, page);
        if parts > MAX_PAGE_PARTS {
            return Err(Refusal::TooMany("fonts and content streams on its pages"));
        }
        let contents = document.get_page_contents(page);
        let maps = maps_of(document, page);
        for id in contents.iter().chain(&maps) {
            let Some(raw) = packed.remove(id) else {
                continue;
            };
            if let Some(Object::Stream(stream)) = document.objects.get_mut(id) {
                stream.content = raw;
                if let Some(plain) = unpack(stream, budget)? {
                    stream.set_plain_content(plain);
                }
            }
        }
        for id in &maps {
            let count = match codes.get(id) {
                Some(count) => *count,
                None => {
                    let count = match document.objects.get_mut(id) {
                        // lopdf can't read an empty map: the font's text is left out.
                        Some(Object::Stream(stream)) => match map_codes(&stream.content) {
                            count if count > MAX_MAP_CODES => {
                                stream.content.clear();
                                0
                            }
                            count => count,
                        },
                        _ => 0,
                    };
                    codes.insert(*id, count);
                    count
                }
            };
            map_read += count;
        }
        if map_read > MAX_MAP_READ {
            return Err(Refusal::TooMany("character map codes in its fonts"));
        }
        let size: usize = contents
            .iter()
            .map(|id| match document.objects.get(id) {
                Some(Object::Stream(stream)) => stream.content.len(),
                _ => 0,
            })
            .sum();
        if size > MAX_PAGE_CONTENT {
            continue;
        }
        content_read += size;
        if content_read > MAX_CONTENT_READ {
            return Err(Refusal::TooMany("page content"));
        }
        let content = document.get_page_content(page).unwrap_or_default();
        if nesting(&content) > MAX_NESTING {
            return Err(Refusal::TooDeep);
        }
        let kids = vec![Object::Reference(page)];
        document.objects.insert(
            tree,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 1 }),
        );
        // A chunk lopdf can't decode, in a font it doesn't know, is left out.
        for chunk in document.extract_text_chunks(&[1]).into_iter().flatten() {
            chars += chunk.chars().count();
            text.push_str(&chunk);
        }
    }
    Ok((text, false))
}

/// How far page `page` is below its parents (counted to past [`MAX_TREE_DEPTH`]), and how many
/// fonts lopdf looks through for it: those of its resources and of its parents'.
fn tree_of(document: &Document, page: ObjectId) -> (usize, usize) {
    let (mut depth, mut fonts) = (0, 0);
    let mut seen = HashSet::new();
    let mut node = document.get_dictionary(page).ok();
    while let Some(dict) = node {
        fonts += fonts_in(document, dict);
        let Ok(parent) = dict.get(b"Parent").and_then(Object::as_reference) else {
            break;
        };
        if depth > MAX_TREE_DEPTH || !seen.insert(parent) {
            break;
        }
        depth += 1;
        node = document.get_dictionary(parent).ok();
    }
    (depth, fonts)
}

/// How many fonts the resources of page tree node `node` name.
fn fonts_in(document: &Document, node: &Dictionary) -> usize {
    let resources = node
        .get(b"Resources")
        .and_then(|resources| document.dereference(resources))
        .and_then(|(_, resources)| resources.as_dict());
    resources
        .and_then(|resources| resources.get(b"Font"))
        .and_then(|fonts| document.dereference(fonts))
        .and_then(|(_, fonts)| fonts.as_dict())
        .map_or(0, Dictionary::len)
}

/// How many content streams page `page` lists, as lopdf looks through them.
fn contents_listed(document: &Document, page: ObjectId) -> usize {
    let contents = document
        .get_dictionary(page)
        .and_then(|page| page.get(b"Contents"))
        .and_then(|contents| document.dereference(contents));
    match contents {
        Ok((_, Object::Array(listed))) => listed.len(),
        _ => 1,
    }
}

/// The ToUnicode maps of page `page`'s fonts, a map for each font that has one.
fn maps_of(document: &Document, page: ObjectId) -> Vec<ObjectId> {
    let Ok(fonts) = document.get_page_fonts(page) else {
        return Vec::new();
    };
    fonts
        .values()
        .filter_map(|font| font.get(b"ToUnicode").and_then(Object::as_reference).ok())
        .collect()
}

/// How many codes ToUnicode map `map` maps, as lopdf lists them: each code of each range of
/// its `bfrange` sections, and each code of its `bfchar` ones. A section lopdf wouldn't read
/// may be counted, never one it reads left out.
fn map_codes(map: &[u8]) -> u64 {
    let mut codes = 0_u64;
    for (begin, end, ranges) in [
        (&b"beginbfrange"[..], &b"endbfrange"[..], true),
        (b"beginbfchar", b"endbfchar", false),
    ] {
        let mut from = 0;
        while let Some(at) = find(map, begin, from) {
            let start = at + begin.len();
            let stop = find(map, end, start).unwrap_or(map.len());
            codes = codes.saturating_add(section_codes(&map[start..stop], ranges));
            from = stop;
        }
    }
    codes
}

/// How many codes the lines of a `bfrange` section (`ranges`) or a `bfchar` one map: a range's
/// first and last codes then what they map to, a hex string or an array of them; a code then
/// what it maps to.
fn section_codes(section: &[u8], ranges: bool) -> u64 {
    let mut codes = 0_u64;
    // Each hex string outside an array, its value when it is one of at most four bytes.
    let mut strings = Vec::new();
    let mut at = 0;
    while let Some(&b) = section.get(at) {
        at = match b {
            b'<' => {
                let end = find(section, b">", at).unwrap_or(section.len());
                let digits: Vec<u8> = section[at + 1..end]
                    .iter()
                    .copied()
                    .filter(|b| !is_white(*b))
                    .collect();
                let value = if digits.len() <= 8 {
                    std::str::from_utf8(&digits)
                        .ok()
                        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
                } else {
                    None
                };
                strings.push(Some(value));
                end + 1
            }
            b'[' => {
                strings.push(None);
                find(section, b"]", at).map_or(section.len(), |end| end + 1)
            }
            _ => at + 1,
        };
    }
    if !ranges {
        return strings.len().div_ceil(2) as u64;
    }
    for line in strings.chunks(3) {
        if let [Some(Some(first)), Some(Some(last)), ..] = line
            && last >= first
        {
            codes = codes.saturating_add(last - first + 1);
        }
    }
    codes
}

/// What `stream`'s filters unpack it to, within `budget`, as lopdf would unpack it: none when
/// it has no filters, and nothing when one of them isn't one lopdf unpacks (FlateDecode,
/// LZWDecode, ASCII85Decode), as lopdf would fail to.
fn unpack(stream: &Stream, budget: &mut Budget) -> Result<Option<Vec<u8>>, Refusal> {
    let filters = match stream.filters() {
        Ok(filters) if !filters.is_empty() => filters,
        _ => return Ok(None),
    };
    let params = stream
        .dict
        .get(b"DecodeParms")
        .and_then(Object::as_dict)
        .ok();
    let mut data = Cow::Borrowed(stream.content.as_slice());
    for filter in filters {
        let unpacked = match filter {
            b"FlateDecode" => predict(inflate(&data, budget.0)?, params),
            b"LZWDecode" => predict(lzw(&data, early_change(params), budget.0)?, params),
            b"ASCII85Decode" => ascii85(&data, budget.0)?,
            _ => None,
        };
        let Some(unpacked) = unpacked else {
            return Ok(Some(Vec::new()));
        };
        budget.take(unpacked.len())?;
        data = Cow::Owned(unpacked);
    }
    Ok(Some(data.into_owned()))
}

/// The zlib stream `data` inflated, refused past `limit` bytes.
fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, Refusal> {
    let mut out = Vec::new();
    if !data.is_empty() {
        let mut inflated = flate2::read::ZlibDecoder::new(data).take(limit as u64 + 1);
        // As lopdf does, what was inflated before an error is kept: a damaged stream gives
        // the text it has.
        let _ = inflated.read_to_end(&mut out);
    }
    if out.len() > limit {
        return Err(Refusal::TooBig);
    }
    Ok(out)
}

/// Whether LZW codes widen one code early, as they do unless `/EarlyChange 0` says otherwise.
fn early_change(params: Option<&Dictionary>) -> bool {
    params
        .and_then(|p| p.get(b"EarlyChange").ok())
        .and_then(|v| v.as_i64().ok())
        .is_none_or(|v| v != 0)
}

/// The LZW stream `data` decoded as PDF writes it (codes of 9 to 12 bits, most significant
/// bit first, 256 to clear and 257 to end), refused past `limit` bytes. As lopdf does, it stops
/// at the first code that can't be, keeping what came before.
fn lzw(data: &[u8], early: bool, limit: usize) -> Result<Vec<u8>, Refusal> {
    const CLEAR: usize = 256;
    const END: usize = 257;
    const FIRST_FREE: usize = 258;
    const MAX_CODES: usize = 4096;
    // Each code's string: the code of all but its last byte, its last byte and its first byte.
    let mut prefix: Vec<usize> = (0..FIRST_FREE).collect();
    let mut last: Vec<u8> = (0..=255).chain([0, 0]).collect();
    let mut first = last.clone();
    let mut out = Vec::new();
    let mut string = Vec::new();
    let (mut bits, mut held, mut width) = (0_u32, 0_u32, 9_u32);
    let mut previous: Option<usize> = None;
    for &byte in data {
        bits = (bits << 8) | u32::from(byte);
        held += 8;
        while held >= width {
            held -= width;
            let code = (bits >> held) as usize & ((1 << width) - 1);
            bits &= (1 << held) - 1;
            if code == CLEAR {
                prefix.truncate(FIRST_FREE);
                last.truncate(FIRST_FREE);
                first.truncate(FIRST_FREE);
                width = 9;
                previous = None;
                continue;
            }
            if code == END {
                return Ok(out);
            }
            let next = prefix.len();
            match previous {
                None if code < CLEAR => {}
                None => return Ok(out),
                Some(previous) => {
                    let start = if code < next {
                        first[code]
                    } else if code == next {
                        first[previous]
                    } else {
                        return Ok(out);
                    };
                    if next < MAX_CODES {
                        prefix.push(previous);
                        last.push(start);
                        first.push(first[previous]);
                    }
                }
            }
            if code >= prefix.len() {
                return Ok(out);
            }
            string.clear();
            let mut at = code;
            while at >= FIRST_FREE {
                string.push(last[at]);
                at = prefix[at];
            }
            string.push(last[at]);
            out.extend(string.iter().rev());
            if out.len() > limit {
                return Err(Refusal::TooBig);
            }
            previous = Some(code);
            if prefix.len() + usize::from(early) >= 1 << width && width < 12 {
                width += 1;
            }
        }
    }
    Ok(out)
}

/// The ASCII85 stream `data` decoded as lopdf decodes it, refused past `limit` bytes; none
/// where lopdf would fail.
fn ascii85(data: &[u8], limit: usize) -> Result<Option<Vec<u8>>, Refusal> {
    let data = data.strip_suffix(b"~>").unwrap_or(data);
    let mut out = Vec::new();
    let (mut group, mut count) = (0_u32, 0);
    for &c in data {
        if c == b'z' {
            if count != 0 {
                return Ok(None);
            }
            out.extend_from_slice(&[0; 4]);
        } else if c.is_ascii_whitespace() {
            continue;
        } else if !(b'!'..=b'u').contains(&c) {
            break;
        } else {
            let Some(next) = group
                .checked_mul(85)
                .and_then(|g| g.checked_add(u32::from(c - b'!')))
            else {
                return Ok(None);
            };
            group = next;
            count += 1;
            if count == 5 {
                out.extend_from_slice(&group.to_be_bytes());
                (group, count) = (0, 0);
            }
        }
        if out.len() > limit {
            return Err(Refusal::TooBig);
        }
    }
    if count > 0 {
        for _ in count..5 {
            let Some(next) = group.checked_mul(85).and_then(|g| g.checked_add(84)) else {
                return Ok(None);
            };
            group = next;
        }
        out.extend_from_slice(&group.to_be_bytes()[..count - 1]);
    }
    Ok(Some(out))
}

/// `data` after the PNG predictor `params` name, as lopdf applies it; none where lopdf would
/// fail. lopdf makes two rows of the width `params` give before it reads any, so data shorter
/// than a row, which it would fail on, is refused first rather than make rows of any width.
fn predict(data: Vec<u8>, params: Option<&Dictionary>) -> Option<Vec<u8>> {
    let Some(params) = params else {
        return Some(data);
    };
    let number =
        |key: &[u8], default: i64| params.get(key).and_then(Object::as_i64).unwrap_or(default);
    if !(10..=15).contains(&number(b"Predictor", 1)) {
        return Some(data);
    }
    let columns = usize::try_from(number(b"Columns", 1).max(1)).ok()?;
    let colors = usize::try_from(number(b"Colors", 1).max(1)).ok()?;
    let bits = usize::try_from(number(b"BitsPerComponent", 8).max(8)).ok()?;
    let pixel = colors.checked_mul(bits)? / 8;
    if pixel.checked_mul(columns)? > data.len() {
        return None;
    }
    lopdf::filters::png::decode_frame(&data, pixel, columns).ok()
}

/// Where white space and comments after `at` in `data` end.
fn skip_space(data: &[u8], mut at: usize) -> usize {
    while let Some(&b) = data.get(at) {
        if b == b'%' {
            at = line_end(data, at);
        } else if is_white(b) {
            at += 1;
        } else {
            break;
        }
    }
    at
}

/// Where the line `at` is on ends: at its end of line, or the end of `data`.
fn line_end(data: &[u8], at: usize) -> usize {
    data[at..]
        .iter()
        .position(|b| matches!(b, b'\r' | b'\n'))
        .map_or(data.len(), |end| at + end)
}

fn is_white(b: u8) -> bool {
    matches!(b, b'\0' | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// Where `pattern` is first in `data` from `from` on.
fn find(data: &[u8], pattern: &[u8], from: usize) -> Option<usize> {
    data.get(from..)?
        .windows(pattern.len())
        .position(|window| window == pattern)
        .map(|at| from + at)
}

/// The names in `data` (`/Name`, with `#xx` escapes read as lopdf reads them), each with where
/// it ends.
fn names(data: &[u8]) -> impl Iterator<Item = (Vec<u8>, usize)> + '_ {
    data.iter()
        .enumerate()
        .filter(|(_, b)| **b == b'/')
        .map(|(at, _)| {
            let mut name = Vec::new();
            let mut at = at + 1;
            while let Some(&b) = data.get(at) {
                if b == b'#' {
                    let escaped = data
                        .get(at + 1..at + 3)
                        .and_then(|hex| std::str::from_utf8(hex).ok())
                        .and_then(|hex| u8::from_str_radix(hex, 16).ok());
                    let Some(escaped) = escaped else {
                        break;
                    };
                    name.push(escaped);
                    at += 3;
                } else if is_white(b) || is_delimiter(b) {
                    break;
                } else {
                    name.push(b);
                    at += 1;
                }
            }
            (name, at)
        })
}

/// How deep arrays and dictionaries nest in `data`, as lopdf would parse it: brackets in
/// literal strings and comments don't count, and nothing lopdf parses goes on past a `)`, `{`
/// or `}` outside a string, so the depth starts again after one (binary data has them often).
fn nesting(data: &[u8]) -> usize {
    let (mut depth, mut deepest, mut at) = (0_usize, 0_usize, 0);
    while at < data.len() {
        match data[at] {
            b'(' => {
                if let Some(end) = string_end(data, at) {
                    at = end;
                    continue;
                }
            }
            b'%' => {
                at = line_end(data, at);
                continue;
            }
            b'[' => depth += 1,
            b']' => depth = depth.saturating_sub(1),
            b'<' if data.get(at + 1) == Some(&b'<') => {
                depth += 1;
                at += 1;
            }
            b'>' if data.get(at + 1) == Some(&b'>') => {
                depth = depth.saturating_sub(1);
                at += 1;
            }
            b')' | b'{' | b'}' => depth = 0,
            _ => {}
        }
        deepest = deepest.max(depth);
        at += 1;
    }
    deepest
}

/// Where the literal string that opens at `start` ends, just past its `)`, with escapes and
/// nested parentheses read as lopdf reads them; none if it doesn't end within [`MAX_STRING`].
fn string_end(data: &[u8], start: usize) -> Option<usize> {
    let end = data.len().min(start.saturating_add(MAX_STRING));
    let mut open = 0_usize;
    let mut at = start;
    while at < end {
        match data[at] {
            b'\\' => at += 1,
            b'(' => open += 1,
            b')' => {
                open -= 1;
                if open == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use lopdf::content::{Content, Operation};
    use lopdf::dictionary;

    use super::*;

    /// A PDF whose pages hold `pages`' text, a line of Helvetica for each of its lines.
    pub(crate) fn pdf_of(pages: &[&str]) -> Vec<u8> {
        save(&mut document_of(pages).0, false)
    }

    /// A document whose pages hold `pages`' text, and its pages' content streams.
    fn document_of(pages: &[&str]) -> (Document, Vec<ObjectId>) {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });
        let resources = document.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font },
        });
        let mut kids = Vec::new();
        let mut contents = Vec::new();
        for text in pages {
            let lines: Vec<&str> = text.lines().collect();
            let id = document.add_object(Stream::new(Dictionary::new(), content_of(&lines)));
            contents.push(id);
            kids.push(Object::Reference(document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => id,
            })));
        }
        let count = kids.len() as i64;
        let media_box: Vec<Object> = vec![0.into(), 0.into(), 595.into(), 842.into()];
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => count,
                "Resources" => resources,
                "MediaBox" => media_box,
            }),
        );
        let catalog = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog);
        (document, contents)
    }

    /// A page's content showing `lines`, each in a text object of its own.
    fn content_of(lines: &[&str]) -> Vec<u8> {
        let mut operations = Vec::new();
        for line in lines {
            operations.extend([
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 11.into()]),
                Operation::new("Tj", vec![Object::string_literal(*line)]),
                Operation::new("ET", vec![]),
            ]);
        }
        Content { operations }.encode().unwrap()
    }

    /// `document` as a file; `modern` puts its objects in object streams, listed by a
    /// cross-reference stream.
    fn save(document: &mut Document, modern: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if modern {
            document.save_modern(&mut out).unwrap();
        } else {
            document.save_to(&mut out).unwrap();
        }
        out
    }

    /// The document of `pages` with `change` made, as a file.
    fn pdf_with(pages: &[&str], change: impl FnOnce(&mut Document, &[ObjectId])) -> Vec<u8> {
        let (mut document, contents) = document_of(pages);
        change(&mut document, &contents);
        save(&mut document, false)
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    const SMALL: Limits = Limits {
        unpacked: 1024 * 1024,
        chars: 1_000,
    };

    fn refused(data: &[u8]) -> String {
        text_within(data, SMALL).unwrap_err().to_string()
    }

    /// Pages packed with each filter lopdf unpacks, and with two of them, are read, as is a
    /// file of packed object streams listed by a cross-reference stream; pages after there is
    /// more text than a model gets are left unread.
    #[test]
    fn packed_pages_are_unpacked_and_reading_stops_at_the_limit() {
        let name = |name: &str| Object::Name(name.as_bytes().to_vec());
        let packed = pdf_with(&["", "", ""], |document, contents| {
            let flate = Stream::new(
                dictionary! { "Filter" => name("FlateDecode") },
                zlib(&content_of(&["one"])),
            );
            let lzw = Stream::new(
                dictionary! { "Filter" => name("LZWDecode") },
                lzw_of(&content_of(&["two"])),
            );
            let chain = Stream::new(
                dictionary! {
                    "Filter" => vec![name("ASCII85Decode"), name("FlateDecode")],
                },
                ascii85_of(&zlib(&content_of(&["three"]))),
            );
            for (id, stream) in contents.iter().zip([flate, lzw, chain]) {
                document.objects.insert(*id, Object::Stream(stream));
            }
        });
        let (text, more) = text_within(&packed, SMALL).unwrap();
        assert_eq!((text.as_str(), more), ("one\ntwo\nthree\n", false));

        let (mut document, _) = document_of(&["Modern", "file"]);
        let modern = save(&mut document, true);
        assert!(find(&modern, b"/ObjStm", 0).is_some() && find(&modern, b"/XRef", 0).is_some());
        let (text, more) = text_within(&modern, SMALL).unwrap();
        assert_eq!((text.as_str(), more), ("Modern\nfile\n", false));

        let line = "x".repeat(600);
        let pages = [line.as_str(); 4];
        let (text, more) = text_within(&pdf_of(&pages), SMALL).unwrap();
        assert!(more);
        assert_eq!(text.len(), 2 * 601, "two pages pass 1,000 characters");
    }

    /// Files lopdf would choke on are refused with a clear message before they can panic,
    /// hang or exhaust the agent: broken files, streams that unpack past the limit wherever
    /// lopdf unpacks them, cross-reference tables that would list millions of entries, deep
    /// nesting and encrypted files.
    #[test]
    fn hostile_pdfs_are_refused_without_panicking_or_exhausting_the_agent() {
        let broken = refused(b"%PDF-1.7\nnot really a PDF");
        assert!(broken.starts_with("can't be read as a PDF: "), "{broken}");
        let whole = pdf_of(&["Some text"]);
        // lopdf reads what it can of a cut file; however much is cut, it is read or refused.
        for end in (0..whole.len()).step_by(whole.len() / 25) {
            if let Err(e) = text_within(&whole[..end], SMALL) {
                let e = e.to_string();
                assert!(e.starts_with("can't be read as a PDF: "), "{end}: {e}");
            }
        }

        let too_big = "unpacks to more than 1 MB, so it isn't read";
        let bomb = zlib(&vec![b' '; 2 * SMALL.unpacked]);
        assert!(bomb.len() < SMALL.unpacked / 10, "{}", bomb.len());
        let flate = || dictionary! { "Filter" => "FlateDecode" };
        // In a page's content.
        let content = pdf_with(&["text"], |document, contents| {
            let stream = Stream::new(flate(), bomb.clone());
            document.objects.insert(contents[0], Object::Stream(stream));
        });
        assert_eq!(refused(&content), too_big);
        // In an object stream, which lopdf unpacks as it loads the file. lopdf writes none of
        // its own, so its type is put in after.
        let object_stream = pdf_with(&["text"], |document, _| {
            let mut dict = flate();
            dict.set("Type", "ObjStX");
            dict.set("N", 1);
            dict.set("First", 4);
            document.add_object(Stream::new(dict, bomb.clone()));
        });
        let at = find(&object_stream, b"/ObjStX", 0).unwrap();
        let mut object_stream = object_stream;
        object_stream[at..at + 7].copy_from_slice(b"/ObjStm");
        assert_eq!(refused(&object_stream), too_big);
        // In a cross-reference stream, which lopdf unpacked as it opened the file: it is never
        // unpacked now, as the objects are found without it.
        let plain = pdf_of(&["text"]);
        let mut xref = plain.clone();
        let at = xref.len();
        xref.extend(
            format!(
                "9 0 obj\n<< /Type /XRef /Size 10 /Filter /FlateDecode /Length {} >>\nstream\n",
                bomb.len()
            )
            .as_bytes(),
        );
        xref.extend(&bomb);
        xref.extend(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
        assert_eq!(text_within(&xref, SMALL).unwrap().0, "text\n");
        // Pictures are never unpacked, whatever they hold.
        let picture = pdf_with(&["text"], |document, _| {
            let mut dict = flate();
            dict.set("Type", "XObject");
            dict.set("Subtype", "Image");
            document.add_object(Stream::new(dict, bomb.clone()));
        });
        assert_eq!(text_within(&picture, SMALL).unwrap().0, "text\n");

        // Cross-reference streams that would list billions of entries are never read, and a
        // file of nothing else has no catalog: it is damaged.
        let damaged = Err(Refusal::Damaged);
        let wide = xref_stream_pdf("/W [1 4000000000 1]", b"1234");
        assert_eq!(read(&wide, SMALL), damaged);
        let empty = xref_stream_pdf("/W [0 0 0] /Index [0 4000000000]", b"");
        assert_eq!(read(&empty, SMALL), damaged);
        let long = xref_stream_pdf("/W [1 1 1]", &vec![1; 3_000_003]);
        assert_eq!(read(&long, SMALL), damaged);
        assert_eq!(refused(&long), "can't be read as a PDF: it is damaged");

        let mut deep = b"%PDF-1.5\n1 0 obj\n".to_vec();
        deep.extend("[".repeat(100_000).as_bytes());
        deep.extend(b"\nendobj\nstartxref\n9\n%%EOF\n");
        assert_eq!(
            refused(&deep),
            "nests more than 100 levels deep, so it isn't read"
        );
        // Brackets in strings, comments and binary data don't count.
        let mut fine = pdf_of(&["text"]);
        fine.extend(b"\n% [[[[[[[[\n");
        fine.extend("([[[[[[[[\\)[[[[[[)".repeat(200).as_bytes());
        fine.extend((0..=255_u8).cycle().take(1 << 20));
        assert!(nesting(&fine) < 10, "{}", nesting(&fine));

        // The trailer names its encryption, its name spelt with an escape.
        let plain = pdf_of(&["text"]);
        let root = plain.windows(5).rposition(|w| w == b"/Root").unwrap();
        let mut encrypted = plain[..root].to_vec();
        encrypted.extend(b"/Encr#79pt 99 0 R ");
        encrypted.extend(&plain[root..]);
        assert_eq!(
            refused(&encrypted),
            "is an encrypted PDF: save it without a password or restrictions and attach it again"
        );
    }

    /// A PDF whose cross-reference stream has `dict` entries and `body`.
    fn xref_stream_pdf(dict: &str, body: &[u8]) -> Vec<u8> {
        let mut pdf = b"%PDF-1.5\n".to_vec();
        let at = pdf.len();
        let head = format!(
            "1 0 obj\n<< /Type /XRef /Size 2 {dict} /Length {} >>\nstream\n",
            body.len()
        );
        pdf.extend(head.as_bytes());
        pdf.extend(body);
        pdf.extend(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
        pdf
    }

    /// `data` LZW-coded as PDF writes it, its codes widening one code early, and clearing its
    /// table before it is full.
    fn lzw_of(data: &[u8]) -> Vec<u8> {
        let mut table: BTreeMap<Vec<u8>, usize> =
            (0..=255_u8).map(|b| (vec![b], b.into())).collect();
        let mut codes = vec![(256, 9)];
        let mut width = 9;
        let mut current: Vec<u8> = Vec::new();
        for &byte in data {
            let mut longer = current.clone();
            longer.push(byte);
            if table.contains_key(&longer) {
                current = longer;
                continue;
            }
            codes.push((table[&current], width));
            current = vec![byte];
            // Codes 256 and 257 aren't in the table.
            if table.len() + 2 >= 4000 {
                codes.push((256, width));
                table.retain(|string, _| string.len() == 1);
                width = 9;
                continue;
            }
            table.insert(longer, table.len() + 2);
            if table.len() + 2 >= 1 << width {
                width += 1;
            }
        }
        if !current.is_empty() {
            codes.push((table[&current], width));
        }
        codes.push((257, width));
        let (mut out, mut bits, mut held) = (Vec::new(), 0_u64, 0_u32);
        for (code, width) in codes {
            bits = (bits << width) | code as u64;
            held += width;
            while held >= 8 {
                held -= 8;
                out.push((bits >> held) as u8);
            }
        }
        if held > 0 {
            out.push((bits << (8 - held)) as u8);
        }
        out
    }

    fn ascii85_of(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in data.chunks(4) {
            let mut group = [0_u8; 4];
            group[..chunk.len()].copy_from_slice(chunk);
            let mut value = u32::from_be_bytes(group);
            let mut digits = [0_u8; 5];
            for digit in digits.iter_mut().rev() {
                *digit = (value % 85) as u8 + b'!';
                value /= 85;
            }
            out.extend_from_slice(&digits[..chunk.len() + 1]);
        }
        out.extend_from_slice(b"~>");
        out
    }

    /// A PDF whose objects 3 on are `n` streams, each taking its length from the next object.
    fn length_chain(n: usize) -> Vec<u8> {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [] /Count 0 >>".to_owned(),
        ];
        objects.extend(
            (3..n + 3).map(|id| format!("<< /Length {} 0 R >> stream\nx\nendstream", id + 1)),
        );
        objects.push("1".to_owned());
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::with_capacity(objects.len());
        for (at, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj {object} endobj\n", at + 1).as_bytes());
        }
        let xref = pdf.len();
        let size = objects.len() + 1;
        pdf.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for offset in offsets {
            pdf.extend(format!("{offset:010} 00000 n \n").as_bytes());
        }
        let trailer = format!("trailer << /Root 1 0 R /Size {size} >>\nstartxref\n{xref}\n%%EOF\n");
        pdf.extend(trailer.as_bytes());
        pdf
    }

    /// Files that would make lopdf recurse, run on or multiply what it makes are read within
    /// bounds, or refused, at once: a chain of streams each taking its length from the next
    /// (lopdf read the rest of the chain for each, as deep as it was long, and the file again
    /// for each object), an object stream whose index lists one place for thousands of
    /// objects, a character map of four billion codes (lopdf listed each), a page its tree
    /// lists a hundred thousand times (lopdf walked the tree again for each) and a page far
    /// below its parents.
    #[test]
    fn pdfs_that_would_make_lopdf_recurse_run_on_or_multiply_are_read_within_bounds() {
        let started = std::time::Instant::now();
        let chain = length_chain(50_000);
        let mut budget = Budget(SMALL.unpacked);
        let document = load(&chain, &mut budget).unwrap();
        assert_eq!(document.objects.len(), 50_003);
        let Ok(Object::Stream(last)) = document.get_object((50_002, 0)) else {
            panic!("the chain's last stream wasn't read");
        };
        assert_eq!(last.content, b"x");
        assert_eq!(text_within(&chain, SMALL).unwrap(), (String::new(), false));

        let index: String = (10..10_010).map(|id| format!("{id} 0 ")).collect();
        let content = format!("{index}[{}]", "0 ".repeat(100_000));
        let dict = dictionary! { "Type" => "ObjStm", "N" => 10_000, "First" => index.len() as i64 };
        let mut tokens = 0;
        let objects = packed_objects(&dict, content.as_bytes(), &mut tokens).unwrap();
        assert_eq!(objects.len(), 1, "one place, parsed once");
        assert!(tokens < 100_010, "{tokens}");

        let huge = "1 beginbfrange\n<00000000> <FFFFFFFF> <0000>\nendbfrange\n";
        assert_eq!(map_codes(huge.as_bytes()), 1 << 32);
        let mapped = pdf_with(&["text"], |document, _| {
            let map = format!(
                "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
                 /CMapName /X def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n\
                 {huge}endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n"
            );
            let map = document.add_object(Stream::new(Dictionary::new(), map.into_bytes()));
            let font = document.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type0",
                "BaseFont" => "X",
                "Encoding" => "Identity-H",
                "ToUnicode" => map,
            });
            let page = document.get_pages()[&1];
            let tree = document
                .get_dictionary(page)
                .unwrap()
                .get(b"Parent")
                .unwrap();
            let tree = tree.as_reference().unwrap();
            let resources = document
                .get_dictionary(tree)
                .unwrap()
                .get(b"Resources")
                .unwrap();
            let resources = resources.as_reference().unwrap();
            let fonts = document.get_dictionary_mut(resources).unwrap();
            let fonts = fonts.get_mut(b"Font").unwrap().as_dict_mut().unwrap();
            fonts.set("F2", font);
        });
        assert_eq!(text_within(&mapped, SMALL).unwrap().0, "text\n");

        let listed = pdf_with(&["text"], |document, _| {
            let page = document.get_pages()[&1];
            let tree = document
                .get_dictionary(page)
                .unwrap()
                .get(b"Parent")
                .unwrap();
            let tree = tree.as_reference().unwrap();
            let pages = document.get_dictionary_mut(tree).unwrap();
            pages.set("Kids", vec![Object::Reference(page); 100_000]);
            pages.set("Count", 100_000);
        });
        assert_eq!(
            text_within(&listed, SMALL).unwrap(),
            ("text\n".to_owned(), false)
        );

        let deep = pdf_with(&["text"], |document, _| {
            let page = document.get_pages()[&1];
            let tree = document
                .get_dictionary(page)
                .unwrap()
                .get(b"Parent")
                .unwrap();
            let mut parent = tree.as_reference().unwrap();
            for _ in 0..MAX_TREE_DEPTH {
                parent = document.add_object(dictionary! { "Type" => "Pages", "Parent" => parent });
            }
            document
                .get_dictionary_mut(page)
                .unwrap()
                .set("Parent", parent);
        });
        assert_eq!(read(&deep, SMALL), Err(Refusal::TooDeep));
        assert!(started.elapsed() < TIME_LIMIT, "{:?}", started.elapsed());
    }

    /// LZW and ASCII85 decode what PDF codes, through codes of every width and a cleared
    /// table, and stop at the limit.
    #[test]
    fn lzw_and_ascii85_decode_what_pdf_codes() {
        let text: String = (0..6_000).map(|n| format!("{n} ")).collect();
        let coded = lzw_of(text.as_bytes());
        assert_eq!(lzw(&coded, true, usize::MAX).unwrap(), text.as_bytes());
        assert_eq!(lzw(&coded, true, 100), Err(Refusal::TooBig));
        let decoded = ascii85(&ascii85_of(b"hello, world"), 100);
        assert_eq!(decoded, Ok(Some(b"hello, world".to_vec())));
        assert_eq!(ascii85(&ascii85_of(&[7; 200]), 100), Err(Refusal::TooBig));
    }
}
