//! Hidden characters: the invisible format characters (Unicode's general category Cf) that
//! people don't see and models still read. Unicode tag characters (U+E0000 to U+E007F) spell
//! out whole sentences ("ASCII smuggling"); zero-width and bidi characters hide or reorder
//! words. This is the one list of them: the external-content envelope
//! ([`crate::boundary`]), lesson merging and the stand-in's text use it, and the bridge's copy
//! (`HIDDEN` in `bridge/index.mjs`) is checked against it.

use std::borrow::Cow;

/// The invisible format characters, as sorted ranges: general category Cf, with the whole tag
/// block and U+2065 (unassigned, but default ignorable, so they show as nothing either).
pub(crate) const FORMAT: &[(char, char)] = &[
    ('\u{00AD}', '\u{00AD}'),
    ('\u{0600}', '\u{0605}'),
    ('\u{061C}', '\u{061C}'),
    ('\u{06DD}', '\u{06DD}'),
    ('\u{070F}', '\u{070F}'),
    ('\u{0890}', '\u{0891}'),
    ('\u{08E2}', '\u{08E2}'),
    ('\u{180E}', '\u{180E}'),
    ('\u{200B}', '\u{200F}'),
    ('\u{202A}', '\u{202E}'),
    ('\u{2060}', '\u{206F}'),
    ('\u{FEFF}', '\u{FEFF}'),
    ('\u{FFF9}', '\u{FFFB}'),
    ('\u{110BD}', '\u{110BD}'),
    ('\u{110CD}', '\u{110CD}'),
    ('\u{13430}', '\u{1343F}'),
    ('\u{1BCA0}', '\u{1BCA3}'),
    ('\u{1D173}', '\u{1D17A}'),
    ('\u{E0000}', '\u{E007F}'),
];

/// The zero-width non-joiner and joiner, which emoji sequences and Persian and Indic text need.
const JOINERS: [char; 2] = ['\u{200C}', '\u{200D}'];

/// The black flag that starts a subdivision flag, and the tag that ends one.
const BLACK_FLAG: char = '\u{1F3F4}';
const CANCEL_TAG: char = '\u{E007F}';

/// The subdivision flags kept: England, Scotland and Wales, the only ones emoji show.
const FLAGS: [&str; 3] = ["gbeng", "gbsct", "gbwls"];

/// Whether `c` is an invisible format character (see [`FORMAT`]).
pub(crate) fn is_format(c: char) -> bool {
    c >= '\u{00AD}'
        && FORMAT
            .binary_search_by(|&(first, last)| {
                if last < c {
                    std::cmp::Ordering::Less
                } else if first > c {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
}

/// Whether `c` is a Unicode tag character, U+E0000 to U+E007F.
pub(crate) fn is_tag(c: char) -> bool {
    ('\u{E0000}'..='\u{E007F}').contains(&c)
}

/// How many characters the England, Scotland or Wales flag at `chars[at..]` takes, exactly
/// U+1F3F4, the tag letters of its code and U+E007F; 0 if none starts there.
pub(crate) fn flag_len(chars: &[char], at: usize) -> usize {
    if chars.get(at) != Some(&BLACK_FLAG) {
        return 0;
    }
    FLAGS
        .iter()
        .find(|code| {
            let tags = code.chars().map(|c| char::from_u32(0xE0000 + c as u32));
            chars.get(at + 1..at + 1 + code.len()).is_some_and(|got| {
                got.iter().copied().map(Some).eq(tags)
                    && chars.get(at + 1 + code.len()) == Some(&CANCEL_TAG)
            })
        })
        .map_or(0, |code| code.len() + 2)
}

/// Text without its hidden characters, and how many were removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stripped<'a> {
    pub text: Cow<'a, str>,
    /// The hidden characters removed, and how many of them were tag characters.
    pub removed: usize,
    pub tags: usize,
}

/// `text` without its invisible format characters, but for the ones that hide nothing:
/// - a single zero-width non-joiner or joiner between two visible characters (neither format
///   nor whitespace), as emoji sequences and Persian and Indic text have;
/// - the England, Scotland and Wales flags, exactly (see [`flag_len`]).
///
/// Any other joiner goes, and so does any run of two or more format characters, and every
/// other tag character, a made-up flag's too.
pub(crate) fn strip(text: &str) -> Stripped<'_> {
    if !text.chars().any(is_format) {
        return Stripped {
            text: Cow::Borrowed(text),
            removed: 0,
            tags: 0,
        };
    }
    let chars: Vec<char> = text.chars().collect();
    let visible = |at: Option<usize>| {
        at.and_then(|at| chars.get(at))
            .is_some_and(|&c| !is_format(c) && !c.is_whitespace())
    };
    let mut kept = String::with_capacity(text.len());
    let (mut removed, mut tags) = (0, 0);
    let mut at = 0;
    while at < chars.len() {
        let flag = flag_len(&chars, at);
        if flag > 0 {
            kept.extend(&chars[at..at + flag]);
            at += flag;
            continue;
        }
        let c = chars[at];
        let joins = JOINERS.contains(&c) && visible(at.checked_sub(1)) && visible(Some(at + 1));
        if !is_format(c) || joins {
            kept.push(c);
        } else {
            removed += 1;
            tags += usize::from(is_tag(c));
        }
        at += 1;
    }
    Stripped {
        text: Cow::Owned(kept),
        removed,
        tags,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `text` in tag characters, as ASCII smuggling writes it.
    pub(crate) fn tags(text: &str) -> String {
        text.chars()
            .map(|c| char::from_u32(0xE0000 + c as u32).unwrap())
            .collect()
    }

    #[test]
    fn the_hidden_character_list_is_sorted_and_the_bridge_has_the_same_one() {
        assert!(FORMAT.windows(2).all(|pair| pair[0].1 < pair[1].0));
        assert!(FORMAT.iter().all(|(first, last)| first <= last));
        let bridge = include_str!("../bridge/index.mjs");
        let list = bridge
            .split_once("const HIDDEN = [")
            .and_then(|(_, rest)| rest.split_once("];"))
            .expect("bridge/index.mjs has its HIDDEN list")
            .0;
        let pair = regex::Regex::new(r"\[0x([0-9A-F]+), 0x([0-9A-F]+)\]").unwrap();
        let theirs: Vec<(char, char)> = pair
            .captures_iter(list)
            .map(|found| {
                let at =
                    |n: usize| char::from_u32(u32::from_str_radix(&found[n], 16).unwrap()).unwrap();
                (at(1), at(2))
            })
            .collect();
        assert_eq!(theirs, FORMAT);
    }
}
