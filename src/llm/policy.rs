//! Path rules every provider applies to a task's file access: stay inside the
//! workspace, never touch credential files, and never write files that make tools
//! run code later (git hooks/config, editor tasks, agent settings).

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// Directory names whose contents are credentials or agent state.
const SENSITIVE_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".proofkin",
    ".p2pagents",
    ".copilot",
];

/// File names that usually hold secrets.
const SENSITIVE_FILES: &[&str] = &[
    ".env",
    ".envrc",
    ".npmrc",
    ".yarnrc.yml",
    ".pypirc",
    ".netrc",
    "_netrc",
    ".pgpass",
    ".git-credentials",
    ".htpasswd",
    "credentials",
    "credentials.json",
    "secrets.json",
    "secrets.yaml",
    "secrets.yml",
    "secrets.toml",
];

/// Private key and keystore extensions.
const SENSITIVE_EXTENSIONS: &[&str] = &[
    "pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "ppk", "gpg", "asc",
];

/// Files that, if written, run code or change agent permissions later.
const PROTECTED_DIRS: &[&str] = &[
    ".git", ".vscode", ".idea", ".claude", ".codex", ".copilot", ".cursor",
];
const PROTECTED_FILES: &[&str] = &[".mcp.json", ".gitmodules"];

/// The file headers of the `apply_patch` format (`*** Add File: <path>`...), in lowercase:
/// each names a file a patch adds, changes or deletes, or the path a file moves to.
const PATCH_HEADERS: &[&str] = &["add file", "update file", "delete file", "move to"];

/// Credential locations in the home folder, relative to it.
const HOME_SECRETS: &[&str] = &[
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".kube",
    ".docker",
    ".proofkin",
    ".p2pagents",
    ".copilot",
    ".config/gh",
    ".git-credentials",
    ".netrc",
    ".npmrc",
    ".pypirc",
];

/// Existing credential locations in the home folder (and the profiles folder) that
/// OS sandboxes should deny to sandboxed commands.
pub fn home_secret_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::env::home_dir()
        .map(|home| HOME_SECRETS.iter().map(|rel| home.join(rel)).collect())
        .unwrap_or_default();
    if let Ok(root) = crate::profile::profiles_root() {
        paths.push(root);
    }
    paths.retain(|p| p.exists());
    paths.sort();
    paths.dedup();
    paths
}

/// Cargo's credential files in its home: the registry tokens `cargo login` saves.
const CARGO_CREDENTIALS: &[&str] = &["credentials.toml", "credentials"];

/// Cargo's config files in its home: `config.toml`, and `config`, its name before Cargo 1.39.
const CARGO_CONFIGS: &[&str] = &["config.toml", "config"];

/// The folders in Cargo's home that hold the sources of the crates it downloaded, as the names
/// on the way to each: crates from registries, and checkouts of git dependencies.
const CARGO_SOURCES: &[&[&str]] = &[&["registry", "src"], &["git", "checkouts"]];

/// Where this machine's Rust toolchain lives: Cargo's home (its config, `bin`, caches,
/// dependency sources and credentials) and Rustup's (the toolchains the Rustup proxies in
/// Cargo's `bin` run).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RustToolchain {
    /// `CARGO_HOME`, else `~/.cargo`, where it exists.
    pub cargo_home: Option<PathBuf>,
    /// `RUSTUP_HOME`, else `~/.rustup`, where it exists.
    pub rustup_home: Option<PathBuf>,
}

impl RustToolchain {
    /// The toolchain the Cargo of this process (and of the commands it starts) uses.
    pub fn from_env() -> Self {
        Self::locate(
            std::env::var_os("CARGO_HOME").as_deref(),
            std::env::var_os("RUSTUP_HOME").as_deref(),
            std::env::home_dir().as_deref(),
        )
    }

    /// The toolchain for these values of `CARGO_HOME` and `RUSTUP_HOME` and this home
    /// folder, resolved as Cargo and Rustup do (an empty value counts as unset).
    pub fn locate(
        cargo_home: Option<&OsStr>,
        rustup_home: Option<&OsStr>,
        home: Option<&Path>,
    ) -> Self {
        Self {
            cargo_home: toolchain_home(cargo_home, home, ".cargo"),
            rustup_home: toolchain_home(rustup_home, home, ".rustup"),
        }
    }

    /// What a sandboxed shell must read of this toolchain to run Cargo that the Copilot CLI
    /// doesn't grant by itself (it grants Cargo's `bin`, registry and git store, not the rest
    /// of Cargo's home): Cargo's config files, and Rustup's home, whose settings and
    /// toolchains the Rustup proxies in Cargo's `bin` read. And, whatever the CLI grants, the
    /// sources of the crates Cargo downloaded ([`Self::cargo_sources`]), so a model can read
    /// its project's dependencies. Never a path that is or holds Cargo's home, so Cargo's
    /// credential files are never granted, nor one that is, holds or lies in a `denied` path:
    /// no grant relies on a sandbox letting a denial inside it win, or opens a credential
    /// where the sandbox can't deny paths.
    pub fn readable(&self, denied: &[PathBuf]) -> Vec<PathBuf> {
        let mut paths = self.cargo_configs();
        paths.extend(self.cargo_sources());
        paths.extend(self.rustup_home.clone());
        self.granted(paths, denied)
    }

