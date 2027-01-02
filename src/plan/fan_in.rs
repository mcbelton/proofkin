//! Steps that apply the work of several earlier steps (`apply=a,b`, #2309): a fan-in starts
//! only once all of them are done, from the first one's work, and its worker merges the others'
//! onto it in the order `apply=` names them. Work they share from an earlier step is merged
//! once: each goes with the part of it already there, so only what it adds is merged.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use super::{Plan, Resume, Step, StepState};
use crate::llm::policy::repository_path;
use crate::llm::{FanIn, JoinRetry, LlmTask, Provider, StepWork};

/// How `apply=` is saved (see [`Step::apply`]): one step's name as a string, as before
/// fan-ins, so that older agents read a run's steps as they did; several as a list; none as
/// null. Either reads back.
pub(crate) mod applied {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<S: Serializer>(apply: &[String], to: S) -> Result<S::Ok, S::Error> {
        match apply {
            [] => to.serialize_none(),
            [one] => to.serialize_str(one),
            several => several.serialize(to),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<String>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Applied {
            One(String),
            Several(Vec<String>),
        }
        Ok(match Option::<Applied>::deserialize(from)? {
            None => Vec::new(),
            Some(Applied::One(one)) if one.is_empty() => Vec::new(),
            Some(Applied::One(one)) => vec![one],
            Some(Applied::Several(several)) => several,
        })
    }
}

/// The work in step `id`'s patch: its own, then that of each step it applies, and theirs, in
/// the order `apply=` names them, each once. The earlier run's work a step starts from
/// (`base=RUN:STEP`) is named `base=RUN:STEP`.
fn work_in(plan: &Plan, id: &str) -> Vec<String> {
    fn walk(plan: &Plan, id: &str, found: &mut Vec<String>) {
        if found.iter().any(|f| f == id) {
            return;
        }
        found.push(id.to_owned());
        let Some(step) = plan.steps.iter().find(|s| s.id == id) else {
            return;
        };
        if let Some(base) = &step.base {
            walk(plan, &format!("base={base}"), found);
        }
        for applied in &step.apply {
            walk(plan, applied, found);
        }
    }
    let mut found = Vec::new();
    walk(plan, id, &mut found);
    found
}

/// Whether the folder of `step`'s model has the work of step `id` in it, as `states` has that
/// work now: `step` applies it, or applies work that was built on this version of it (see
/// [`BuiltOn`]). Work built on an earlier version, from before a sign-off's rework, or with no
/// record of what it was built on, doesn't count.
pub(super) fn holds(states: &BTreeMap<String, StepState>, step: &Step, id: &str) -> bool {
    if !step.runs_model() {
        return false;
    }
    if step.apply.iter().any(|applied| applied == id) {
        return true;
    }
    let Some(StepState::Done {
        patch: Some(patch), ..
    }) = states.get(id)
    else {
        return false;
    };
    let now = version(patch);
    (step.apply.iter())
        .filter_map(|applied| states.get(applied)?.built_on()?.get(id))
        .any(|made_on| *made_on == now)
}

/// What the boss kept of the work of an earlier run's step that a step starts from
/// (`base=RUN:STEP`, see [`super::finished_runs::base_work`]).
pub(super) struct EarlierWork {
    /// The files of `.proofkin/` its patch may change, as [`may_change`] finds them in that run.
    pub(super) may_change: BTreeSet<String>,
    /// The patch of the commit it made, as the run's signed record keeps it.
    pub(super) patch: String,
}

/// Where [`may_change`] reads what the boss recorded of each step's work along a chain, never
/// what a worker says of it.
pub(super) struct Recorded<'a> {
    /// A step of the plan, by its id: the patch of the commit it made, from the commit it
    /// started on, as the boss kept it (its done state, or its own earlier work it is done again
    /// from); None if it made none; an error if the boss can't tell, as when it kept no done
    /// state for it, or no patch of the commit its record names, or that record doesn't check
    /// out.
    pub(super) patch: &'a dyn Fn(&str) -> anyhow::Result<Option<String>>,
    /// An earlier run's step, by `RUN:STEP`.
    pub(super) base: &'a dyn Fn(&str) -> anyhow::Result<EarlierWork>,
}

/// The files of `.proofkin/` step `id`'s patch may change (#2795, #2899): each one a step whose
/// work the patch holds ([`work_in`]: its own, and the chain of earlier work it holds) changed,
/// where every such step that changed it named it as a file it changes
/// ([`super::waits::files_changed`]), as the plan allowed it to. What a step changed is what its
/// own commit changed from the work it started from, as the boss recorded both ([`Recorded`]):
/// each file's part of its patch that isn't, as it is, a part of the patch of the work it
/// started from ([`started_from`]), each such part once, and each part of that work its patch
/// doesn't carry as it is, as when it puts a file back as it was before that work. So a step
/// that puts back a file as a step further up its chain left it, or makes a change of the work
/// it started from again, changed that file. A name a step's own work didn't use allows nothing,
/// not even a later step's change to that file, and the names of steps whose work the patch
/// doesn't hold never count. When the boss can't tell what a step whose work the patch holds
/// changed ([`Recorded::patch`]), the patch may change none. A file two or more of the steps a
/// fan-in applies changed, as git surely reads their work ([`surely_changed`]), not all alike,
/// is taken as merged by the fan-in, from their work: the boss can't merge it again to tell, and
/// the fan-in's worker refuses its own change there unless its step names the file. An earlier
/// run's work it holds (`base=RUN:STEP`) may change what `recorded.base` finds in that run.
/// Paths are read as the worker reads a step's names ([`repository_path`]). Whose work changed a
/// file is found regardless of case, as some workers' file systems compare paths so; a file
/// may be changed by the name every one of them gave it, alike.
pub(super) fn may_change(
    plan: &Plan,
    id: &str,
    recorded: &Recorded,
) -> anyhow::Result<Vec<String>> {
    let works = work_in(plan, id);
    let mut named: HashMap<&str, BTreeSet<String>> = HashMap::new();
    let mut patches: HashMap<&str, String> = HashMap::new();
    let mut unknown = false;
    for work in &works {
        if let Some(base) = work.strip_prefix("base=") {
            let earlier = (recorded.base)(base)?;
            named.insert(work, earlier.may_change);
            patches.insert(work, earlier.patch);
        } else {
            let step = (plan.steps.iter())
                .find(|s| s.id == *work)
                .filter(|s| s.runs_model());
            let names = step.map(|s| super::waits::files_changed(s.own_text()));
            let names = names.iter().flatten().filter_map(|n| repository_path(n));
            named.insert(work, names.collect());
            match (recorded.patch)(work) {
                Ok(Some(patch)) => {
                    patches.insert(work, patch);
                }
                Ok(None) => {}
                Err(_) => unknown = true,
            }
        }
    }
    // What the others changed can't be told apart from what that one did.
    if unknown {
        return Ok(Vec::new());
    }
    let diffs: HashMap<&str, Vec<FileDiff>> = (patches.iter())
        .map(|(work, patch)| (*work, file_diffs(patch)))
        .collect();
    // The steps whose own work changed each file, by its path in lower case.
    let mut changed_by: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for work in &works {
        let Some(own) = diffs.get(work.as_str()) else {
            continue;
        };
        let sources = started_from(plan, work);
        let earlier: Vec<(&str, &FileDiff)> = (sources.iter())
            .filter_map(|source| diffs.get_key_value(source.as_str()))
            .flat_map(|(source, parts)| parts.iter().map(move |part| (*source, part)))
            .collect();
        let merged = match sources.len() {
            0 | 1 => BTreeSet::new(),
            _ => merged_files(&earlier),
        };
        let mut inherited: HashMap<&str, &FileDiff> =
            earlier.iter().map(|(_, part)| (part.text, *part)).collect();
        let mut changed: Vec<&FileDiff> = (own.iter())
            .filter(|diff| inherited.remove(diff.text).is_none())
            .collect();
        changed.extend(inherited.into_values());
        for diff in changed {
            let paths: Vec<String> = (diff.paths.iter())
                .filter_map(|path| repository_path(path))
                .collect();
            // A part that names no file could change any: then none may be changed.
            if paths.is_empty() {
                return Ok(Vec::new());
            }
            for path in paths.into_iter().filter(|path| !merged.contains(path)) {
                let makers = changed_by.entry(path.to_lowercase()).or_default();
                if !makers.contains(&work.as_str()) {
                    makers.push(work);
                }
            }
        }
    }
    let mut allowed = BTreeSet::new();
    for (key, makers) in &changed_by {
        let named_by = |maker: &str| -> BTreeSet<&String> {
            (named.get(maker).into_iter().flatten())
                .filter(|name| name.to_lowercase() == *key)
                .collect()
        };
        let Some((first, others)) = makers.split_first() else {
            continue;
        };
        let mut alike = named_by(first);
        for maker in others {
            let theirs = named_by(maker);
            alike.retain(|name| theirs.contains(name));
        }
        allowed.extend(alike.into_iter().cloned());
    }
    Ok(allowed.into_iter().collect())
}

