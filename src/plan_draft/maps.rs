//! The tracked paths of the repositories a plan's steps can work in, as the drafter's prompt
//! lists them, within its limits.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

use super::redacted;
use crate::boundary::wrap_limited;
use crate::project::Project;

/// The most entries one repository's map has.
const MAX_ENTRIES: usize = 2_000;

/// The most all the maps of a prompt hold together, in characters.
const MAX_MAPS: usize = 60_000;

/// The line above the paths a folded map lists because the goal or the issue names them, and
/// the one above its other entries.
const NAMED: &str = "Named by the goal or issue:\n";
const OTHERS: &str = "Other tracked paths:\n";

/// The paths a repository tracks at a commit.
#[derive(Debug, Clone)]
pub(crate) struct FileMap {
    heading: String,
    /// Each path ends with a NUL, as `git ls-tree -z` prints them.
    listed: String,
}

/// What a directory holds itself, and how many paths there are in it at any depth.
#[derive(Default)]
struct Dir<'a> {
    files: Vec<&'a str>,
    dirs: Vec<&'a str>,
    paths: usize,
}

impl FileMap {
    pub(crate) fn new(repo: &crate::github::Repo, commit: &str, listed: String) -> Self {
        Self {
            heading: format!(
                "Folder {} ({}/{} at {:.7}):\n",
                repo.name, repo.host, repo.slug, commit
            ),
            listed,
        }
    }

    /// One line per entry, at most [`MAX_ENTRIES`] of them, in at most `max_chars`
    /// characters. Directories are opened from the root down, those with the fewest entries
    /// first, so only the largest stay folded into a count, at whatever depth they are.
    /// A folded map lists the paths of `named` first, wherever they are, in up to half of it.
    fn text(&self, max_chars: usize, named: &HashSet<&str>) -> String {
        let files: Vec<&str> = self.listed.split_terminator('\0').collect();
        let mut text = self.heading.clone();
        if files.len() <= MAX_ENTRIES {
            text.extend(files.iter().map(|file| file_line(file)));
            if chars(&text) <= max_chars {
                return text;
            }
            text.truncate(self.heading.len());
        }
        text += &format!("Map folded: the repository tracks {} paths.\n", files.len());

        let mut pinned = HashSet::new();
        let mut lines = String::new();
        let mut length = chars(&text) + chars(NAMED) + chars(OTHERS);
        let tracked = files.iter().filter(|file| named.contains(**file));
        for &file in tracked.take(MAX_ENTRIES / 2) {
            let line = file_line(file);
            length += chars(&line);
            if length > max_chars / 2 {
                break;
            }
            lines += &line;
            pinned.insert(file);
        }
        if !pinned.is_empty() {
            text += &format!("{NAMED}{lines}{OTHERS}");
        }

        let dirs = tree(&files, &pinned);
        let root = &dirs[""];
        let line = |dir: &str| dir_line(dir, dirs[dir].paths);
        let size = |dir: &Dir| dir.files.len() + dir.dirs.len();
        let width = |dir: &Dir| -> usize {
            let files = dir.files.iter().map(|file| chars(&file_line(file)));
            files
                .chain(dir.dirs.iter().map(|dir| chars(&line(dir))))
                .sum()
        };
        let mut entries = pinned.len() + size(root);
        let mut length = chars(&text) + width(root);
        let mut open = HashSet::from([""]);
        let mut folded = Vec::new();
        let mut next: BinaryHeap<_> = root
            .dirs
            .iter()
            .map(|&dir| Reverse((size(&dirs[dir]), dir)))
            .collect();
        while let Some(Reverse((count, name))) = next.pop() {
            let dir = &dirs[name];
            let opened = length - chars(&line(name)) + width(dir);
            // Opening a directory of one entry (or none, when its paths are all listed as named)
            // never adds an entry, so it is fine even in a map that is over the limit.
            let fits = (count <= 1 || entries - 1 + count <= MAX_ENTRIES)
                && (opened <= max_chars || opened <= length);
            if !fits {
                folded.push(name);
                continue;
            }
            entries = entries - 1 + count;
            length = opened;
            open.insert(name);
            next.extend(dir.dirs.iter().map(|&dir| Reverse((size(&dirs[dir]), dir))));
        }
        folded.sort_by_key(|dir| (Reverse(dirs[dir].paths), *dir));

        let visible = files
            .iter()
            .filter(|file| open.contains(parent(file)) && !pinned.contains(**file));
        // The paths of a folded directory that aren't listed as named.
        let unlisted = |dir: &str| {
            let inside = |file: &&&str| {
                file.strip_prefix(dir)
                    .is_some_and(|rest| rest.starts_with('/'))
            };
            dirs[dir].paths - pinned.iter().filter(inside).count()
        };
        let lines = folded
            .iter()
            .map(|dir| (line(dir), unlisted(dir)))
            .chain(visible.map(|file| (file_line(file), 1)));
        if entries <= MAX_ENTRIES && length <= max_chars {
            text.extend(lines.map(|(line, _)| line));
            return text;
        }
        // Even folded, the root has too many entries: count those that don't fit.
        let rest = |paths: usize| format!("./ ({paths} more tracked paths)\n");
        let mut left = files.len() - pinned.len();
        let mut length = chars(&text) + chars(&rest(left));
        for (line, paths) in lines.take(MAX_ENTRIES - 1 - pinned.len()) {
            length += chars(&line);
            if length > max_chars {
                break;
            }
            text += &line;
            left -= paths;
        }
        text + &rest(left)
    }

