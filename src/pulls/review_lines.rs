//! Where a review's comments go (#4770). GitHub takes one only on a line the pull request's diff
//! shows, and refuses the whole review for one that isn't. Listed in the review's body instead,
//! a finding opens no thread: no round answers it, and on a review by the author's own account
//! nothing would hold the merge for it.

/// The lines of the changed files' new versions that a pull request's diff shows.
#[derive(Debug, Default)]
pub(super) struct ShownLines {
    /// Each file and its hunks' first and last lines, as the diff orders them. A file that shows
    /// none, as a deleted or a binary one, isn't among them.
    files: Vec<(String, Vec<(u64, u64)>)>,
}

/// Where a comment goes.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Place<'a> {
    pub path: &'a str,
    /// The first line of a range, if it is on one.
    pub start: Option<u64>,
    pub line: u64,
}

impl ShownLines {
    pub(super) fn of(diff: &str) -> Self {
        let mut files: Vec<(String, Vec<(u64, u64)>)> = Vec::new();
        // How many lines of each version the hunk still has: one of them is never a header.
        let (mut old, mut new) = (0_u64, 0_u64);
        for line in diff.lines() {
            if old > 0 || new > 0 {
                let (in_old, in_new) = match line.as_bytes().first() {
                    Some(b'-') => (1, 0),
                    Some(b'+') => (0, 1),
                    Some(b'\\') => (0, 0),
                    _ => (1, 1),
                };
                old = old.saturating_sub(in_old);
                new = new.saturating_sub(in_new);
            } else if let Some(name) = line.strip_prefix("+++ ") {
                files.push((new_path(name), Vec::new()));
            } else if let Some(hunk) = Hunk::of(line) {
                (old, new) = (hunk.old, hunk.new);
                if let Some((_, hunks)) = files.last_mut().filter(|_| new > 0) {
                    hunks.push((hunk.start, hunk.start.saturating_add(new - 1)));
                }
            }
        }
        files.retain(|(_, hunks)| !hunks.is_empty());
        Self { files }
    }

    /// Where a comment on `line` of `path`, or on the lines from `start` to it, goes: there if
    /// the diff shows it, else on the nearest line it shows of that file, or else on the first it
    /// shows of any. None when it shows no line.
    pub(super) fn place(&self, path: &str, start: Option<u64>, line: u64) -> Option<Place<'_>> {
        let Some((path, hunks)) = self.files.iter().find(|(of, _)| of == path) else {
            let (path, hunks) = self.files.first()?;
            return Some(Place {
                path,
                start: None,
                line: hunks.first()?.0,
            });
        };
        let nearest = |&&(first, last): &&(u64, u64)| line.clamp(first, last).abs_diff(line);
        let &(first, last) = hunks.iter().min_by_key(nearest)?;
        let at = line.clamp(first, last);
        // GitHub takes a range only within one hunk.
        let start = start.map(|start| start.max(first));
        Some(Place {
            path,
            start: start.filter(|start| at == line && *start < at),
            line: at,
        })
    }
}

/// A hunk's header, `@@ -1,2 +3,4 @@`: its count of old lines, and its first new line and theirs.
struct Hunk {
    old: u64,
    start: u64,
    new: u64,
}

impl Hunk {
    fn of(line: &str) -> Option<Self> {
        let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
        let (new, _) = rest.split_once(" @@")?;
        let range = |text: &str| -> Option<(u64, u64)> {
            let (start, count) = text.split_once(',').unwrap_or((text, "1"));
            Some((start.parse().ok()?, count.parse().ok()?))
        };
        let ((_, old), (start, new)) = (range(old)?, range(new)?);
        Some(Self { old, start, new })
    }
}

/// The path a diff's `+++` line names: git ends one that has a space with a tab, and quotes one
/// with unusual characters.
fn new_path(name: &str) -> String {
    let name = if name.starts_with('"') {
        crate::plan::unquote_git_path(name).0
    } else {
        name.trim_end_matches('\t').to_owned()
    };
    name.strip_prefix("b/").map(str::to_owned).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/gone.rs b/src/gone.rs\n\
        deleted file mode 100644\n\
        --- a/src/gone.rs\n\
        +++ /dev/null\n\
        @@ -1,2 +0,0 @@\n\
        -fn gone() {}\n\
        -// end\n\
        diff --git a/src/a.rs b/src/a.rs\n\
        --- a/src/a.rs\n\
        +++ b/src/a.rs\n\
        @@ -10,3 +10,4 @@ fn a() {\n \
        one\n\
        --- a/old.rs\n\
        +++ b/new.rs\n\
        +@@ -1,9 +1,9 @@\n \
        two\n\
        @@ -40 +41 @@\n\
        -three\n\
        +four\n\
        \\ No newline at end of file\n\
        diff --git \"a/docs/caf\\303\\251.md\" \"b/docs/caf\\303\\251.md\"\n\
        --- \"a/docs/caf\\303\\251.md\"\n\
        +++ \"b/docs/caf\\303\\251.md\"\n\
        @@ -0,0 +1,2 @@\n\
        +a\n\
        +b\n";

    /// A comment goes on its own line where the diff shows it, else on the nearest it shows of
    /// that file, and with a file it doesn't show, on its first line. What a hunk's lines say is
    /// never read as another file or hunk.
    #[test]
    fn a_comment_goes_on_the_nearest_line_the_diff_shows() {
        let shown = ShownLines::of(DIFF);
        let hunks: Vec<_> = shown
            .files
            .iter()
            .map(|(of, at)| (of.as_str(), at))
            .collect();
        assert_eq!(
            hunks,
            [
                ("src/a.rs", &vec![(10, 13), (41, 41)]),
                ("docs/café.md", &vec![(1, 2)])
            ]
        );
        let at = |path: &str, start, line| {
            let place = shown.place(path, start, line).unwrap();
            (place.path.to_owned(), place.start, place.line)
        };
        let a = |start, line| ("src/a.rs".to_owned(), start, line);
        assert_eq!(at("src/a.rs", None, 12), a(None, 12));
        assert_eq!(at("src/a.rs", Some(11), 12), a(Some(11), 12));
        assert_eq!(at("src/a.rs", Some(3), 12), a(Some(10), 12));
        assert_eq!(at("src/a.rs", Some(12), 41), a(None, 41));
        assert_eq!(at("src/a.rs", None, 1), a(None, 10));
        assert_eq!(at("src/a.rs", Some(18), 20), a(None, 13));
        assert_eq!(at("src/a.rs", None, 900), a(None, 41));
        assert_eq!(at("docs/café.md", None, 2).2, 2);
        for elsewhere in ["src/gone.rs", "new.rs", "src/other.rs"] {
            assert_eq!(at(elsewhere, Some(1), 2), a(None, 10), "{elsewhere}");
        }
        for none in ["", "diff --git a/x.png b/x.png\nBinary files differ\n"] {
            assert_eq!(ShownLines::of(none).place("x.png", None, 1), None);
        }
    }
}