    /// The sources of the crates Cargo downloaded that [`Self::readable`] grants: what a
    /// model may read, not write, of its project's dependencies outside its workspace.
    pub fn dependency_sources(&self, denied: &[PathBuf]) -> Vec<PathBuf> {
        self.granted(self.cargo_sources(), denied)
    }

    /// Of `paths`, those that neither are nor hold Cargo's home, and neither are, hold nor
    /// lie in a `denied` path.
    fn granted(&self, mut paths: Vec<PathBuf>, denied: &[PathBuf]) -> Vec<PathBuf> {
        paths.retain(|path| {
            let holds_cargo = self
                .cargo_home
                .as_ref()
                .is_some_and(|home| is_within(home, path));
            let meets_denied = denied
                .iter()
                .any(|secret| is_within(secret, path) || is_within(path, secret));
            !holds_cargo && !meets_denied
        });
        paths
    }

    /// Cargo's config files that exist in its home.
    pub fn cargo_configs(&self) -> Vec<PathBuf> {
        self.in_cargo_home(CARGO_CONFIGS, Path::is_file)
    }

    /// The folders in Cargo's home that hold the sources of the crates it downloaded
    /// (`registry/src` and `git/checkouts`) where each name on the way from its home is a
    /// real folder, not a link: a shell that may write Cargo's registry can't make a grant
    /// of one lead elsewhere, to Cargo's home say.
    pub fn cargo_sources(&self) -> Vec<PathBuf> {
        let Some(home) = &self.cargo_home else {
            return Vec::new();
        };
        CARGO_SOURCES
            .iter()
            .filter_map(|names| {
                names.iter().try_fold(home.clone(), |path, name| {
                    let path = path.join(name);
                    let folder = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
                    folder.then_some(path)
                })
            })
            .collect()
    }

    /// Cargo's credential files that exist in its home.
    pub fn cargo_credentials(&self) -> Vec<PathBuf> {
        self.in_cargo_home(CARGO_CREDENTIALS, Path::exists)
    }

    /// The paths of these names in Cargo's home that `keep` keeps.
    fn in_cargo_home(&self, names: &[&str], keep: fn(&Path) -> bool) -> Vec<PathBuf> {
        self.cargo_home
            .iter()
            .flat_map(|home| names.iter().map(move |name| home.join(name)))
            .filter(|path| keep(path))
            .collect()
    }
}

/// Whether `path` is `folder` or lies in it, regardless of case: Windows and macOS compare
/// names so by default, and elsewhere it only counts more paths as inside.
fn is_within(path: &Path, folder: &Path) -> bool {
    let fold = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    fold(path).starts_with(fold(folder))
}

/// The folder in a task's workspace that is its model's own temp folder: its shell's `TMP` and
/// `TEMP` point there. It is in the workspace, which the model may write anyway, so it needs
/// no grant of its own, and a task's commit always leaves it out, as it does build caches.
pub const TEMP_DIR: &str = ".proofkin-tmp";

/// The temp folder of the model whose workspace is `workspace` (see [`TEMP_DIR`]).
pub fn temp_folder(workspace: &Path) -> PathBuf {
    workspace.join(TEMP_DIR)
}

/// How Node.js's program is named in its folder.
const NODE_PROGRAM: &str = if cfg!(windows) { "node.exe" } else { "node" };

/// The MSVC linker rustc's MSVC target links with, as the cc crate finds it (the way rustc
/// finds it): the linker, and the folders on the `LIB` and `PATH` it runs with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundLinker {
    pub linker: PathBuf,
    pub lib: Vec<PathBuf>,
    pub path: Vec<PathBuf>,
}

impl FoundLinker {
    /// The `link.exe` for this machine's architecture, if Visual Studio (or its Build Tools)
    /// has one.
    #[cfg(windows)]
    pub fn discover() -> Option<Self> {
        let tool = cc::windows_registry::find_tool(std::env::consts::ARCH, "link.exe")?;
        // A later value of a variable wins over an earlier one, as when the tool runs.
        let folders = |name: &str| -> Vec<PathBuf> {
            tool.get_envs()
                .rev()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| std::env::split_paths(value).collect())
                .unwrap_or_default()
        };
        Some(Self {
            linker: tool.path().to_path_buf(),
            lib: folders("LIB"),
            path: folders("PATH"),
        })
    }
}

/// What a model's shell runs besides the Rust toolchain to build and test a project on a
/// Windows worker, whose sandbox grants only what it is told to: the MSVC linker and Windows
/// SDK rustc links with, and Node.js.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildTools {
    /// The MSVC linker found, if one was.
    pub linker: Option<PathBuf>,
    /// The folders in Visual Studio and Windows Kits the linker needs: its own, and those on
    /// the `LIB` and `PATH` it runs with.
    pub linker_folders: Vec<PathBuf>,
    /// Node.js's own folder, where `node` is found on `PATH` (links followed).
    pub node: Option<PathBuf>,
}

