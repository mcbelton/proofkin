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
    fn text(&self, max_chars: usize) -> String {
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

        let dirs = tree(&files);
        let root = &dirs[""];
        let line = |dir: &str| dir_line(dir, dirs[dir].paths);
        let size = |dir: &Dir| dir.files.len() + dir.dirs.len();
        let width = |dir: &Dir| -> usize {
            let files = dir.files.iter().map(|file| chars(&file_line(file)));
            files
                .chain(dir.dirs.iter().map(|dir| chars(&line(dir))))
                .sum()
        };
        let mut entries = size(root);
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
            // Opening a directory of one entry never adds an entry, so it is fine even in a
            // map that is over the limit.
            let fits = (count == 1 || entries - 1 + count <= MAX_ENTRIES)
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

        let visible = files.iter().filter(|file| open.contains(parent(file)));
        let lines = folded
            .iter()
            .map(|dir| (line(dir), dirs[dir].paths))
            .chain(visible.map(|file| (file_line(file), 1)));
        if entries <= MAX_ENTRIES && length <= max_chars {
            text.extend(lines.map(|(line, _)| line));
            return text;
        }
        // Even folded, the root has too many entries: count those that don't fit.
        let rest = |paths: usize| format!("./ ({paths} more tracked paths)\n");
        let mut left = files.len();
        let mut length = chars(&text) + chars(&rest(left));
        for (line, paths) in lines.take(MAX_ENTRIES - 1) {
            length += chars(&line);
            if length > max_chars {
                break;
            }
            text += &line;
            left -= paths;
        }
        text + &rest(left)
    }
}

/// The prompt's section of `maps`, by `host/owner/repo`: those of `project`'s repositories
/// when the plan is in one. Together they hold at most [`MAX_MAPS`] characters. Each may take
/// an equal share, and what a smaller map leaves goes to the larger ones.
pub(super) fn section(maps: &BTreeMap<String, FileMap>, project: Option<&Project>) -> String {
    let wanted = |key: &str| {
        project.is_none_or(|project| {
            let slug = key.split_once('/').map_or(key, |(_, slug)| slug);
            project.repos.iter().any(|r| r.eq_ignore_ascii_case(slug))
        })
    };
    let mut texts: Vec<_> = maps
        .iter()
        .filter(|(key, _)| wanted(key))
        .map(|(key, map)| (key, map, map.text(MAX_MAPS)))
        .collect();
    if texts.is_empty() {
        return String::new();
    }
    texts.sort_by_key(|(_, _, text)| chars(text));
    let mut budget = MAX_MAPS;
    let mut maps_left = texts.len();
    let mut shown = BTreeMap::new();
    for (key, map, mut text) in texts {
        let share = budget / maps_left;
        if chars(&text) > share {
            text = map.text(share);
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

/// The directories of `files` by path, with the root as the empty one.
fn tree<'a>(files: &[&'a str]) -> HashMap<&'a str, Dir<'a>> {
    let mut dirs: HashMap<&str, Dir> = HashMap::from([("", Dir::default())]);
    for &file in files {
        let mut dir = parent(file);
        dirs.entry(dir).or_default().files.push(file);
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

/// `file`'s line, one even when its name contains a newline. A name that ends in whitespace
/// is quoted, as the prompt trims the end of the map. Hidden characters are escaped, as the
/// envelope would remove them and so name another file.
fn file_line(file: &str) -> String {
    if file.ends_with(char::is_whitespace) {
        format!("{file:?}\n")
    } else if file.contains(|c: char| c.is_control() || crate::hidden::is_format(c)) {
        format!("{}\n", file.escape_debug())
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
        let text = map.text(MAX_MAPS);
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

        let text = section(&maps, None);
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

        let text = section(&maps, None);
        assert!(!text.contains(crate::hidden::is_format));
        // No note after an envelope that hidden characters were removed.
        assert!(text.ends_with("</external_content>"), "{text}");
        let bodies = bodies(&text);
        let lines: Vec<&str> = bodies[0].lines().skip(1).collect();
        assert_eq!(lines.len(), files.len());
        assert_eq!(
            lines[..3],
            [
                r"src/par\u{200b}ser.rs",
                "src/parser.rs",
                r#""src/par\u{200b}ser.rs ""#,
            ]
        );
        assert!(lines[3..].iter().all(|line| line.starts_with(r"a\u{")));
        assert!(bodies[1].ends_with("\ngen\\u{200b}erated/ (2001 tracked paths)"));
    }

    #[test]
    fn a_plan_in_a_project_gets_only_the_maps_of_its_repositories() {
        let files = ["src/main.rs".to_owned()];
        let maps = BTreeMap::from([map("api", &files), map("other", &files)]);
        let project = |repo: &str| {
            let repos = [repo.to_owned(), "acme/infra".to_owned()];
            Project::new("shop", &repos, &[], None).unwrap()
        };
        let text = section(&maps, Some(&project("Acme/API")));
        assert!(text.contains("Folder api ("));
        assert!(!text.contains("Folder other ("));
        assert_eq!(section(&maps, Some(&project("acme/web"))), "");
    }
}