/// The work step `id` started from, by the names [`work_in`] gives it: the steps it applies, or
/// the earlier run's it starts from (`base=RUN:STEP`).
fn started_from(plan: &Plan, id: &str) -> Vec<String> {
    match plan.steps.iter().find(|s| s.id == id) {
        Some(step) => match &step.base {
            Some(base) => vec![format!("base={base}")],
            None => step.apply.clone(),
        },
        None => Vec::new(),
    }
}

/// The files, by their paths, a fan-in's worker merged from `earlier`, the parts of the work of
/// the steps it applies, each with its step: those two or more of them surely changed
/// ([`surely_changed`]), not all alike.
fn merged_files(earlier: &[(&str, &FileDiff)]) -> BTreeSet<String> {
    let mut changes: BTreeMap<String, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for (work, part) in earlier {
        for path in surely_changed(part.text) {
            let (works, texts) = changes.entry(path).or_default();
            works.insert(*work);
            texts.insert(part.text);
        }
    }
    (changes.into_iter())
        .filter(|(_, (works, texts))| works.len() > 1 && texts.len() > 1)
        .map(|(path, _)| path)
        .collect()
}

/// Has `task` say what its earlier work may change in `.proofkin/` ([`may_change`]): its patch,
/// the work of `patch_from` (the step it applies, `base=RUN:STEP`, or its own id for its own
/// earlier work), what that one's chain changed and named ([`LlmTask::patch_changes`]); each
/// step a fan-in merges, what its own chain changed and named ([`StepWork::changes`]).
pub(super) fn name_makers(
    plan: &Plan,
    task: &mut LlmTask,
    patch_from: Option<&str>,
    recorded: &Recorded,
) -> anyhow::Result<()> {
    task.patch_changes = match patch_from {
        Some(id) if task.patch.is_some() => Some(may_change(plan, id, recorded)?),
        _ => None,
    };
    for work in task.fan_in.iter_mut().flat_map(|f| f.merges.iter_mut()) {
        work.changes = Some(may_change(plan, &work.step, recorded)?);
    }
    Ok(())
}

/// One file's part of a patch, as [`may_change`] reads it to tell whose work changed what: its
/// text, and each path git may take from it ([`diff_paths`]). More paths than git would take
/// only count more steps as changing a file; none means it may change any.
struct FileDiff<'a> {
    text: &'a str,
    paths: Vec<String>,
}