impl BuildTools {
    /// This machine's: on Windows, the linker the cc crate finds and the Node.js on this
    /// process's `PATH`; elsewhere none, since the sandboxes there read system folders anyway.
    pub fn from_env() -> Self {
        #[cfg(windows)]
        let (found, path) = (FoundLinker::discover(), std::env::var_os("PATH"));
        #[cfg(not(windows))]
        let (found, path): (Option<FoundLinker>, Option<std::ffi::OsString>) = (None, None);
        Self::locate(found, path.as_deref())
    }

    /// The build tools of linker discovery `found` and of `PATH` `path`. Of what the linker
    /// runs with, only folders in Visual Studio or Windows Kits are kept (a folder that lies
    /// in one named `Microsoft Visual Studio…` or `Windows Kits`): its `LIB` and `PATH` hold
    /// the rest of the machine's too. Each kept folder is an existing one at an absolute path
    /// in Unicode, which a sandbox policy can name.
    pub fn locate(found: Option<FoundLinker>, path: Option<&OsStr>) -> Self {
        let mut tools = Self {
            node: path.and_then(node_folder),
            ..Self::default()
        };
        if let Some(found) = found {
            let own = found.linker.parent().map(Path::to_path_buf);
            for folder in own.into_iter().chain(found.lib).chain(found.path) {
                let known = tools
                    .linker_folders
                    .iter()
                    .any(|kept| is_within(kept, &folder) && is_within(&folder, kept));
                if !known && in_build_tools(&folder) && nameable_folder(&folder) {
                    tools.linker_folders.push(folder);
                }
            }
            tools.linker = Some(found.linker);
        }
        tools
    }

    /// What a sandboxed shell may read and run of these tools, never write: the linker's
    /// folders and Node.js's, except one that is, holds or lies in a `denied` path.
    pub fn readable(&self, denied: &[PathBuf]) -> Vec<PathBuf> {
        self.linker_folders
            .iter()
            .chain(&self.node)
            .filter(|folder| {
                !denied
                    .iter()
                    .any(|secret| is_within(secret, folder) || is_within(folder, secret))
            })
            .cloned()
            .collect()
    }

    /// Whether a model step's shell can link Rust code, and so build and run its tests, in
    /// the sandbox on this machine, under these denials; and why not when it can't.
    pub fn link_readiness(&self, denied: &[PathBuf]) -> (bool, String) {
        const CANT: &str = "a model step can't link Rust code, so it can't run tests";
        let Some(linker) = &self.linker else {
            return (
                false,
                format!(
                    "{CANT}: no MSVC linker (link.exe) was found; install Visual Studio Build \
                     Tools with the C++ workload (Desktop development with C++) and a Windows SDK"
                ),
            );
        };
        let readable = self.readable(denied);
        let granted = |folder: &Path| {
            readable
                .iter()
                .any(|kept| is_within(kept, folder) && is_within(folder, kept))
        };
        if !linker.parent().is_some_and(granted) {
            return (
                false,
                format!(
                    "{CANT}: the sandbox grants only folders in Visual Studio and Windows Kits, \
                     outside credential folders, and the linker {} isn't in one",
                    linker.display()
                ),
            );
        }
        let sdk = readable
            .iter()
            .filter(|folder| !self.node.as_ref().is_some_and(|node| node == *folder))
            .any(|folder| in_folder_named(folder, |name| name == "windows kits"));
        if !sdk {
            return (
                false,
                format!(
                    "{CANT}: the linker {} found no Windows SDK (Windows Kits) to link with; \
                     install a Windows SDK with Visual Studio's installer",
                    linker.display()
                ),
            );
        }
        let node = match &self.node {
            Some(node) if granted(node) => format!("; Node.js in {}", node.display()),
            _ => "; no Node.js found on PATH".to_owned(),
        };
        (
            true,
            format!(
                "a model step can link and run tests: its sandbox reads {} and {} folders of \
                 Visual Studio and Windows Kits{node}",
                linker.display(),
                self.linker_folders.len()
            ),
        )
    }
}

/// Whether `folder` lies in one named `Microsoft Visual Studio…` or `Windows Kits`.
fn in_build_tools(folder: &Path) -> bool {
    in_folder_named(folder, |name| {
        name == "windows kits" || name.starts_with("microsoft visual studio")
    })
}

/// Whether `folder` lies in a folder whose lowercase name `named` accepts.
fn in_folder_named(folder: &Path, named: impl Fn(&str) -> bool) -> bool {
    let names: Vec<String> = folder
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(lower(name)),
            _ => None,
        })
        .collect();
    names
        .split_last()
        .is_some_and(|(_, above)| above.iter().any(|name| named(name)))
}

/// Whether `folder` is an existing folder at an absolute path in Unicode.
fn nameable_folder(folder: &Path) -> bool {
    folder.is_absolute() && folder.to_str().is_some() && folder.is_dir()
}

/// Node.js's own folder: where its program is, in the first folder on `path` that has it,
/// links followed (a version manager's link to the version it uses).
fn node_folder(path: &OsStr) -> Option<PathBuf> {
    let program = std::env::split_paths(path)
        .map(|dir| dir.join(NODE_PROGRAM))
        .find(|program| program.is_file())?;
    let real = without_verbatim(std::fs::canonicalize(program).ok()?);
    let folder = real.parent()?;
    (folder.parent().is_some() && nameable_folder(folder)).then(|| folder.to_path_buf())
}

