//! The files a denied shell command plainly writes, for [`super::Workspace::denied_command`]
//! (#3975). Best effort: a word the shell would expand, or one after a folder change it can't
//! follow, names no file here, and a file the command only reads is never one.

use std::path::PathBuf;

#[derive(Debug, PartialEq)]
enum Token {
    /// A word, and whether the shell takes it as written.
    Word(String, bool),
    /// The next word is a file it writes.
    Write,
    /// The next word is a file or text it reads.
    Read,
    /// The next command starts.
    End,
}

/// The files `text` writes, as it names them, from the folder it starts in.
pub(super) fn targets(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut folder = PathBuf::new();
    let mut words: Vec<(String, bool)> = Vec::new();
    let mut tokens = tokens(text).into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word, plain) => words.push((word, plain)),
            Token::Read => {
                tokens.next_if(|next| matches!(next, Token::Word(..)));
            }
            Token::Write => {
                if let Some(Token::Word(word, true)) =
                    tokens.next_if(|next| matches!(next, Token::Word(..)))
                {
                    found.push(folder.join(word));
                }
            }
            Token::End => {
                let command = std::mem::take(&mut words);
                found.extend(written(&command).into_iter().map(|file| folder.join(file)));
                match new_folder(&command) {
                    Some(Some(to)) => folder.push(to),
                    // Every later name is from a folder this can't tell.
                    Some(None) => break,
                    None => {}
                }
            }
        }
    }
    found
        .into_iter()
        .map(|file| file.to_string_lossy().into_owned())
        .collect()
}

/// Where `command` changes the shell's folder to, `Some(None)` when that isn't plain.
fn new_folder(command: &[(String, bool)]) -> Option<Option<&str>> {
    let ((name, _), args) = command.split_first()?;
    match name.to_lowercase().as_str() {
        "cd" | "chdir" | "pushd" | "set-location" | "sl" => Some(match args {
            [(to, true)] if !to.starts_with('-') => Some(to.as_str()),
            _ => None,
        }),
        "popd" | "pop-location" | "push-location" => Some(None),
        _ => None,
    }
}

/// The files that `command`, a name and its arguments, writes by those arguments.
fn written(command: &[(String, bool)]) -> Vec<&str> {
    let Some(((name, _), args)) = command.split_first() else {
        return Vec::new();
    };
    let named = |options: &[&str]| {
        args.windows(2)
            .find(|pair| options.contains(&pair[0].0.to_lowercase().as_str()))
            .map(|pair| &pair[1])
    };
    let files = args.iter().filter(|(word, _)| !word.starts_with('-'));
    let written: Vec<_> = match name.to_lowercase().as_str() {
        "tee" | "tee-object" | "touch" | "truncate" | "rm" | "unlink" | "del" | "remove-item"
        | "mv" | "move-item" => files.collect(),
        "cp" => files.skip(1).last().into_iter().collect(),
        "copy-item" => named(&["-destination"]).into_iter().collect(),
        "set-content" | "add-content" | "clear-content" | "out-file" | "new-item" => {
            named(&["-path", "-literalpath", "-filepath"])
                .or_else(|| args.first().filter(|(word, _)| !word.starts_with('-')))
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    };
    written
        .into_iter()
        .filter(|(_, plain)| *plain)
        .map(|(word, _)| word.as_str())
        .collect()
}

fn tokens(text: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut word: Option<(String, bool)> = None;
    // The words that end the here-documents whose text starts on the next line.
    let mut documents: Vec<String> = Vec::new();
    let mut document_next = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let ends = c.is_whitespace()
            || ";|&()<>".contains(c)
            || (word.is_none() && matches!(c, '{' | '}' | '#'));
        if !ends {
            let (text, plain) = word.get_or_insert_with(|| (String::new(), true));
            match c {
                '\'' | '"' => {
                    while let Some(inner) = chars.next_if(|&next| next != c) {
                        if c == '"' && inner == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
                            text.extend(chars.next());
                            continue;
                        }
                        *plain &= c == '\'' || !matches!(inner, '$' | '`');
                        text.push(inner);
                    }
                    chars.next();
                }
                '\\' if !cfg!(windows)
                    || chars
                        .peek()
                        .is_some_and(|&next| " '\"<>|&;()$".contains(next)) =>
                {
                    text.extend(chars.next());
                }
                _ => {
                    *plain &= !matches!(c, '$' | '`' | '*' | '?' | '[');
                    text.push(c);
                }
            }
            continue;
        }
        let last = word.take();
        if document_next && let Some((end, _)) = &last {
            documents.push(end.clone());
            document_next = false;
        }
        // `2>`, and PowerShell's `*>`, name a stream and not an argument.
        let stream = c == '>'
            && last
                .as_ref()
                .is_some_and(|(word, _)| word == "*" || word.parse::<u8>().is_ok());
        if !stream {
            found.extend(last.map(|(word, plain)| Token::Word(word, plain)));
        }
        match c {
            '>' => {
                chars.next_if(|&next| next == '>');
                chars.next_if(|&next| next == '|');
                let copies = chars.next_if(|&next| next == '&').is_some()
                    && chars
                        .peek()
                        .is_some_and(|&next| next == '-' || next.is_ascii_digit());
                found.push(if copies { Token::Read } else { Token::Write });
            }
            '<' => {
                let document = chars.next_if(|&next| next == '<').is_some()
                    && chars.next_if(|&next| next == '<').is_none();
                if document {
                    chars.next_if(|&next| next == '-');
                    document_next = true;
                }
                found.push(Token::Read);
            }
            '\n' => {
                found.push(Token::End);
                for end in documents.drain(..) {
                    loop {
                        let mut line = String::new();
                        while let Some(next) = chars.next_if(|&next| next != '\n') {
                            line.push(next);
                        }
                        if line.trim() == end || chars.next().is_none() {
                            break;
                        }
                    }
                }
            }
            '#' => while chars.next_if(|&next| next != '\n').is_some() {},
            '&' if chars.peek() == Some(&'>') => {}
            ';' | '|' | '&' | '(' | ')' | '{' | '}' => found.push(Token::End),
            _ => {}
        }
    }
    found.extend(word.map(|(word, plain)| Token::Word(word, plain)));
    found.push(Token::End);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_a_command_plainly_writes_are_its_targets() {
        for (command, files) in [
            ("echo x > .proofkin/.env", &[".proofkin/.env"][..]),
            ("echo x>>'a b' 2>&1", &["a b"]),
            ("make &> all.log 2> /dev/null", &["all.log", "/dev/null"]),
            ("cat .env | tee -a copy", &["copy"]),
            ("cat .env > out.txt", &["out.txt"]),
            ("cp .env out.txt; rm -f old", &["out.txt", "old"]),
            ("Set-Content -Path .env -Value 'x > y'", &[".env"]),
            ("'x' | Out-File .env", &[".env"]),
            ("Copy-Item .env -Destination new", &["new"]),
            (
                "cat > doc.md <<'EOF'\nrun x > .env\nEOF\ntouch b",
                &["doc.md", "b"],
            ),
            // Read, quoted, expanded or in a folder it can't tell.
            ("cat < .env", &[]),
            ("grep '> .env' notes # > .env", &[]),
            ("echo x > $FILE; echo x > *.env", &[]),
            ("cd $DIR && echo x > .env", &[]),
        ] {
            assert_eq!(targets(command), files, "{command}");
        }
        let nested = PathBuf::from("sub").join(".env");
        assert_eq!(
            targets("cd sub && echo x > .env"),
            [nested.to_string_lossy()]
        );
    }
}