    /// The tracked paths that `texts` name as a word, or whole between backticks or quotes (a
    /// path with a space), also with `\` for `/`, a leading `./`, or a line number or a stop
    /// after it.
    fn named(&self, texts: &[&str]) -> HashSet<&str> {
        let tracked: HashSet<&str> = self.listed.split_terminator('\0').collect();
        let apart = |c: char| c.is_whitespace() || ",;|*`\"'<>()[]{}".contains(c);
        let mut named = HashSet::new();
        for text in texts {
            let quoted = text.split(['`', '"', '\n']).map(str::trim);
            for word in text.split(apart).chain(quoted) {
                let path = word.split([':', '#']).next().unwrap_or_default();
                for path in [word, path] {
                    let path = path.trim_end_matches(['.', ':', '!', '?']);
                    let slashed = path.replace('\\', "/");
                    let relative = slashed.trim_start_matches("./");
                    named.extend(
                        [path, relative]
                            .iter()
                            .filter_map(|path| tracked.get(*path)),
                    );
                }
            }
        }
        named
    }
}

/// The prompt's section of `maps`, by `host/owner/repo`: those of `project`'s repositories
/// when the plan is in one. Together they hold at most [`MAX_MAPS`] characters. Each may take
/// an equal share, and what a smaller map leaves goes to the larger ones. A folded map still
/// lists the tracked paths that `texts`, the goal and the issue, name.
pub(super) fn section(
    maps: &BTreeMap<String, FileMap>,
    project: Option<&Project>,
    texts: &[&str],
) -> String {
    let wanted = |key: &str| {
        project.is_none_or(|project| {
            key.split_once('/').is_some_and(|(host, slug)| {
                let repo = crate::project::StepRepo {
                    host: Some(host.to_owned()),
                    slug: slug.to_owned(),
                };
                project.rank(&repo).is_some()
            })
        })
    };
    let mut bodies: Vec<_> = maps
        .iter()
        .filter(|(key, _)| wanted(key))
        .map(|(key, map)| {
            let named = map.named(texts);
            let text = map.text(MAX_MAPS, &named);
            (key, map, named, text)
        })
        .collect();
    if bodies.is_empty() {
        return String::new();
    }
    bodies.sort_by_key(|(_, _, _, text)| chars(text));
    let mut budget = MAX_MAPS;
    let mut maps_left = bodies.len();
    let mut shown = BTreeMap::new();
    for (key, map, named, mut text) in bodies {
        let share = budget / maps_left;
        if chars(&text) > share {
            text = map.text(share, &named);
        }
        // The limit only cuts what redacting or escaping a path made longer than its share.
        let body = redacted(&text);
        budget -= chars(&body).min(share);
        maps_left -= 1;
        shown.insert(key, wrap_limited("repository map", &body, share));
    }
    let mut section = String::from("\n\n## Repository maps (tracked paths only)");
    for text in shown.values() {
        section += "\n\n";
        section += text;
    }
    section
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The directory `path` is in, empty for the root.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The directories of `files` by path, with the root as the empty one. Those of `pinned`,
/// listed apart, count in their directories' paths but aren't among their files.
fn tree<'a>(files: &[&'a str], pinned: &HashSet<&str>) -> HashMap<&'a str, Dir<'a>> {
    let mut dirs: HashMap<&str, Dir> = HashMap::from([("", Dir::default())]);
    for &file in files {
        let mut dir = parent(file);
        if !pinned.contains(file) {
            dirs.entry(dir).or_default().files.push(file);
        }
        loop {
            let entry = dirs.entry(dir).or_default();
            entry.paths += 1;
            if dir.is_empty() {
                break;
            }
            let new = entry.paths == 1;
            let above = parent(dir);
            if new {
                dirs.entry(above).or_default().dirs.push(dir);
            }
            dir = above;
        }
    }
    dirs
}