/// `path` without the `\\?\` that canonicalizing gives a path on a Windows drive.
fn without_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// A toolchain home: the variable's value unless it is empty, else `default` in the home
/// folder. Kept only if it is an existing folder at an absolute path in Unicode, which a
/// sandbox policy can name: Cargo resolves a relative one against each command's folder.
fn toolchain_home(var: Option<&OsStr>, home: Option<&Path>, default: &str) -> Option<PathBuf> {
    let path = match var.filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => home?.join(default),
    };
    (path.is_absolute() && path.to_str().is_some() && path.is_dir()).then_some(path)
}

/// A task's workspace, canonicalized once so symlinks and `..` can't escape it.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    /// Folders outside it that reads may be in too, canonicalized ([`Self::with_readable`]).
    readable: Vec<PathBuf>,
}

impl Workspace {
    pub fn new(dir: &Path) -> std::io::Result<Self> {
        Ok(Self {
            root: std::fs::canonicalize(dir)?,
            readable: Vec::new(),
        })
    }

    /// This workspace, whose reads may also be in `folders`: [`Self::check_read`] (and so
    /// [`Self::check_command`]) allows a path that lies in one, after resolving `..` and
    /// symlinks, unless it names a credential file. Writes stay in the workspace. A folder
    /// that can't be resolved is left out.
    pub fn with_readable(mut self, folders: &[PathBuf]) -> Self {
        self.readable = folders
            .iter()
            .filter_map(|folder| std::fs::canonicalize(folder).ok())
            .collect();
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Why reading `path` is refused, or `None` if allowed.
    pub fn check_read(&self, path: &str) -> Option<String> {
        let rel = match self.relative(path) {
            Ok(rel) => rel,
            Err(reason) => match self.in_readable(path) {
                Some(rel) => rel,
                None => return Some(reason),
            },
        };
        is_sensitive(&rel).then(|| format!("{path} may contain credentials"))
    }

    /// `path` relative to the folder outside the workspace that it lies in and reads may be
    /// in ([`Self::with_readable`]), after resolving `..` and symlinks; `None` if it lies in
    /// none.
    fn in_readable(&self, path: &str) -> Option<PathBuf> {
        let resolved = resolve(&self.root, Path::new(path))?;
        self.readable
            .iter()
            .find_map(|folder| resolved.strip_prefix(folder).ok().map(Path::to_path_buf))
    }

    /// Why writing `path` is refused, or `None` if allowed.
    pub fn check_write(&self, path: &str) -> Option<String> {
        let rel = match self.relative(path) {
            Ok(rel) => rel,
            Err(reason) => return Some(reason),
        };
        if is_sensitive(&rel) {
            Some(format!("{path} may contain credentials"))
        } else if is_protected(&rel) {
            Some(format!(
                "{path} is tool configuration that could run code; edit it yourself"
            ))
        } else {
            None
        }
    }

    /// Why applying the `apply_patch` patch `patch` is refused, or `None` if allowed: each
    /// file it adds, changes or deletes, and both paths of a move, are checked as
    /// [`Self::check_write`] checks a file, as written and without quotes around them. One
    /// refused path refuses the whole patch, and so does a patch whose paths can't be read
    /// ([`patch_paths`]).
    pub fn check_patch(&self, patch: &str) -> Option<String> {
        let quote = |c: char| matches!(c, '"' | '\'' | '`') || c.is_whitespace();
        match patch_paths(patch) {
            Ok(paths) => paths.iter().find_map(|path| {
                self.check_write(path)
                    .or_else(|| self.check_write(path.trim_matches(quote)))
            }),
            Err(reason) => Some(reason),
        }
    }

    /// Why the shell command `text` is refused, or `None`. Best effort only: it
    /// catches plain URLs, paths outside the workspace (and the folders reads may be in)
    /// and credential files named in the command, not obfuscated ones, so it is no sandbox.
    pub fn check_command(&self, text: &str) -> Option<String> {
        let lower = text.to_lowercase();
        if lower.contains("://") {
            return Some("shell commands may not access URLs".into());
        }
        const HOME_REFS: &[&str] = &[
            "$home",
            "${home}",
            "$env:userprofile",
            "$env:home",
            "$env:appdata",
            "$env:localappdata",
            "%userprofile%",
            "%appdata%",
            "%localappdata%",
            "~/",
            "~\\",
        ];
        if HOME_REFS.iter().any(|r| lower.contains(r)) {
            return Some("shell commands may not reference the home folder".into());
        }
        let separators = |c: char| c.is_whitespace() || "'\"`;|&()<>,={}".contains(c);
        text.split(separators)
            .filter(|t| !t.is_empty() && !t.starts_with('-'))
            .filter(|t| !(cfg!(windows) && t.starts_with('/')))
            .filter(|t| !["/dev/null", "/dev/stdout", "/dev/stderr", "nul"].contains(t))
            .find_map(|t| {
                if t == "~" {
                    Some("shell commands may not reference the home folder".into())
                } else {
                    self.check_read(t)
                }
            })
    }

    /// `path` relative to the workspace, after resolving `..` and symlinks.
    pub(super) fn relative(&self, path: &str) -> Result<PathBuf, String> {
        let root = self.root.to_string_lossy();
        let root = root.strip_prefix(r"\\?\").unwrap_or(&root);
        let outside = || format!("{path} is outside the workspace {root}");
        let resolved = resolve(&self.root, Path::new(path)).ok_or_else(outside)?;
        resolved
            .strip_prefix(&self.root)
            .map(Path::to_path_buf)
            .map_err(|_| outside())
    }
}

/// The paths the `apply_patch` patch `patch` names: each file it adds, changes or deletes,
/// and each path a file moves to. Every line that reads as one of its file headers counts,
/// wherever it is in the patch and however it is spaced or cased, so no path a lenient
/// reader of the patch would act on is missed. Fails if a header names no path, or the
/// patch names none.
pub(super) fn patch_paths(patch: &str) -> Result<Vec<String>, String> {
    let mut paths = Vec::new();
    // JavaScript's line terminators: a header after a lone `\r` or U+2028 counts too.
    for line in patch.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        let line = trim_patch_text(line);
        let Some(header) = line.strip_prefix("***") else {
            continue;
        };
        let Some((name, path)) = header.split_once(':') else {
            continue;
        };
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if !PATCH_HEADERS.contains(&name.to_lowercase().as_str()) {
            continue;
        }
        let path = trim_patch_text(path);
        if path.is_empty() {
            return Err(format!("the patch's line {line:?} names no file"));
        }
        paths.push(path.to_owned());
    }
    if paths.is_empty() {
        return Err("the patch names no file to add, change, move or delete".into());
    }
    Ok(paths)
}

/// `text` without the whitespace around it, nor the byte-order mark JavaScript's `trim()`
/// removes too.
fn trim_patch_text(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Absolute, `..`-free path with symlinks resolved on the part that exists.
fn resolve(root: &Path, path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let mut normal = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                if !normal.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            other => normal.push(other),
        }
    }
    let mut existing = normal;
    let mut missing = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&existing) {
            return Some(missing.into_iter().rev().fold(real, |p, name| p.join(name)));
        }
        missing.push(existing.file_name()?.to_owned());
        if !existing.pop() {
            return None;
        }
    }
}