/// `patch`'s parts, one from each `diff --git` line, and what comes before the first.
fn file_diffs(patch: &str) -> Vec<FileDiff<'_>> {
    let mut starts = vec![0];
    let mut at = 0;
    for line in patch.split_inclusive('\n') {
        if at > 0 && line.starts_with("diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    starts.push(patch.len());
    (starts.windows(2))
        .map(|range| &patch[range[0]..range[1]])
        .filter(|text| !text.trim().is_empty())
        .map(|text| FileDiff {
            text: text.trim_end_matches('\n'),
            paths: diff_paths(text),
        })
        .collect()
}

/// The paths a [`FileDiff`]'s text may name: each name git may read from one of its lines
/// ([`header_names`]), with and without the first name git puts before it (`a/`, `b/`).
fn diff_paths(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for name in text.lines().flat_map(header_names) {
        if name.is_empty() || name == "/dev/null" {
            continue;
        }
        if let Some((_, rest)) = name.split_once('/') {
            paths.push(rest.to_owned());
        }
        paths.push(name);
    }
    paths
}

/// The names git may read from `line` of a patch for a file it changes, before it takes off
/// their first name (`a/`, `b/`), and some it wouldn't; none from a line git reads none from.
/// Git takes a `diff --git` line's where both sides name the same file (or a quoted second
/// one), ends a `---` or `+++` line's at a tab or a carriage return, or before a date (GNU
/// diff's: a date, a time and a zone, after a tab or spaces), ends a `rename` or `copy` line's
/// at a carriage return, and takes a quoted name that doesn't close as it is. Found in time
/// and space in proportion to the line's length, however it was made.
fn header_names(line: &str) -> Vec<String> {
    const NAMED: [&str; 8] = [
        "--- ",
        "+++ ",
        "rename from ",
        "rename to ",
        "rename old ",
        "rename new ",
        "copy from ",
        "copy to ",
    ];
    let mut names = Vec::new();
    if let Some(both) = line.strip_prefix("diff --git ") {
        if both.starts_with('"') {
            let (first, rest) = unquote(both);
            let rest = rest.trim_start_matches([' ', '\t', '\r']);
            names.push(first);
            names.push(match rest.starts_with('"') {
                true => unquote(rest).0,
                false => rest.to_owned(),
            });
            return names;
        }
        // Each side, as it is or past its first `/`, is one name once: its length only grows
        // as the first side's does, and the second's only shrinks.
        let first_slash = both.find('/');
        let mut next_slash = None;
        for (at, byte) in both.bytes().enumerate().rev() {
            match byte {
                b'/' => next_slash = Some(at),
                b' ' | b'\t' => {
                    let first = &both[..at];
                    let second = next_slash.map(|slash| &both[slash + 1..]);
                    let first_past = first_slash.filter(|slash| *slash < at);
                    let first_past = first_past.map(|slash| &both[slash + 1..at]);
                    if both[at + 1..] == *first
                        || second == Some(first)
                        || (first_past.is_some() && first_past == second)
                    {
                        names.push(first.to_owned());
                    }
                }
                _ => {}
            }
        }
        // A quoted second side: git reads the first quote, from its first side's start or past
        // its first `/`.
        for from in [0, first_slash.map_or(both.len(), |slash| slash + 1)] {
            if let Some(at) = both[from..].find('"') {
                names.push(unquote(&both[from + at..]).0);
            }
        }
        return names;
    }
    let Some(name) = NAMED.iter().find_map(|start| line.strip_prefix(start)) else {
        return names;
    };
    if name.starts_with('"') {
        names.push(unquote(name).0);
    }
    names.push(name.to_owned());
    let before = |end: &[char]| name.split_once(end).map(|(name, _)| name.to_owned());
    names.extend(before(&['\t', '\r']));
    names.extend(before(&['\r']));
    let mut rest = name;
    for _ in 0..3 {
        let Some(at) = rest.rfind([' ', '\t']) else {
            break;
        };
        rest = &rest[..at];
        names.push(rest.to_owned());
        names.push(rest.trim_end_matches([' ', '\t', '\r']).to_owned());
    }
    names
}

/// A path git quoted (`"..."`, with C escapes), as it is, and what follows its closing quote.
pub(crate) fn unquote(quoted: &str) -> (String, &str) {
    let mut bytes = Vec::new();
    let mut chars = quoted.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => {
                let path = String::from_utf8_lossy(&bytes).into_owned();
                return (path, &quoted[at + 1..]);
            }
            '\\' => match chars.next() {
                Some((_, digit @ '0'..='7')) => {
                    let mut value = digit as u32 - '0' as u32;
                    for _ in 0..2 {
                        match chars.clone().next() {
                            Some((_, d @ '0'..='7')) => {
                                value = value * 8 + (d as u32 - '0' as u32);
                                chars.next();
                            }
                            _ => break,
                        }
                    }
                    bytes.push(value as u8);
                }
                Some((_, escaped)) => {
                    let byte = match escaped {
                        'n' => Some(b'\n'),
                        't' => Some(b'\t'),
                        'r' => Some(b'\r'),
                        'a' => Some(7),
                        'b' => Some(8),
                        'f' => Some(12),
                        'v' => Some(11),
                        _ => None,
                    };
                    match byte {
                        Some(byte) => bytes.push(byte),
                        None => {
                            let mut buf = [0; 4];
                            bytes.extend(escaped.encode_utf8(&mut buf).as_bytes());
                        }
                    }
                }
                None => break,
            },
            c => {
                let mut buf = [0; 4];
                bytes.extend(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    (quoted.to_owned(), "")
}

/// The files git surely reads `text`, one file's part of a patch, as changing: those its header
/// names, the lines from its `diff --git` line that git reads as that (never a hunk's), when git
/// reads them as written. Its `---` and `+++` lines' names past their first name (`a/`, `b/`) and
/// its `rename` and `copy` lines' as they are, or else the name both sides of its `diff --git`
/// line give, as git's `git_header_name` finds it. None when it has no `diff --git` line, or one
/// of those names could be read otherwise: quoted, with a tab, a carriage return or another
/// space git may end it at, or not a [`repository_path`] as it is.
fn surely_changed(text: &str) -> Vec<String> {
    const HEADER: [&str; 7] = [
        "old mode ",
        "new mode ",
        "deleted file mode ",
        "new file mode ",
        "similarity index ",
        "dissimilarity index ",
        "index ",
    ];
    let as_written = |name: &str, past_first: bool| {
        if name.contains(|c: char| c == '"' || (c.is_ascii_whitespace() && c != ' ')) {
            return None;
        }
        let name = match past_first {
            true => &name[name.find('/')? + 1..],
            false => name,
        };
        repository_path(name).filter(|path| path == name)
    };
    let mut lines = text.split('\n');
    let Some(both) = lines.next().and_then(|l| l.strip_prefix("diff --git ")) else {
        return Vec::new();
    };
    let (mut old, mut new) = (None, None);
    for line in lines {
        let (side, name, past_first) = if let Some(name) = line.strip_prefix("--- ") {
            (&mut old, name, true)
        } else if let Some(name) = line.strip_prefix("+++ ") {
            (&mut new, name, true)
        } else if let Some(name) = ["rename from ", "rename old ", "copy from "]
            .iter()
            .find_map(|start| line.strip_prefix(start))
        {
            (&mut old, name, false)
        } else if let Some(name) = ["rename to ", "rename new ", "copy to "]
            .iter()
            .find_map(|start| line.strip_prefix(start))
        {
            (&mut new, name, false)
        } else if HEADER.iter().any(|h| line.starts_with(h)) {
            continue;
        } else {
            break;
        };
        if past_first && name == "/dev/null" {
            continue;
        }
        if past_first && side.is_some() {
            continue;
        }
        let Some(name) = as_written(name, past_first) else {
            return Vec::new();
        };
        *side = Some(name);
    }
    if old.is_none() && new.is_none() {
        return git_header_name(both).into_iter().collect();
    }
    let mut paths: Vec<String> = old.into_iter().chain(new).collect();
    paths.dedup();
    paths
}

/// The name git's `git_header_name` gives a `diff --git` line's two sides, `both`, unquoted: the
/// first, past its first name, that the second, past its first name, is exactly; None if a side
/// is quoted or has a carriage return, or it isn't a [`repository_path`] as it is.
fn git_header_name(both: &str) -> Option<String> {
    if both.contains(['"', '\r']) {
        return None;
    }
    fn past_first(side: &str) -> Option<&str> {
        match side.find('/') {
            Some(0) | None => None,
            Some(at) => Some(&side[at + 1..]),
        }
    }
    let name = past_first(both)?;
    for (at, byte) in name.bytes().enumerate() {
        if byte != b' ' && byte != b'\t' {
            continue;
        }
        let rest = &name[at + 1..];
        if rest.is_empty() {
            return None;
        }
        if past_first(rest)? == &name[..at] {
            let found = &name[..at];
            return repository_path(found).filter(|path| path == found);
        }
    }
    None
}

/// The work `step` starts from, as `states` has it: the patch of the first step it applies,
/// and for a fan-in, the others' work its worker merges onto it, in order (see [`FanIn`]).
/// Each of those goes with the work it shares with what is merged before it, the most of it
/// one earlier step made (an earlier step's both build on, or an earlier run's both start
/// from, which `base_patch` gives, by `RUN:STEP`), so that only what it adds is merged; one
/// whose work is there already isn't merged again. Fails with the name of a step it applies
/// that left no patch.
///
/// Work counts as shared, or there already, only in the version that is there: each done
/// step's state keeps what the work it started from was made on (see [`BuiltOn`]), saved with
/// the run, so that one built on a version of a step's work that was done again since (a
/// sign-off's rework, say) is merged whole, and what changed between them reaches the worker
/// as conflicts rather than being undone, after a restart or a resume too (#2480). A step
/// whose state has no record, as in runs from before it was kept, is taken to have only its
/// own work: it is merged whole, never skipped or merged as what it adds. Also gives what
/// `step` starts from, for its state once it is done.
pub(super) fn applied_work(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    base_patch: impl Fn(&str) -> Option<String>,
) -> Result<(Option<String>, Option<FanIn>, BuiltOn), String> {
    let patch_of = |work: &str| match work.strip_prefix("base=") {
        Some(base) => base_patch(base),
        None => match states.get(work) {
            Some(StepState::Done { patch, .. }) => patch.clone(),
            _ => None,
        },
    };
    // The work in `id`'s patch, each by the version of it that is there.
    let has = |id: &str| -> BuiltOn {
        let mut has = states
            .get(id)
            .and_then(StepState::built_on)
            .cloned()
            .unwrap_or_default();
        if let Some(patch) = patch_of(id) {
            has.insert(id.to_owned(), version(&patch));
        }
        has
    };
    let Some((first, others)) = step.apply.split_first() else {
        let base = step.base.as_ref().map(|base| format!("base={base}"));
        let from = base.iter().flat_map(|base| has(base)).collect();
        return Ok((None, None, from));
    };
    let patch = patch_of(first).ok_or_else(|| first.clone())?;
    let mut there = has(first);
    // The work the plan says is there: that of a step that left no patch is.
    let mut planned = work_in(plan, first);
    // Work there in two versions: neither counts as there.
    let mut mixed = Vec::new();
    let mut merges = Vec::new();
    for other in others {
        let Some(theirs) = patch_of(other) else {
            if planned.contains(other) {
                continue;
            }
            return Err(other.clone());
        };
        if there.get(other) == Some(&version(&theirs)) {
            continue;
        }
        planned.extend(work_in(plan, other));
        let made = has(other);
        // Of the earlier work in it that is there already, in the same version as now, that of
        // the step with the most.
        let mut shared: Option<(usize, String)> = None;
        for earlier in work_in(plan, other).iter().skip(1) {
            let Some(made_on) = made.get(earlier).filter(|v| there.get(earlier) == Some(v)) else {
                continue;
            };
            let size = work_in(plan, earlier).len();
            if shared.as_ref().is_some_and(|(most, _)| *most >= size) {
                continue;
            }
            if let Some(patch) = patch_of(earlier).filter(|p| version(p) == *made_on) {
                shared = Some((size, patch));
            }
        }
        merges.push(StepWork {
            step: other.clone(),
            patch: theirs,
            shared: shared.map(|(_, patch)| patch),
            changes: None,
        });
        for (work, made_on) in made {
            match there.get(&work) {
                Some(v) if *v != made_on => {
                    there.remove(&work);
                    mixed.push(work);
                }
                None if !mixed.contains(&work) => {
                    there.insert(work, made_on);
                }
                _ => {}
            }
        }
    }
    let fan_in = (!merges.is_empty()).then(|| FanIn {
        first: first.clone(),
        merges,
    });
    Ok((Some(patch), fan_in, there))
}

/// What `step` starts from in a run of `plan` whose steps are in `states`, with the evidence runs
/// in `runs_dir`, as it is sent: kept work of it built on other versions isn't gone on from (see
/// [`super::Retries`]). None if work it applies is missing.
pub(crate) fn starts_from(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    runs_dir: &Path,
) -> Option<BuiltOn> {
    let earlier_run = |base: &str| super::base_patch(runs_dir, base).ok();
    let (_, _, from) = applied_work(plan, step, states, earlier_run).ok()?;
    Some(from)
}

/// How many attempts a fan-in makes when its step names none (#2974): a second, told what
/// failed, for checks that fail on the joined work, such as a struct literal from one side
/// without the field the other added.
const JOIN_ATTEMPTS: u32 = 2;

/// Whether `step` is a fan-in its model runs: one that applies the work of several steps.
pub(super) fn joins(step: &Step) -> bool {
    step.apply.len() > 1 && step.runs_model()
}

/// For conventions checks, count the limit of one Copilot attempt when a model step sets
/// no `timeout=`. Other providers and pull request steps have no such default.
pub(super) fn default_timeout(step: &Step) -> Option<u64> {
    (step.runs_model() && step.provider == Provider::Copilot)
        .then_some(crate::llm::copilot::TASK_TIMEOUT.as_secs())
}

/// The attempts `step`'s task makes: those its `attempts=` names, else a fan-in's
/// [`JOIN_ATTEMPTS`] (#2974). Only an attempt whose checks fail costs another.
pub(super) fn attempts(step: &Step) -> Option<u32> {
    step.attempts
        .or_else(|| joins(step).then_some(JOIN_ATTEMPTS))
}

/// For a fan-in `step` (#2974), the plan's code model its attempts after one whose checks failed
/// run on: the model the first step it applies that names one on the fan-in's own provider names,
/// in `apply=` order, with that step's reasoning effort; if none names one, the worker's default.
/// Never the model the fan-in itself names, which is light for the common case of a merge with
/// nothing to fix, nor another provider's model, which the fan-in's provider can't run.
pub(super) fn join_retry(plan: &Plan, step: &Step) -> Option<JoinRetry> {
    if !joins(step) {
        return None;
    }
    let coded = (step.apply.iter())
        .filter_map(|id| plan.steps.iter().find(|s| s.id == *id))
        .find(|s| s.model.is_some() && s.provider == step.provider);
    Some(JoinRetry {
        model: coded.and_then(|s| s.model.clone()),
        effort: coded.and_then(|s| s.effort.clone()),
    })
}

/// What the work of each step of a run going on after a restart, or resuming a stopped one,
/// started from (see [`applied_work`]), as `resume` keeps it (#2480): a finished step's by its
/// result, one it had sent by what it was sent with, and one done again from its earlier work
/// by what that started from. A step with none of these has no record, and a fan-in merges its
/// work whole.
pub(super) fn kept(resume: &Resume) -> HashMap<String, BuiltOn> {
    let redo =
        (resume.redo.iter()).filter_map(|(id, rework)| Some((id, rework.built_on.as_ref()?)));
    let sent = (resume.sent.iter()).filter_map(|(id, sent)| Some((id, sent.built_on.as_ref()?)));
    let finished = (resume.finished.iter()).filter_map(|(id, state)| Some((id, state.built_on()?)));
    // The latest says it: a step sent again, or done since, started from what that one did.
    redo.chain(sent)
        .chain(finished)
        .map(|(id, from)| (id.clone(), from.clone()))
        .collect()
}

/// The work a step's patch was made on (see [`applied_work`]): each step's, or earlier run's
/// (`base=RUN:STEP`), by the [`version`] of its patch then. Kept in the step's done state and
/// the run's record (see [`StepState::built_on`]).
pub(super) type BuiltOn = BTreeMap<String, String>;

/// Which version of a step's work `patch` is: its SHA-256, the same on every release, as it is
/// kept with the run.
fn version(patch: &str) -> String {
    crate::evidence::sha256_hex(patch.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Step `id`, done, its work `patch`.
    fn done(id: &str, patch: Option<&str>) -> (String, StepState) {
        let state = StepState::Done {
            peer: "w1".into(),
            output: format!("did {id}"),
            evidence: None,
            verified: true,
            patch: patch.map(Into::into),
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        (id.to_owned(), state)
    }

    fn work(step: &str, patch: &str, shared: Option<&str>) -> StepWork {
        StepWork {
            step: step.into(),
            patch: patch.into(),
            shared: shared.map(Into::into),
            changes: None,
        }
    }

    /// Step `id` of `plan` sent as `states` are now, then done with its work `patch`: its state
    /// keeps what that work started from was made on, as a run's does.
    fn ran(
        plan: &Plan,
        states: &mut BTreeMap<String, StepState>,
        id: &str,
        patch: &str,
        base: impl Fn(&str) -> Option<String>,
    ) {
        let step = plan.steps.iter().find(|s| s.id == id).unwrap();
        let (_, _, from) = applied_work(plan, step, states, base).unwrap();
        let (id, state) = done(id, Some(patch));
        states.insert(id, state.built_on_with(Some(from)));
    }

    /// A plan whose `core` a sign-off asks to change after `docs` was built on it, and whose
    /// `join` merges `docs` onto it after that.
    const REWORKED: &str = "core @w1:app Write the export\n\
         docs after core @w1:app apply=core Document its API\n\
         tests after core @w1:app apply=core Test it\n\
         ok after core approve @me Is the export right?\n\
         join after core,docs,ok @w1:app apply=core,docs Join them\n\
         back after core,docs,ok @w1:app apply=docs,core Join them the other way\n\
         both after docs,tests @w1:app apply=docs,tests Join the two";

    /// Run `REWORKED` up to its `join`: `core` made `V1`, and `docs` and `tests` built on it.
    fn built() -> (Plan, BTreeMap<String, StepState>) {
        let plan = Plan::parse(REWORKED).unwrap();
        let no_base = |_: &str| None;
        let mut states = BTreeMap::new();
        ran(&plan, &mut states, "core", "V1", no_base);
        ran(&plan, &mut states, "docs", "V1+D", no_base);
        ran(&plan, &mut states, "tests", "V1+T", no_base);
        (plan, states)
    }

    /// As [`built`], then `ok` asked for changes and `core` was done again from its work, as
    /// `V2`.
    fn reworked() -> (Plan, BTreeMap<String, StepState>) {
        let (plan, mut states) = built();
        // Done again from its earlier work, it keeps what that started from.
        let first = states["core"].built_on().cloned();
        let (id, again) = done("core", Some("V2"));
        states.insert(id, again.built_on_with(first));
        let (id, approved) = done("ok", None);
        states.insert(id, approved);
        (plan, states)
    }

    /// Issue #2309: a fan-in starts from the work of the first step it applies and merges the
    /// others' onto it in the order `apply=` names them. The work they share from an earlier
    /// step goes with each, so only what it adds is merged; work there already isn't merged
    /// again; and one that starts from the same earlier run's work as the first shares that.
    /// A step it applies that left no patch is named.
    #[test]
    fn a_fan_in_starts_from_the_first_steps_work_and_merges_the_others_in_order() {
        let plan = Plan::parse(
            "a @w1:app Lay the ground\n\
             b after a @w1:app apply=a Write the core\n\
             c after a @w1:app apply=a Write the tests\n\
             d @w1:app Write the docs\n\
             join after b,c,d @w1:app apply=c,d,b Join them\n\
             again after b,a @w1:app apply=b,a Join what b has already\n\
             e @w1:app base=r1:x Go on from x\n\
             f @w1:app base=r1:x Go on from x too\n\
             g after e,f @w1:app apply=e,f Join e and f",
        )
        .unwrap();
        let base = |base: &str| (base == "r1:x").then(|| "X".to_owned());
        // Each step keeps what the work it started from was made on, as in a run.
        let mut states = BTreeMap::new();
        for (id, patch) in [
            ("a", "A"),
            ("b", "A+B"),
            ("c", "A+C"),
            ("d", "D"),
            ("e", "X+E"),
            ("f", "X+F"),
        ] {
            ran(&plan, &mut states, id, patch, base);
        }
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let applied = |id: &str, states: &BTreeMap<String, StepState>| {
            applied_work(&plan, step(id), states, base).map(|(patch, fan_in, _)| (patch, fan_in))
        };
        let (patch, fan_in) = applied("join", &states).unwrap();
        assert_eq!(patch.as_deref(), Some("A+C"));
        let fan_in = fan_in.unwrap();
        assert_eq!(fan_in.first, "c");
        assert_eq!(
            fan_in.merges,
            [work("d", "D", None), work("b", "A+B", Some("A"))]
        );
        // b's work has a's: nothing is left to merge.
        assert_eq!(applied("again", &states), Ok((Some("A+B".into()), None)));
        let (patch, fan_in) = applied("g", &states).unwrap();
        assert_eq!(patch.as_deref(), Some("X+E"));
        assert_eq!(fan_in.unwrap().merges, [work("f", "X+F", Some("X"))]);
        // One step, as before: its patch alone.
        assert_eq!(applied("b", &states), Ok((Some("A".into()), None)));
        assert_eq!(applied("a", &states), Ok((None, None)));
        let mut empty = states.clone();
        empty.extend([done("d", None)]);
        assert_eq!(applied("join", &empty), Err("d".to_owned()));
    }

    /// A patch that adds `path` with one line, `line`, as git writes it.
    fn adds(path: &str, line: &str) -> String {
        format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\nindex 0000000..1111111\n\
             --- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+{line}\n"
        )
    }

    /// The patch of each step of `states` that left one, as the boss keeps it; an error for one
    /// that isn't done.
    fn kept_patch(
        states: &BTreeMap<String, StepState>,
        id: &str,
    ) -> anyhow::Result<Option<String>> {
        match states.get(id) {
            Some(StepState::Done { patch, .. }) => Ok(patch.clone()),
            _ => anyhow::bail!("step {id} isn't done"),
        }
    }

    /// Issue #2795, #2899: of `.proofkin/`, a step's earlier work may change the files the steps
    /// whose work it holds changed and named: along its chain (the step it applies, and the ones
    /// that one applied), with an earlier run's it starts from; a fan-in's merged step by its own
    /// chain; and never the files the plan's other steps name. An earlier run's that can't be
    /// read fails.
    #[test]
    fn earlier_work_may_change_the_files_named_along_its_own_chain_only() {
        let plan = Plan::parse(
            "links @w1:app Change .proofkin/plan-conventions.md.\n\
             review after links @w1:app apply=links Change README.md.\n\
             skills @w1:app base=r1:x Change .proofkin/skills/x.md.\n\
             other @w1:app Change .proofkin/skills/y.md.\n\
             join after review,skills @w1:app apply=review,skills Change docs/trust.md.",
        )
        .unwrap();
        let conventions = adds(".proofkin/plan-conventions.md", "Link docs.");
        let readme = adds("README.md", "See docs.");
        let x = adds("docs/x.md", "X.");
        let skill = adds(".proofkin/skills/x.md", "A skill.");
        let trust = adds("docs/trust.md", "Trust.");
        let states: BTreeMap<String, StepState> = [
            done("links", Some(conventions.as_str())),
            done("review", Some(format!("{conventions}{readme}").as_str())),
            done("skills", Some(format!("{x}{skill}").as_str())),
            done("other", Some(adds(".proofkin/skills/y.md", "Y.").as_str())),
            done(
                "join",
                Some(format!("{conventions}{readme}{x}{skill}{trust}").as_str()),
            ),
        ]
        .into();
        let patch = |id: &str| kept_patch(&states, id);
        let base = |base: &str| -> anyhow::Result<EarlierWork> {
            assert_eq!(base, "r1:x");
            Ok(EarlierWork {
                may_change: BTreeSet::from(["docs/x.md".to_owned()]),
                patch: x.clone(),
            })
        };
        let recorded = Recorded {
            patch: &patch,
            base: &base,
        };
        let named = |id: &str| may_change(&plan, id, &recorded).unwrap();
        assert_eq!(named("links"), [".proofkin/plan-conventions.md"]);
        // review applies links: its own earlier work holds links' too.
        assert_eq!(
            named("review"),
            [".proofkin/plan-conventions.md", "README.md"]
        );
        // join starts from review's work and merges skills', each by its own chain.
        assert_eq!(named("skills"), [".proofkin/skills/x.md", "docs/x.md"]);
        assert_eq!(
            named("join"),
            [
                ".proofkin/plan-conventions.md",
                ".proofkin/skills/x.md",
                "README.md",
                "docs/trust.md",
                "docs/x.md",
            ]
        );
        let unread = |_: &str| -> anyhow::Result<EarlierWork> { anyhow::bail!("no run r1") };
        let unreadable = Recorded {
            patch: &patch,
            base: &unread,
        };
        assert!(may_change(&plan, "skills", &unreadable).is_err());
        assert!(may_change(&plan, "review", &unreadable).is_ok());
    }

    /// What step `id` of the plan `text` may change, `states` its steps' done states.
    fn may_change_in(text: &str, states: &[(String, StepState)], id: &str) -> Vec<String> {
        let plan = Plan::parse(text).unwrap();
        let states: BTreeMap<String, StepState> = states.iter().cloned().collect();
        let patch = |id: &str| kept_patch(&states, id);
        let no_base = |_: &str| -> anyhow::Result<EarlierWork> { unreachable!() };
        let recorded = Recorded {
            patch: &patch,
            base: &no_base,
        };
        may_change(&plan, id, &recorded).unwrap()
    }

    /// Review of #2899: `a` adds and names `.proofkin/x.md`; `b`, which applies a's work and
    /// doesn't name it, removes it again, so its patch has no part for it. Putting it back as it
    /// was before a's work is b's change: b's work may not change x, so a fan-in that merges
    /// b's work onto a's can't take the removal by a's name.
    #[test]
    fn a_step_that_undoes_a_proofkin_file_its_chain_made_changed_it() {
        let text = "a @w1:app Change .proofkin/x.md.\n\
                    b after a @w1:app apply=a Change README.md.";
        let states = [
            done("a", Some(adds(".proofkin/x.md", "A.").as_str())),
            done("b", Some(adds("README.md", "B.").as_str())),
        ];
        assert_eq!(may_change_in(text, &states, "a"), [".proofkin/x.md"]);
        assert_eq!(may_change_in(text, &states, "b"), ["README.md"]);
    }

    /// Review of #2899: when the boss can't tell what a step whose work the patch holds made (it
    /// isn't done, so the boss kept no patch of it), what the others made can't be told apart
    /// from it: the patch may change nothing, not even by the names of the steps after it.
    #[test]
    fn work_holding_a_step_the_boss_cant_tell_the_work_of_may_change_nothing() {
        let text = "a @w1:app Change README.md.\n\
                    b after a @w1:app apply=a Change .proofkin/x.md.";
        let both = format!(
            "{}{}",
            adds(".proofkin/x.md", "A."),
            adds("README.md", "B.")
        );
        let states = [done("b", Some(both.as_str()))];
        assert!(may_change_in(text, &states, "b").is_empty());
    }

    /// Review of #2899: a file is changed by the name every step that changed it gave it, alike.
    /// `a` names `.proofkin/x.md`, `b` only `.proofkin/X.md`, a file of its own where paths'
    /// case counts: b's change to x is allowed by neither name.
    #[test]
    fn a_proofkin_file_two_steps_changed_needs_the_same_name_from_both() {
        let text = "a @w1:app Change .proofkin/x.md.\n\
                    b after a @w1:app apply=a Change .proofkin/X.md.";
        let states = [
            done("a", Some(adds(".proofkin/x.md", "A.").as_str())),
            done("b", Some(adds(".proofkin/x.md", "A and B.").as_str())),
        ];
        let allowed = may_change_in(text, &states, "b");
        assert!(allowed.is_empty(), "{allowed:?}");
        let alike = text.replace("X.md", "x.md");
        assert_eq!(may_change_in(&alike, &states, "b"), [".proofkin/x.md"]);
    }

    /// Review of #2899: names and paths are read as the worker reads a step's names, `..` and
    /// all. `a` names `.proofkin/skills/../x.md` and adds `.proofkin/x.md`: its work may change
    /// it. `b`, which applies a's work and doesn't name it, changes it by the path
    /// `.proofkin/b/../x.md`: that change is b's, and b's work may not change x.
    #[test]
    fn a_proofkin_files_name_and_path_are_read_as_the_worker_reads_them() {
        let text = "a @w1:app Change .proofkin/skills/../x.md.\n\
                    b after a @w1:app apply=a Change README.md.";
        let a = adds(".proofkin/x.md", "A.");
        let b = format!(
            "{a}diff --git a/.proofkin/b/../x.md b/.proofkin/b/../x.md\n\
             index 1111111..2222222 100644\n--- a/.proofkin/b/../x.md\n\
             +++ b/.proofkin/b/../x.md\n@@ -1 +1 @@\n-A.\n+Planted.\n"
        );
        let states = [done("a", Some(a.as_str())), done("b", Some(b.as_str()))];
        assert_eq!(may_change_in(text, &states, "a"), [".proofkin/x.md"]);
        let allowed = may_change_in(text, &states, "b");
        assert!(
            !allowed.contains(&".proofkin/x.md".to_owned()),
            "{allowed:?}"
        );
    }

    /// Review of #2899: a file counts as merged by a fan-in only where the steps it applies
    /// changed it as git surely reads their work, by the header of each one's part, never by a
    /// hunk's line that reads like one. `a` and `b` name `.proofkin/x.md` but each only adds to
    /// README.md a line `++ b/.proofkin/x.md` (in their patches, `+++ b/.proofkin/x.md`): the
    /// x that `join`, which names no file, adds is join's own change, which its work may not
    /// make.
    #[test]
    fn a_fan_in_merges_only_the_files_its_steps_headers_name() {
        let text = "a @w1:app Change .proofkin/x.md. Change README.md.\n\
                    b @w1:app Change .proofkin/x.md. Change README.md.\n\
                    join after a,b @w1:app apply=a,b Join them.";
        let readme = |lines: &str| {
            format!(
                "diff --git a/README.md b/README.md\nindex 1111111..2222222 100644\n\
                 --- a/README.md\n+++ b/README.md\n@@ -1 +1,{} @@\n README\n{lines}",
                lines.lines().count() + 1
            )
        };
        let a = readme("+++ b/.proofkin/x.md\n+A\n");
        let b = readme("+++ b/.proofkin/x.md\n+B\n");
        let join = format!(
            "{}{}",
            readme("+++ b/.proofkin/x.md\n+A\n+++ b/.proofkin/x.md\n+B\n"),
            adds(".proofkin/x.md", "Planted.")
        );
        let states = [
            done("a", Some(a.as_str())),
            done("b", Some(b.as_str())),
            done("join", Some(join.as_str())),
        ];
        let allowed = may_change_in(text, &states, "join");
        assert!(
            !allowed.contains(&".proofkin/x.md".to_owned()),
            "{allowed:?}"
        );
        assert_eq!(
            may_change_in(text, &states, "a"),
            [".proofkin/x.md", "README.md"]
        );
    }

    /// Issue #2795: a fan-in's task says, for the patch it starts from, what the chain of the step
    /// it applies first changed and named, and for each step it merges, what that one's chain
    /// did; a task with no earlier work says nothing, so its worker checks against the step's own
    /// names.
    #[test]
    fn a_fan_ins_task_names_each_works_files_by_the_steps_that_made_it() {
        let plan = Plan::parse(
            "links @w1:app Change .proofkin/plan-conventions.md.\n\
             skills @w1:app Change .proofkin/skills/x.md.\n\
             join after links,skills @w1:app apply=links,skills Change docs/trust.md.",
        )
        .unwrap();
        let states: BTreeMap<String, StepState> = [
            done(
                "links",
                Some(adds(".proofkin/plan-conventions.md", "Link docs.").as_str()),
            ),
            done(
                "skills",
                Some(adds(".proofkin/skills/x.md", "A skill.").as_str()),
            ),
        ]
        .into();
        let patch = |id: &str| kept_patch(&states, id);
        let no_base = |_: &str| -> anyhow::Result<EarlierWork> { unreachable!() };
        let recorded = Recorded {
            patch: &patch,
            base: &no_base,
        };
        let mut task = LlmTask::new(crate::llm::Provider::Copilot, "join");
        task.patch = Some("links' work".into());
        task.fan_in = Some(FanIn {
            first: "links".into(),
            merges: vec![work("skills", "skills' work", None)],
        });
        name_makers(&plan, &mut task, Some("links"), &recorded).unwrap();
        let names = |files: &[&str]| Some(files.iter().map(|&f| f.to_owned()).collect());
        assert_eq!(
            task.patch_changes,
            names(&[".proofkin/plan-conventions.md"])
        );
        assert_eq!(
            task.fan_in.unwrap().merges[0].changes,
            names(&[".proofkin/skills/x.md"])
        );

        let mut fresh = LlmTask::new(crate::llm::Provider::Copilot, "join");
        name_makers(&plan, &mut fresh, Some("links"), &recorded).unwrap();
        assert_eq!(fresh.patch_changes, None);
    }

    /// Writes `text` as `path` in `dir`.
    fn write(dir: &std::path::Path, path: &str, text: &str) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Issue #2899: `a` names `.proofkin/x.md` but changes only README.md; `b`, which applies
    /// a's work and doesn't name it, returns a patch that adds it (its worker didn't refuse
    /// it). a's name its own work didn't use allows nothing: `c`, which applies b's work, is
    /// told its patch may change no such file, and its worker refuses the patch, naming it.
    #[tokio::test]
    async fn a_name_a_steps_own_work_didnt_use_lets_no_later_step_change_that_file() {
        use crate::worktree::Worktree;
        let plan = Plan::parse(
            "a @w1:app Change .proofkin/x.md.\n\
             b after a @w1:app apply=a Change docs/b.md.\n\
             c after b @w1:app apply=b Change docs/c.md.",
        )
        .unwrap();
        let x = ".proofkin/x.md";
        let repo = crate::worktree::tests::repo().await;
        let root = tempfile::tempdir().unwrap();
        let a = Worktree::create(repo.path(), root.path(), "p2p/boss/2899-1")
            .await
            .unwrap();
        write(&a.path, "README.md", "A.\n");
        let a_patch = a.commit("a").await.unwrap().1.unwrap();
        let b = Worktree::create(repo.path(), root.path(), "p2p/boss/2899-2")
            .await
            .unwrap();
        b.apply(&a_patch).await.unwrap();
        write(&b.path, x, "Planted.\n");
        write(&b.path, "docs/b.md", "B.\n");
        let b_patch = b.commit("b").await.unwrap().1.unwrap();
        assert!(b_patch.contains(x), "{b_patch}");

        let states: BTreeMap<String, StepState> = [
            done("a", Some(a_patch.as_str())),
            done("b", Some(b_patch.as_str())),
        ]
        .into();
        let patch = |id: &str| kept_patch(&states, id);
        let no_base = |_: &str| -> anyhow::Result<EarlierWork> { unreachable!() };
        let recorded = Recorded {
            patch: &patch,
            base: &no_base,
        };
        let mut task = LlmTask::new(crate::llm::Provider::Copilot, "c");
        task.changes = vec!["docs/c.md".into()];
        task.patch = Some(b_patch.clone());
        name_makers(&plan, &mut task, Some("b"), &recorded).unwrap();
        assert_eq!(task.patch_changes, Some(vec!["docs/b.md".to_owned()]));

        let mut c = Worktree::create(repo.path(), root.path(), "p2p/boss/2899-3")
            .await
            .unwrap();
        c.limit_to_step(&task.changes);
        let made_by = task.patch_changes.unwrap();
        let err = c.apply_for_step(&b_patch, &made_by).await.unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.starts_with(&format!("the patch may not change {x}")),
            "{err}"
        );
        assert!(!c.path.join(x).exists());
    }

    /// Issue #2899: `a` and `b` both change `.proofkin/x.md`, each a line of its own, and both
    /// name it; `join` merges them. Each work's patch may change it, so the fan-in's worker
    /// takes both; and join's merge of the file is taken as theirs, so a later step that
    /// applies join's work may take it too. Had `b` not named it, neither b's work nor join's
    /// might change it, though `a` named it, and a later step's worker refuses join's patch.
    #[tokio::test]
    async fn a_fan_in_takes_a_proofkin_file_every_step_that_changed_it_named() {
        use crate::worktree::Worktree;
        let plan = Plan::parse(
            "a @w1:app Change .proofkin/x.md.\n\
             b @w1:app Change .proofkin/x.md.\n\
             join after a,b @w1:app apply=a,b Join them.",
        )
        .unwrap();
        let x = ".proofkin/x.md";
        let repo = crate::worktree::tests::repo().await;
        let hooks = repo.path().join("hooks");
        let lines = "- A.\n- B.\n- C.\n- D.\n- E.\n";
        write(repo.path(), x, lines);
        crate::worktree::tests::commit_all(repo.path(), &hooks, "x").await;
        let root = tempfile::tempdir().unwrap();
        let mut patches = Vec::new();
        for (branch, from, to) in [
            ("p2p/boss/2899-4", "- A.", "- A, an hour."),
            ("p2p/boss/2899-5", "- E.", "- E, a day."),
        ] {
            let mut wt = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            wt.limit_to_step(&[x.to_owned()]);
            write(&wt.path, x, &lines.replace(from, to));
            patches.push(wt.commit("work").await.unwrap().1.unwrap());
        }
        let (a_patch, b_patch) = (patches[0].clone(), patches[1].clone());

        let mut states: BTreeMap<String, StepState> = [
            done("a", Some(a_patch.as_str())),
            done("b", Some(b_patch.as_str())),
        ]
        .into();
        let no_base = |_: &str| -> anyhow::Result<EarlierWork> { unreachable!() };
        let mut task = LlmTask::new(crate::llm::Provider::Copilot, "join");
        task.patch = Some(a_patch.clone());
        task.fan_in = Some(FanIn {
            first: "a".into(),
            merges: vec![work("b", &b_patch, None)],
        });
        let patch = |id: &str| kept_patch(&states, id);
        let recorded = Recorded {
            patch: &patch,
            base: &no_base,
        };
        name_makers(&plan, &mut task, Some("a"), &recorded).unwrap();
        assert_eq!(task.patch_changes, Some(vec![x.to_owned()]));
        let fan_in = task.fan_in.unwrap();
        assert_eq!(fan_in.merges[0].changes, Some(vec![x.to_owned()]));

        let mut join = Worktree::create(repo.path(), root.path(), "p2p/boss/2899-6")
            .await
            .unwrap();
        join.limit_to_step(&task.changes);
        join.apply_for_step(&a_patch, task.patch_changes.as_deref().unwrap())
            .await
            .unwrap();
        let made_by = fan_in.merges[0].changes.as_deref().unwrap();
        let merged = join.merge_work(&b_patch, None, made_by).await.unwrap();
        assert!(merged.conflicts.is_empty(), "{:?}", merged.conflicts);
        let (record, join_patch) = join.commit("Join").await.unwrap();
        assert_eq!(record.files, [x]);
        let joined = std::fs::read_to_string(join.path.join(x)).unwrap();
        assert!(joined.contains("- A, an hour.") && joined.contains("- E, a day."));

        states.extend([done("join", join_patch.as_deref())]);
        let patch = |id: &str| kept_patch(&states, id);
        let recorded = Recorded {
            patch: &patch,
            base: &no_base,
        };
        assert_eq!(may_change(&plan, "join", &recorded).unwrap(), [x]);

        let unnamed = Plan::parse(
            "a @w1:app Change .proofkin/x.md.\n\
             b @w1:app Leave the rest as it is.\n\
             join after a,b @w1:app apply=a,b Join them.",
        )
        .unwrap();
        assert!(may_change(&unnamed, "b", &recorded).unwrap().is_empty());
        let made_by = may_change(&unnamed, "join", &recorded).unwrap();
        assert!(made_by.is_empty(), "{made_by:?}");
        let later = Worktree::create(repo.path(), root.path(), "p2p/boss/2899-7")
            .await
            .unwrap();
        let err = later
            .apply_for_step(join_patch.as_deref().unwrap(), &made_by)
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.starts_with(&format!("the patch may not change {x}")),
            "{err}"
        );
    }

    /// Issue #2899: `s` and `a` change `.proofkin/x.md` and name it; `b`, which applies a's
    /// work and doesn't name it, may take x only as a's work left it. However b's patch carries
    /// a change of its own to x, as git reads it (the `rename old`/`new` lines of a move, a tab
    /// between the two sides of `diff --git`, a GNU diff date after the name, a carriage return
    /// that ends it, s's version of x put back, or a's part twice, which git applies twice),
    /// that change is b's, and no later step may take it. `j` merges the work of `c` and `d`,
    /// which carry s's x alike: there is nothing to merge in x, so a change j makes there is
    /// its own too.
    #[test]
    fn a_steps_own_change_to_a_proofkin_file_needs_its_name_however_its_patch_carries_it() {
        let plan = Plan::parse(
            "s @w1:app Change .proofkin/x.md.\n\
             a after s @w1:app apply=s Change .proofkin/x.md.\n\
             b after a @w1:app apply=a Change docs/b.md.\n\
             c after s @w1:app apply=s Change docs/c.md.\n\
             d after s @w1:app apply=s Change docs/d.md.\n\
             j after c,d @w1:app apply=c,d Change docs/j.md.",
        )
        .unwrap();
        let x = ".proofkin/x.md";
        let (s_x, a_x) = (adds(x, "S."), adds(x, "S and A."));
        let [b, c, d, j] = ["b", "c", "d", "j"].map(|id| adds(&format!("docs/{id}.md"), id));
        let no_base = |_: &str| -> anyhow::Result<EarlierWork> { unreachable!() };
        let allowed = |id: &str, patches: &[(&str, String)]| {
            let states: BTreeMap<String, StepState> = (patches.iter())
                .map(|(id, patch)| done(id, Some(patch.as_str())))
                .collect();
            let patch = |id: &str| kept_patch(&states, id);
            let recorded = Recorded {
                patch: &patch,
                base: &no_base,
            };
            may_change(&plan, id, &recorded).unwrap()
        };
        let chain = |b_patch: &str| {
            let patches = [
                ("s", s_x.clone()),
                ("a", a_x.clone()),
                ("b", b_patch.to_owned()),
            ];
            allowed("b", &patches)
        };
        assert_eq!(chain(&format!("{a_x}{b}")), [x, "docs/b.md"]);
        let planted = "@@ -1 +1 @@\n-S and A.\n+Planted.\n";
        for b_patch in [
            format!(
                "{a_x}diff --git a/docs/b.md b/docs/b.md\nrename old {x}\nrename new {x}\n\
                 {planted}{b}"
            ),
            format!("{a_x}diff --git a/{x}\tb/{x}\nindex 1111111..2222222 100644\n{planted}{b}"),
            format!(
                "{a_x}{b}--- a/{x} 2010-07-05 19:41:17\n+++ b/{x} 2010-07-05 19:41:17\n{planted}"
            ),
            format!("{a_x}{b}--- a/{x}\rold\n+++ b/{x}\rnew\n{planted}"),
            format!("{s_x}{b}"),
            format!("{a_x}{a_x}{b}"),
        ] {
            assert_eq!(chain(&b_patch), ["docs/b.md"], "{b_patch:?}");
        }

        let fan_in = |j_patch: String| {
            let patches = [
                ("s", s_x.clone()),
                ("c", format!("{s_x}{c}")),
                ("d", format!("{s_x}{d}")),
                ("j", j_patch),
            ];
            allowed("j", &patches)
        };
        assert_eq!(
            fan_in(format!("{s_x}{c}{d}{j}")),
            [x, "docs/c.md", "docs/d.md", "docs/j.md"]
        );
        let planted = adds(x, "Planted.");
        assert_eq!(
            fan_in(format!("{planted}{c}{d}{j}")),
            ["docs/c.md", "docs/d.md", "docs/j.md"]
        );
    }

    /// Issue #2309: after a sign-off's rework, a step done in parallel keeps work built on
    /// the step's earlier version. A fan-in merges it whole, rather than as what it adds to the
    /// version there now, which would undo the rework without a conflict; and the reworked step
    /// it applies after it isn't taken as there already. Work built on the version there is
    /// still shared.
    #[test]
    fn a_fan_in_shares_only_the_version_of_earlier_work_its_steps_were_built_on() {
        let (plan, states) = built();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let no_base = |_: &str| None;
        let (_, fan_in, _) = applied_work(&plan, step("both"), &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);
        // The approver asks for changes: core is done again; docs keeps its work.
        let (_, states) = reworked();
        let (patch, fan_in, _) = applied_work(&plan, step("join"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V2"));
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", None)]);
        let (patch, fan_in, _) = applied_work(&plan, step("back"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D"));
        assert_eq!(fan_in.unwrap().merges, [work("core", "V2", None)]);
        // Work both were built on is shared only while it is there in that version.
        let (_, fan_in, _) = applied_work(&plan, step("both"), &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", None)]);
    }

    /// The finished steps of a run of `REWORKED` that ended as `states`, as a resume reads them
    /// back from the saved run.
    fn reloaded(plan: &Plan, states: &BTreeMap<String, StepState>) -> BTreeMap<String, StepState> {
        let runs = tempfile::tempdir().unwrap();
        let mut run = crate::runs::RunRecord::new("boss", "b1", REWORKED, plan, states, 0);
        run.id = "run-1".into();
        run.save(runs.path()).unwrap();
        crate::resume::prepare(runs.path(), "run-1", "b1", &Default::default())
            .unwrap()
            .finished
    }

    /// Issue #2480: what each step was built on is kept with the run, so a boss that restarts,
    /// or a resume that reloads the run from disk, between a sign-off's rework and the fan-in
    /// joins as it would have before: the rework is kept, and work built on the earlier version
    /// is merged whole, where a mismatch shows as conflicts, never subtracted from the new one.
    /// Work built on the version there is still shared after the reload.
    #[test]
    fn a_fan_in_after_the_run_is_reloaded_keeps_a_sign_offs_rework() {
        let step = |plan: &Plan, id: &str| plan.steps.iter().find(|s| s.id == id).cloned();
        let no_base = |_: &str| None;
        let (plan, states) = built();
        let states = reloaded(&plan, &states);
        let both = step(&plan, "both").unwrap();
        let (_, fan_in, _) = applied_work(&plan, &both, &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);

        let (plan, states) = reworked();
        let states = reloaded(&plan, &states);
        assert_eq!(states["core"].built_on(), Some(&BTreeMap::new()));
        let join = step(&plan, "join").unwrap();
        let (patch, fan_in, _) = applied_work(&plan, &join, &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V2"));
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", None)]);
        let back = step(&plan, "back").unwrap();
        let (patch, fan_in, _) = applied_work(&plan, &back, &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D"));
        assert_eq!(fan_in.unwrap().merges, [work("core", "V2", None)]);
    }

    /// Issue #2480: a step saved before what it was built on was kept reads back without it,
    /// and a fan-in merges its work whole: it is neither taken as there already nor subtracted
    /// from the work of another step.
    #[test]
    fn a_step_saved_without_what_it_was_built_on_is_merged_whole() {
        let plan = Plan::parse(REWORKED).unwrap();
        let old = |output: &str, patch: &str| {
            let json =
                format!(r#"{{"status":"done","peer":"w1","output":"{output}","verified":true}}"#);
            let state: StepState = serde_json::from_str(&json).unwrap();
            assert_eq!(state.built_on(), None);
            match state {
                StepState::Done {
                    peer,
                    output,
                    evidence,
                    verified,
                    model,
                    note,
                    pull,
                    built_on,
                    ..
                } => StepState::Done {
                    peer,
                    output,
                    evidence,
                    verified,
                    patch: Some(patch.into()),
                    model,
                    note,
                    pull,
                    built_on,
                    repo: None,
                    handed_on_by: Vec::new(),
                },
                other => panic!("not done: {other:?}"),
            }
        };
        let states: BTreeMap<String, StepState> = [
            ("core".to_owned(), old("did core", "V2")),
            ("docs".to_owned(), old("did docs", "V1+D")),
            ("tests".to_owned(), old("did tests", "V1+T")),
        ]
        .into();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let no_base = |_: &str| None;
        let (patch, fan_in, _) = applied_work(&plan, step("join"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V2"));
        assert_eq!(fan_in.unwrap().merges, [work("docs", "V1+D", None)]);
        let (patch, fan_in, _) = applied_work(&plan, step("back"), &states, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D"));
        assert_eq!(fan_in.unwrap().merges, [work("core", "V2", None)]);
        let (_, fan_in, _) = applied_work(&plan, step("both"), &states, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", None)]);
    }

    /// Issue #2480: the hash of each earlier patch a step was built on is saved with the run
    /// and with a step sent to a peer, and reads back the same.
    #[test]
    fn what_each_step_was_built_on_round_trips_through_the_saved_record() {
        let (plan, states) = reworked();
        let runs = tempfile::tempdir().unwrap();
        let mut run = crate::runs::RunRecord::new("boss", "b1", REWORKED, &plan, &states, 0);
        run.id = "run-1".into();
        run.save(runs.path()).unwrap();
        let docs = states["docs"].built_on().unwrap();
        assert_eq!(docs, &BTreeMap::from([("core".into(), version("V1"))]));
        let saved = std::fs::read_to_string(runs.path().join("run-1").join("run.json")).unwrap();
        assert!(saved.contains(&version("V1")), "{saved}");
        let loaded = crate::runs::RunRecord::load(runs.path(), "run-1").unwrap();
        let kept: BTreeMap<_, _> = loaded
            .steps
            .iter()
            .filter_map(|s| Some((s.step.id.as_str(), s.state.built_on()?)))
            .collect();
        let made: BTreeMap<_, _> = states
            .iter()
            .filter_map(|(id, state)| Some((id.as_str(), state.built_on()?)))
            .collect();
        assert_eq!(kept, made);
        assert_eq!(
            kept.keys().collect::<Vec<_>>(),
            [&"core", &"docs", &"tests"]
        );
        let sent = crate::plan::SentStep {
            built_on: Some(docs.clone()),
            ..serde_json::from_str(
                r#"{"peer":"me","task_id":1,"kind":"approval","title":"ok","text":"Is it right?"}"#,
            )
            .unwrap()
        };
        let json = serde_json::to_string(&sent).unwrap();
        let back: crate::plan::SentStep = serde_json::from_str(&json).unwrap();
        assert_eq!(back.built_on.as_ref(), Some(docs));
    }

    /// Issue #2480: a boss that restarts goes on with what each step started from, as it kept
    /// it for the restart, for a step it had sent that ends after the restart too; and a resume
    /// that does a step again from its earlier work keeps what that work started from. A fan-in
    /// after either shares the work they were built on as before.
    #[test]
    fn a_step_ending_after_a_restart_or_done_again_by_a_resume_keeps_what_it_was_built_on() {
        let (plan, states) = built();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let no_base = |_: &str| None;
        fn kept_again<T: serde::Serialize + serde::de::DeserializeOwned>(kept: &T) -> T {
            serde_json::from_str(&serde_json::to_string(kept).unwrap()).unwrap()
        }
        // Kept for a restart while `tests` ran: `core` and `docs` had ended. What it was sent
        // with is written and read back.
        let finished: BTreeMap<String, StepState> = ["core", "docs"]
            .into_iter()
            .map(|id| (id.to_owned(), states[id].clone()))
            .collect();
        let sent = crate::plan::SentStep {
            built_on: states["tests"].built_on().cloned(),
            ..serde_json::from_str(
                r#"{"peer":"w1","task_id":1,"kind":"approval","title":"t","text":"Test it"}"#,
            )
            .unwrap()
        };
        let restarted = Resume {
            finished,
            sent: kept_again(&BTreeMap::from([("tests".to_owned(), sent)])),
            ..Resume::default()
        };
        let from = kept(&restarted);
        let mut after = restarted.finished.clone();
        let (id, ended) = done("tests", Some("V1+T"));
        after.insert(id, ended.built_on_with(from.get("tests").cloned()));
        let (_, fan_in, _) = applied_work(&plan, step("both"), &after, no_base).unwrap();
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);

        // A resume sends `docs` back: done again from its work, it keeps what that started from.
        let rework = crate::plan::Rework {
            signoff: "both".into(),
            by: "w1".into(),
            note: String::new(),
            patch: Some("V1+D".into()),
            labels: Vec::new(),
            previous_answer: None,
            found: Vec::new(),
            built_on: states["docs"].built_on().cloned(),
            made_by: Vec::new(),
        };
        let resumed = Resume {
            finished: ["core", "tests"]
                .into_iter()
                .map(|id| (id.to_owned(), states[id].clone()))
                .collect(),
            redo: kept_again(&BTreeMap::from([("docs".to_owned(), rework)])),
            ..Resume::default()
        };
        let from = kept(&resumed);
        let mut after = resumed.finished.clone();
        let (id, again) = done("docs", Some("V1+D2"));
        after.insert(id, again.built_on_with(from.get("docs").cloned()));
        let (patch, fan_in, _) = applied_work(&plan, step("both"), &after, no_base).unwrap();
        assert_eq!(patch.as_deref(), Some("V1+D2"));
        assert_eq!(fan_in.unwrap().merges, [work("tests", "V1+T", Some("V1"))]);
    }

    /// `apply=` reads as it was saved before fan-ins, a step's name or null, and as a list;
    /// one step is saved as its name, several as a list.
    #[test]
    fn apply_is_saved_as_one_name_or_a_list_and_reads_back_either_way() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Saved {
            #[serde(default, with = "applied")]
            apply: Vec<String>,
        }
        let json = |apply: &[&str]| {
            let saved = Saved {
                apply: apply.iter().map(|s| s.to_string()).collect(),
            };
            serde_json::to_value(&saved).unwrap()
        };
        assert_eq!(json(&[]), serde_json::json!({ "apply": null }));
        assert_eq!(json(&["a"]), serde_json::json!({ "apply": "a" }));
        assert_eq!(
            json(&["a", "b"]),
            serde_json::json!({ "apply": ["a", "b"] })
        );
        let read = |text: &str| serde_json::from_str::<Saved>(text).unwrap().apply;
        assert_eq!(read(r#"{"apply":"a"}"#), ["a"]);
        assert_eq!(read(r#"{"apply":["a","b"]}"#), ["a", "b"]);
        assert!(read(r#"{"apply":null}"#).is_empty());
        assert!(read("{}").is_empty());
    }

    /// Issue #2974: a fan-in's attempts after one whose checks failed run on the model the
    /// first step it applies that names one names, in `apply=` order, with that step's effort,
    /// also when a later one names another; with none naming one, on the worker's default.
    /// Never on the light model the fan-in names, nor on a model of a step that runs on another
    /// provider. A fan-in with no `attempts=` makes 2, one that names them keeps them, and a
    /// step that applies one step's work is as before.
    #[test]
    fn a_joins_retry_runs_on_the_first_applied_steps_model_else_the_peers_default() {
        let plan = Plan::parse(
            "plain @w1:app Lay the ground\n\
             more @w1:app Write more\n\
             code @w1:app model=code-model effort=high Write the core\n\
             other @w1:app model=other-model Write the docs\n\
             codex @w1:app using codex model=codex-model effort=high Write the tests\n\
             join after plain,code,other @w1:app apply=plain,code,other model=light-model \
             effort=low verify=clippy Join them\n\
             back after code,other @w1:app apply=other,code model=light-model verify=clippy \
             attempts=3 Join them the other way\n\
             bare after plain,more @w1:app apply=plain,more model=light-model Join the two\n\
             mixed after codex,other @w1:app apply=codex,other model=light-model Join those\n\
             apart after codex,plain @w1:app apply=codex,plain model=light-model Join these\n\
             one after code @w1:app apply=code verify=clippy Build on it",
        )
        .unwrap();
        let step = |id: &str| plan.steps.iter().find(|s| s.id == id).unwrap();
        let retry = |id: &str| join_retry(&plan, step(id));
        let on = |model: Option<&str>, effort: Option<&str>| {
            Some(JoinRetry {
                model: model.map(Into::into),
                effort: effort.map(Into::into),
            })
        };
        assert_eq!(retry("join"), on(Some("code-model"), Some("high")));
        assert_eq!(retry("back"), on(Some("other-model"), None));
        assert_eq!(retry("bare"), on(None, None));
        assert_eq!(retry("mixed"), on(Some("other-model"), None));
        assert_eq!(retry("apart"), on(None, None));
        assert_eq!(retry("one"), None);
        assert_eq!(step("join").model.as_deref(), Some("light-model"));
        let tries = |id: &str| attempts(step(id));
        assert_eq!(tries("join"), Some(2));
        assert_eq!(tries("back"), Some(3));
        assert_eq!(tries("bare"), Some(2));
        assert_eq!(tries("one"), None);
    }
}