/// `file`'s line, one even when its name contains a newline. A name the prompt would change is
/// quoted and escaped: one that ends in whitespace, as the end of the map is trimmed, or has a
/// hidden character, which the envelope removes. So is one with a backslash or a quote, so
/// that no two paths have the same line.
fn file_line(file: &str) -> String {
    let special =
        |c: char| c.is_control() || crate::hidden::is_format(c) || matches!(c, '\\' | '"');
    if file.ends_with(char::is_whitespace) || file.contains(special) {
        format!("{file:?}\n")
    } else {
        format!("{file}\n")
    }
}

fn dir_line(dir: &str, paths: usize) -> String {
    let shown = file_line(&format!("{dir}/"));
    format!("{} ({paths} tracked paths)\n", shown.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(name: &str, files: &[String]) -> (String, FileMap) {
        let repo = crate::github::Repo {
            name: name.into(),
            slug: format!("acme/{name}"),
            host: "github.com".into(),
            path: name.into(),
            branch: "main".into(),
        };
        let listed = files.iter().map(|file| format!("{file}\0")).collect();
        let map = FileMap::new(&repo, "0123456789", listed);
        (format!("github.com/acme/{name}"), map)
    }

    fn numbered(dir: &str, count: usize) -> impl Iterator<Item = String> {
        (0..count).map(move |n| format!("{dir}/{n:04}.rs"))
    }

    /// The text of each map in `section`, in order.
    fn bodies(section: &str) -> Vec<&str> {
        section
            .split("<external_content source=\"repository map\">\n")
            .skip(1)
            .map(|rest| rest.split_once("\n</external_content>").unwrap().0)
            .collect()
    }

    #[test]
    fn a_map_folds_only_the_directories_that_do_not_fit_at_any_depth() {
        let mut files: Vec<String> = numbered("src/generated", 900).collect();
        for module in 0..30 {
            files.extend(numbered(&format!("src/m{module:02}/inner"), 50));
        }
        files.push("evidence/index.json".into());
        files.extend(numbered("evidence/claims", 700));
        let (_, map) = map("app", &files);
        let text = map.text(MAX_MAPS, &HashSet::new());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1..4],
            [
                "Map folded: the repository tracks 3101 paths.",
                "src/generated/ (900 tracked paths)",
                "evidence/claims/ (700 tracked paths)",
            ]
        );
        // All the other paths are listed.
        assert_eq!(lines.len(), 4 + 1501);
        assert!(lines.contains(&"evidence/index.json"));
        assert!(lines.contains(&"src/m29/inner/0049.rs"));
    }

    #[test]
    fn the_maps_share_one_character_budget_that_small_maps_leave_to_large_ones() {
        let long = "x".repeat(60);
        let large = |name: &str| {
            let mut files = vec!["Cargo.toml".to_owned()];
            for dir in 0..30 {
                files.extend(numbered(&format!("src/{long}{dir:02}"), 50));
            }
            map(name, &files)
        };
        let small = map("small", &["src/main.rs".to_owned()]);
        let flat: Vec<String> = (0..1500).map(|n| format!("{long}{n:04}")).collect();
        let maps = BTreeMap::from([large("a"), large("b"), map("flat", &flat), small]);

        let text = section(&maps, None, &[]);
        let bodies = bodies(&text);
        assert_eq!(bodies.len(), 4);
        let total: usize = bodies.iter().map(|body| chars(body)).sum();
        assert!(total <= MAX_MAPS && total > MAX_MAPS * 3 / 4, "{total}");
        for body in &bodies[..2] {
            assert!(body.contains("Map folded: the repository tracks 1501 paths.\n"));
            assert!(body.contains("/ (50 tracked paths)\n"));
            assert!(body.contains("/0049.rs"));
            assert!(body.lines().any(|line| line == "Cargo.toml"));
        }
        // A root that can't be folded further is cut, with the rest counted.
        let listed = bodies[2].lines().filter(|l| l.starts_with(&long)).count();
        let rest = format!("\n./ ({} more tracked paths)", 1500 - listed);
        assert!(listed > 0 && bodies[2].ends_with(&rest));
        assert_eq!(
            bodies[3],
            "Folder small (github.com/acme/small at 0123456):\nsrc/main.rs"
        );
    }

    #[test]
    fn hidden_characters_in_mapped_names_are_escaped_so_the_prompt_keeps_them() {
        let mut files = vec![
            "src/par\u{200b}ser.rs".to_owned(),
            "src/parser.rs".to_owned(),
            "src/par\u{200b}ser.rs ".to_owned(),
        ];
        for (first, last) in crate::hidden::FORMAT {
            files.extend([format!("a{first}b"), format!("a{last}b")]);
        }
        let folded: Vec<String> = numbered("gen\u{200b}erated", 2001).collect();
        let maps = BTreeMap::from([map("app", &files), map("folded", &folded)]);

        let text = section(&maps, None, &[]);
        assert!(!text.contains(crate::hidden::is_format));
        // No note after an envelope that hidden characters were removed.
        assert!(text.ends_with("</external_content>"), "{text}");
        let bodies = bodies(&text);
        let lines: Vec<&str> = bodies[0].lines().skip(1).collect();
        assert_eq!(lines.len(), files.len());
        assert_eq!(
            lines[..3],
            [
                r#""src/par\u{200b}ser.rs""#,
                "src/parser.rs",
                r#""src/par\u{200b}ser.rs ""#,
            ]
        );
        assert!(lines[3..].iter().all(|line| line.starts_with(r#""a\u{"#)));
        assert!(bodies[1].ends_with("\n\"gen\\u{200b}erated/\" (2001 tracked paths)"));
    }

    #[test]
    fn mapped_names_the_prompt_would_change_are_quoted_so_no_two_paths_look_the_same() {
        let files = [
            "a\nb",
            r"a\nb",
            "src/par\u{200b}ser.rs",
            r"src/par\u{200b}ser.rs",
            "src/parser.rs",
            "x ",
            "\"x \"",
        ]
        .map(str::to_owned);
        let mut folded: Vec<String> = numbered("gen\nerated", 2001).collect();
        folded.extend(numbered(r"gen\nerated", 2001));
        let maps = BTreeMap::from([map("app", &files), map("folded", &folded)]);
        let text = section(&maps, None, &[]);
        let bodies = bodies(&text);
        assert_eq!(
            bodies[0].lines().skip(1).collect::<Vec<_>>(),
            [
                r#""a\nb""#,
                r#""a\\nb""#,
                r#""src/par\u{200b}ser.rs""#,
                r#""src/par\\u{200b}ser.rs""#,
                "src/parser.rs",
                r#""x ""#,
                r#""\"x \"""#,
            ]
        );
        assert_eq!(
            bodies[1].lines().skip(2).collect::<Vec<_>>(),
            [
                r#""gen\nerated/" (2001 tracked paths)"#,
                r#""gen\\nerated/" (2001 tracked paths)"#,
            ]
        );
    }

    #[test]
    fn the_paths_the_goal_or_issue_names_are_listed_from_folded_directories_if_tracked() {
        let mut files: Vec<String> = numbered("evidence/claims", 2001).collect();
        files.extend(["src/main.rs", "docs/line reader.md"].map(str::to_owned));
        files.extend(numbered("docs", 2001));
        let maps = BTreeMap::from([map("app", &files)]);
        let texts = [
            "Change `evidence/claims/0007.rs:12`, not evidence/claims/stale.rs.",
            r"See .\evidence\claims\0009.rs, src/main.rs and `docs/line reader.md`.",
            "old/evidence/claims/0011.rs isn't tracked.",
        ];
        let text = section(&maps, None, &texts);
        assert_eq!(
            bodies(&text)[0].lines().skip(1).collect::<Vec<_>>(),
            [
                "Map folded: the repository tracks 4004 paths.",
                "Named by the goal or issue:",
                "evidence/claims/0007.rs",
                "evidence/claims/0009.rs",
                "src/main.rs",
                "docs/line reader.md",
                "Other tracked paths:",
                "docs/ (2002 tracked paths)",
                "evidence/claims/ (2001 tracked paths)",
            ]
        );
    }

    #[test]
    fn named_paths_keep_a_folded_map_within_its_limits_and_its_counts_exact() {
        let files: Vec<String> = (0..2500).map(|n| format!("{n:04}.txt")).collect();
        let maps = BTreeMap::from([map("app", &files)]);
        let one = section(&maps, None, &["Fix 2499.txt"]);
        let one = bodies(&one)[0];
        let named = "Named by the goal or issue:\n2499.txt\nOther tracked paths:\n0000.txt\n";
        assert!(one.contains(named));
        assert_eq!(one.matches(".txt").count(), 1999);
        assert!(one.ends_with("\n./ (501 more tracked paths)"));

        let all = section(&maps, None, &[&files.join(" ")]);
        let all = bodies(&all)[0];
        assert!(all.contains("\n0999.txt\nOther tracked paths:\n1000.txt\n"));
        assert_eq!(all.matches(".txt").count(), 1999);
        assert!(all.ends_with("\n./ (501 more tracked paths)"));
    }

    #[test]
    fn a_plan_in_a_project_gets_only_the_maps_of_its_repositories() {
        let files = ["src/main.rs".to_owned()];
        let maps = BTreeMap::from([map("api", &files), map("other", &files)]);
        let project = |repo: &str| {
            let repos = [repo.to_owned(), "acme/infra".to_owned()];
            Project::new("shop", &repos, &[], None).unwrap()
        };
        let text = section(&maps, Some(&project("Acme/API")), &[]);
        assert!(text.contains("Folder api ("));
        assert!(!text.contains("Folder other ("));
        assert_eq!(section(&maps, Some(&project("acme/web")), &[]), "");
    }
}