fn lower(name: &OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

fn is_sensitive(rel: &Path) -> bool {
    let names: Vec<String> = rel.components().map(|c| lower(c.as_os_str())).collect();
    if names
        .iter()
        .any(|n| SENSITIVE_DIRS.contains(&n.as_str()) || n.starts_with("id_rsa"))
    {
        return true;
    }
    let Some(file) = names.last() else {
        return false;
    };
    let template = [".example", ".sample", ".template", ".dist"]
        .iter()
        .any(|suffix| file.ends_with(suffix));
    if SENSITIVE_FILES.contains(&file.as_str())
        || (file.starts_with(".env.") && !template)
        || ["id_dsa", "id_ecdsa", "id_ed25519"]
            .iter()
            .any(|key| file.starts_with(key))
    {
        return true;
    }
    Path::new(file)
        .extension()
        .is_some_and(|ext| SENSITIVE_EXTENSIONS.contains(&lower(ext).as_str()))
}

fn is_protected(rel: &Path) -> bool {
    let names: Vec<String> = rel.components().map(|c| lower(c.as_os_str())).collect();
    names.iter().any(|n| PROTECTED_DIRS.contains(&n.as_str()))
        || names
            .last()
            .is_some_and(|f| PROTECTED_FILES.contains(&f.as_str()))
        || names.starts_with(&[".github".to_owned(), "hooks".to_owned()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, Workspace) {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(ws.path().join("src")).unwrap();
        std::fs::write(ws.path().join("src/main.rs"), "").unwrap();
        std::fs::write(outside.path().join("secret.txt"), "").unwrap();
        let workspace = Workspace::new(ws.path()).unwrap();
        (ws, outside, workspace)
    }

    #[test]
    fn reads_stay_inside_the_workspace() {
        let (ws, outside, w) = setup();
        let inside = ws.path().join("src/main.rs");
        assert_eq!(w.check_read(inside.to_str().unwrap()), None);
        assert_eq!(w.check_read("src/main.rs"), None);
        assert_eq!(w.check_read("."), None);
        assert_eq!(w.check_read("src/new_file.rs"), None);
        let secret = outside.path().join("secret.txt");
        assert!(w.check_read(secret.to_str().unwrap()).is_some());
        assert!(w.check_read("../secret.txt").is_some());
        assert!(w.check_read("src/../../x").is_some());
        assert!(w.check_read("").is_some());
        assert!(w.check_read(outside.path().to_str().unwrap()).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape() {
        let (ws, outside, w) = setup();
        std::os::unix::fs::symlink(outside.path(), ws.path().join("link")).unwrap();
        assert!(w.check_read("link/secret.txt").is_some());
    }

    #[test]
    fn credentials_are_never_readable() {
        let (_ws, _outside, w) = setup();
        for path in [
            ".env",
            ".env.local",
            "config/.ENV.production",
            "deploy/server.pem",
            "certs/site.key",
            ".ssh/config",
            "home/.aws/credentials",
            "id_rsa",
            "keys/id_ed25519.pub",
            ".npmrc",
            ".git-credentials",
            "secrets.json",
        ] {
            assert!(w.check_read(path).is_some(), "{path} should be refused");
        }
        for path in [
            ".env.example",
            "src/keyboard.rs",
            "docs/keys.md",
            "README.md",
        ] {
            assert_eq!(w.check_read(path), None, "{path} should be readable");
        }
    }

    #[test]
    fn shell_commands_are_scanned_for_obvious_escapes() {
        let (_ws, outside, w) = setup();
        for ok in [
            "cargo test --all",
            "git status",
            "npm run build 2>&1 > /dev/null",
            "Get-ChildItem src -Recurse",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        let secret = outside.path().join("secret.txt");
        for bad in [
            "curl https://example.com".to_owned(),
            "Invoke-WebRequest -Uri http://10.0.0.1/x".to_owned(),
            format!("Get-Content {}", secret.display()),
            format!("type \"{}\"", secret.display()),
            "cat ../../etc/passwd".to_owned(),
            "cat ~/.ssh/id_rsa".to_owned(),
            "Get-Content $env:USERPROFILE\\.gitconfig".to_owned(),
            "type %APPDATA%\\x".to_owned(),
            "cat .env".to_owned(),
            "cd ~".to_owned(),
        ] {
            assert!(w.check_command(&bad).is_some(), "{bad} should be refused");
        }
    }

    #[test]
    fn writes_cannot_plant_code_that_runs_later() {
        let (_ws, _outside, w) = setup();
        for path in [
            ".git/hooks/pre-commit",
            ".git/config",
            ".vscode/tasks.json",
            ".github/hooks/hook.json",
            ".claude/settings.json",
            ".mcp.json",
            ".env",
            ".envrc",
        ] {
            assert!(w.check_write(path).is_some(), "{path} should be refused");
        }
        assert_eq!(w.check_read(".git/config"), None);
        for path in ["src/lib.rs", ".github/workflows/ci.yml", ".gitignore"] {
            assert_eq!(w.check_write(path), None, "{path} should be writable");
        }
    }

    #[test]
    fn toolchain_homes_come_from_their_variables_else_from_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let (cargo, rustup) = (dir.path().join(".cargo"), dir.path().join(".rustup"));
        let moved_cargo = elsewhere.path().join("cargo");
        let moved_rustup = elsewhere.path().join("rustup");
        for folder in [&cargo, &rustup, &moved_cargo, &moved_rustup] {
            std::fs::create_dir(folder).unwrap();
        }
        let found = |cargo_home: &Path, rustup_home: &Path| RustToolchain {
            cargo_home: Some(cargo_home.to_path_buf()),
            rustup_home: Some(rustup_home.to_path_buf()),
        };
        let home = Some(dir.path());
        let cargo_var = Some(moved_cargo.as_os_str());
        let rustup_var = Some(moved_rustup.as_os_str());
        let empty = Some(OsStr::new(""));

        assert_eq!(
            RustToolchain::locate(None, None, home),
            found(&cargo, &rustup)
        );
        assert_eq!(
            RustToolchain::locate(empty, empty, home),
            found(&cargo, &rustup),
            "an empty variable counts as unset"
        );
        assert_eq!(
            RustToolchain::locate(cargo_var, rustup_var, home),
            found(&moved_cargo, &moved_rustup)
        );
        assert_eq!(
            RustToolchain::locate(cargo_var, None, home),
            found(&moved_cargo, &rustup)
        );
        assert_eq!(
            RustToolchain::locate(None, rustup_var, home),
            found(&cargo, &moved_rustup)
        );
        assert_eq!(
            RustToolchain::locate(cargo_var, rustup_var, None),
            found(&moved_cargo, &moved_rustup),
            "the variables need no home folder"
        );
        assert_eq!(
            RustToolchain::locate(None, None, None),
            RustToolchain::default()
        );
    }

    #[test]
    fn a_toolchain_home_that_doesnt_exist_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let home = Some(dir.path());
        let nothing = RustToolchain::default();
        assert_eq!(RustToolchain::locate(None, None, home), nothing);
        assert!(nothing.readable(&[]).is_empty());
        assert!(nothing.cargo_configs().is_empty());
        assert!(nothing.cargo_credentials().is_empty());

        let rustup = dir.path().join(".rustup");
        std::fs::create_dir(&rustup).unwrap();
        let only_rustup = RustToolchain {
            cargo_home: None,
            rustup_home: Some(rustup.clone()),
        };
        assert_eq!(RustToolchain::locate(None, None, home), only_rustup);
        assert_eq!(only_rustup.readable(&[]), std::slice::from_ref(&rustup));

        // Cargo doesn't fall back to its default home when its variable names another.
        std::fs::create_dir(dir.path().join(".cargo")).unwrap();
        let missing = dir.path().join("missing");
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        for var in [missing.as_os_str(), file.as_os_str(), OsStr::new("src")] {
            assert_eq!(
                RustToolchain::locate(Some(var), None, home),
                only_rustup,
                "{var:?} isn't a folder at an absolute path"
            );
        }
    }

    #[test]
    fn of_cargos_home_only_its_config_files_are_readable() {
        let dir = tempfile::tempdir().unwrap();
        let (cargo, rustup) = (dir.path().join(".cargo"), dir.path().join(".rustup"));
        for folder in [&cargo, &rustup] {
            std::fs::create_dir(folder).unwrap();
        }
        for name in ["bin", "registry", "git"] {
            std::fs::create_dir(cargo.join(name)).unwrap();
        }
        for name in ["credentials.toml", "credentials", "env", ".crates.toml"] {
            std::fs::write(cargo.join(name), "").unwrap();
        }
        let rust = RustToolchain::locate(None, None, Some(dir.path()));
        assert_eq!(
            rust.readable(&[]),
            std::slice::from_ref(&rustup),
            "nothing of a Cargo home without a config file"
        );

        let (config, legacy) = (cargo.join("config.toml"), cargo.join("config"));
        std::fs::create_dir(&legacy).unwrap();
        assert!(
            rust.cargo_configs().is_empty(),
            "a folder isn't a config file"
        );
        std::fs::remove_dir(&legacy).unwrap();
        for file in [&config, &legacy] {
            std::fs::write(file, "").unwrap();
        }
        assert_eq!(rust.cargo_configs(), [config.clone(), legacy.clone()]);
        assert_eq!(rust.readable(&[]), [config, legacy, rustup]);
        assert_eq!(
            rust.cargo_credentials(),
            [cargo.join("credentials.toml"), cargo.join("credentials")]
        );
    }

    #[test]
    fn no_toolchain_grant_is_or_holds_cargos_home_or_overlaps_a_denied_path() {
        let dir = tempfile::tempdir().unwrap();
        let rust = dir.path().join("rust");
        let cargo = rust.join("cargo");
        std::fs::create_dir_all(&cargo).unwrap();
        let config = cargo.join("config.toml");
        std::fs::write(&config, "").unwrap();
        let with_rustup = |rustup_home: &Path| RustToolchain {
            cargo_home: Some(cargo.clone()),
            rustup_home: Some(rustup_home.to_path_buf()),
        };

        // A Rustup home that is Cargo's, or holds it, would grant Cargo's credential files.
        let uppercase = PathBuf::from(rust.to_string_lossy().to_uppercase());
        for rustup in [&cargo, &rust, &uppercase] {
            assert_eq!(
                with_rustup(rustup).readable(&[]),
                std::slice::from_ref(&config),
                "{rustup:?} is or holds Cargo's home, regardless of case"
            );
        }
        let inner = cargo.join("rustup");
        assert_eq!(
            with_rustup(&inner).readable(&[]),
            [config.clone(), inner],
            "a Rustup home in Cargo's holds neither Cargo's home nor its credential files"
        );

        let rustup = dir.path().join("rustup");
        let toolchain = with_rustup(&rustup);
        assert_eq!(toolchain.readable(&[]), [config.clone(), rustup.clone()]);
        let ssh = rustup.join(".ssh");
        assert_eq!(
            toolchain.readable(std::slice::from_ref(&ssh)),
            std::slice::from_ref(&config),
            "a grant that holds a denied path"
        );
        let uppercase_config = PathBuf::from(config.to_string_lossy().to_uppercase());
        for denied in [&config, &uppercase_config] {
            assert_eq!(
                toolchain.readable(std::slice::from_ref(denied)),
                std::slice::from_ref(&rustup),
                "a grant that is a denied path, regardless of case"
            );
        }
        let everything = [dir.path().to_path_buf()];
        assert!(
            toolchain.readable(&everything).is_empty(),
            "grants that lie in a denied folder"
        );
    }

    /// A Cargo home at `cargo` as Cargo leaves it: its `bin`, its registry (index, downloaded
    /// crates and their sources) and git store (clones and checkouts), its config and its
    /// credential files. Returns a source file of a crate from the registry and of one from a
    /// git checkout.
    fn cargo_home_at(cargo: &Path) -> (PathBuf, PathBuf) {
        let registry = cargo.join("registry");
        let from_registry = registry
            .join("src")
            .join("index.crates.io-0123")
            .join("dep-1.0.0");
        let from_git = cargo
            .join("git")
            .join("checkouts")
            .join("dep-0123")
            .join("abc1234");
        for folder in [
            &from_registry,
            &from_git,
            &cargo.join("bin"),
            &registry.join("index"),
            &registry.join("cache"),
            &cargo.join("git").join("db"),
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for name in ["config.toml", "credentials.toml", "credentials", "env"] {
            std::fs::write(cargo.join(name), "").unwrap();
        }
        let files = (from_registry.join("lib.rs"), from_git.join("lib.rs"));
        for file in [&files.0, &files.1] {
            std::fs::write(file, "pub fn dep() {}\n").unwrap();
        }
        files
    }

    #[test]
    fn of_cargos_home_the_sources_of_its_crates_are_readable_not_writable_wherever_it_is() {
        let (home, moved, ws) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (default_cargo, moved_cargo) = (home.path().join(".cargo"), moved.path().join("cargo"));
        // CARGO_HOME unset: Cargo's home is ~/.cargo. Set: it is where it says, and the other
        // one isn't Cargo's.
        for (var, cargo, other) in [
            (None, &default_cargo, &moved_cargo),
            (Some(moved_cargo.as_os_str()), &moved_cargo, &default_cargo),
        ] {
            let (from_registry, from_git) = cargo_home_at(cargo);
            cargo_home_at(other);
            let rust = RustToolchain::locate(var, None, Some(home.path()));
            let sources = [
                cargo.join("registry").join("src"),
                cargo.join("git").join("checkouts"),
            ];
            assert_eq!(rust.cargo_sources(), sources);
            assert_eq!(
                rust.readable(&[]),
                [vec![cargo.join("config.toml")], sources.to_vec()].concat()
            );
            let denied = rust.cargo_credentials();
            assert_eq!(rust.dependency_sources(&denied), sources);
            assert!(
                rust.dependency_sources(std::slice::from_ref(cargo))
                    .is_empty(),
                "sources that lie in a denied folder"
            );

            let w = Workspace::new(ws.path())
                .unwrap()
                .with_readable(&rust.dependency_sources(&denied));
            for path in [&from_registry, &from_git, &sources[0], &sources[1]] {
                let path = path.to_str().unwrap();
                assert_eq!(w.check_read(path), None, "{path} should be readable");
                assert_eq!(w.check_command(&format!("cat {path}")), None, "{path}");
                assert!(w.check_write(path).is_some(), "{path} isn't writable");
                let patch = format!("*** Update File: {path}\n");
                assert!(w.check_patch(&patch).is_some(), "{path} isn't patched");
            }
            for path in [
                cargo.clone(),
                cargo.join("credentials.toml"),
                cargo.join("credentials"),
                cargo.join("config.toml"),
                cargo.join("env"),
                cargo.join("bin"),
                cargo.join("registry"),
                cargo.join("registry").join("index"),
                cargo.join("registry").join("cache"),
                cargo.join("git").join("db"),
                sources[0].join("..").join("..").join("credentials.toml"),
                from_registry.with_file_name(".env"),
                other.join("registry").join("src"),
            ] {
                let path = path.to_str().unwrap();
                assert!(
                    w.check_read(path).is_some(),
                    "{path} should not be readable"
                );
                let command = format!("cat {path}");
                assert!(w.check_command(&command).is_some(), "{command}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_source_folder_of_cargos_home_isnt_read_through_a_link() {
        use std::os::unix::fs::symlink;
        let (home, ws) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let cargo = home.path().join(".cargo");
        let (from_registry, _) = cargo_home_at(&cargo);
        let rust = RustToolchain::locate(None, None, Some(home.path()));
        let w = Workspace::new(ws.path())
            .unwrap()
            .with_readable(&rust.dependency_sources(&[]));
        // A link in a source folder that leads out of it, to Cargo's credentials say.
        let link = from_registry.with_file_name("token.rs");
        symlink(cargo.join("credentials.toml"), &link).unwrap();
        assert!(w.check_read(link.to_str().unwrap()).is_some());

        // Source folders that are links, or lie behind one, to Cargo's home or elsewhere.
        let (registry_src, git) = (cargo.join("registry").join("src"), cargo.join("git"));
        std::fs::rename(&registry_src, home.path().join("src")).unwrap();
        symlink(&cargo, &registry_src).unwrap();
        std::fs::rename(&git, home.path().join("git")).unwrap();
        symlink(home.path().join("git"), &git).unwrap();
        assert!(rust.cargo_sources().is_empty());
        assert!(rust.dependency_sources(&[]).is_empty());
        assert_eq!(rust.readable(&[]), [cargo.join("config.toml")]);
    }

    #[test]
    fn a_patch_is_checked_for_every_line_that_reads_as_a_file_header() {
        let (_ws, _outside, w) = setup();
        let ok = "*** Add File: src/ok.rs\n+x\n";
        // Each of these gets past a reader stricter than the CLI's may be: a header broken from
        // the line before it, indented, oddly spaced or cased, after the end, or quoting a path.
        for hidden in [
            format!("{ok}*** Update File: src/main.rs\r*** Delete File: ../escape.txt\n"),
            format!("{ok}   *** Delete File: .env\n"),
            format!("{ok}***add file :  .git/config\n+x\n"),
            format!("{ok}*** UPDATE  FILE: src/main.rs\n*** move TO: .mcp.json\n"),
            format!("*** Begin Patch\n{ok}*** End Patch\n*** Delete File: ../escape.txt\n"),
            format!("{ok}\u{feff}*** Delete File: .env\n"),
            format!("{ok}*** Delete File: src/old.rs\u{2028}*** Delete File: .env\n"),
            format!("{ok}*** Delete File: \"../escape.txt\"\n"),
        ] {
            assert!(
                w.check_patch(&hidden).is_some(),
                "{hidden:?} should be refused"
            );
        }
        // The lines a patch adds or removes are content, not headers.
        let content =
            "*** Update File: src/main.rs\n@@\n-*** Delete File: .env\n+*** Add File: ../x\n";
        assert_eq!(w.check_patch(content), None);
        assert_eq!(
            patch_paths("*** Begin Patch\r\n*** Add File: src/a.rs\r\n+a\r\n*** End Patch\r\n"),
            Ok(vec!["src/a.rs".to_owned()])
        );
    }
}
