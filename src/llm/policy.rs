//! Path rules every provider applies to a task's file access: stay inside the
//! workspace, never touch credential files, and never write files that make tools
//! run code later (git hooks/config, editor tasks, agent settings).

mod patterns;
mod shell_places;
mod shell_writes;
pub mod tools;

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use shell_places::{Places, Wildcards};
pub(super) use shell_places::{SESSION_REFUSAL, sets_temp};
use tools::{FoundTool, NODE, POWERSHELL, PYTHON, Search, Tool};

/// Why a shell command that names the home folder is refused, and one that names a URL.
const HOME_REFUSAL: &str = "shell commands may not reference the home folder: name files in the \
                            workspace (your temp folder is .proofkin-tmp)";
pub(super) const URL_REFUSAL: &str =
    "shell commands may not access URLs: the network is off for tasks";

/// What a Copilot model whose shell runs in the sandbox is told of the text that the runtime adds
/// to a failed command's output ([`super::sandbox_notice`]), and, if its session has `run_check`,
/// where a test that the sandbox does block runs.
pub(super) fn sandbox_notice_note(run_check: bool) -> String {
    let text = super::sandbox_notice::FIRST_WORDS;
    let tests = if run_check {
        " A test that needs a socket runs with `run_check`."
    } else {
        ""
    };
    format!(
        "When a command fails, the Copilot runtime may add a text that starts with \"{text}\". It \
         adds it to commands that failed for other reasons too, so read the command's own error \
         first. Without a network, socket or access denied error, the sandbox wasn't it: go on as \
         with any failed command.{tests}"
    )
}

/// Directory names whose contents are credentials or agent state. Proofkin's own profile folder
/// isn't one of them: a repository's [`REPOSITORY_DIR`] has its name, so the profile is refused
/// by its own paths instead ([`profile_folders`]).
const SENSITIVE_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".p2pagents",
    ".copilot",
];

/// The folder of a repository where Proofkin reads its plan conventions and skills
/// ([`crate::plan::conventions::FILE`], [`crate::repository_skills::DIR`]). A task may read it,
/// but what it holds tells every later step what to do, so a task may change a file there only
/// when its step names the file as one it changes ([`Workspace::with_changes`]).
const REPOSITORY_DIR: &str = ".proofkin";

/// What the short name Windows gives a `.proofkin` folder (`PROOFK~1`) starts with, in
/// lowercase: a shell command may name the folder by it ([`proofkin_word_refusal`]).
const SHORT_REPOSITORY_DIR: &str = "proofk~";

/// The folder of Proofkin's home that holds its profiles ([`crate::profile::profiles_root`]).
const PROFILES_DIR: &str = "profiles";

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

/// What the names of environment files start with (`.env.local`), which hold secrets unless
/// they are templates ([`ENV_TEMPLATES`]).
const ENV_PREFIX: &str = ".env.";

/// The ends of the names of environment files that are templates, without secrets
/// (`.env.example`).
const ENV_TEMPLATES: &[&str] = &[".example", ".sample", ".template", ".dist"];

/// What the names of private SSH keys start with (`id_ed25519`, `id_rsa.old`).
const SSH_KEYS: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];

/// Files that, if written, run code or change agent permissions later.
const PROTECTED_DIRS: &[&str] = &[
    ".git", ".vscode", ".idea", ".claude", ".codex", ".copilot", ".cursor",
];
const PROTECTED_FILES: &[&str] = &[".mcp.json", ".gitmodules"];

/// The folder of a repository's own hooks, as the names from its top to it.
const HOOKS_DIR: [&str; 2] = [".github", "hooks"];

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

/// The folders of Proofkin's profiles, which hold their tokens and keys, that no task reads or
/// writes in ([`Workspace::new`]), by their own paths: `~/.proofkin` (as [`HOME_SECRETS`] names
/// it), and `PROOFKIN_HOME` and the profiles folder wherever they are.
pub fn profile_folders() -> Vec<PathBuf> {
    let home = std::env::home_dir().map(|home| home.join(".proofkin"));
    let roots = [
        crate::profile::data_root().ok(),
        crate::profile::profiles_root().ok(),
    ];
    let mut folders: Vec<PathBuf> = std::iter::once(home)
        .chain(roots)
        .flatten()
        .filter_map(|folder| std::path::absolute(folder).ok())
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

/// Cargo's credential files in its home: the registry tokens `cargo login` saves.
const CARGO_CREDENTIALS: &[&str] = &["credentials.toml", "credentials"];

/// Cargo's config files in its home: `config.toml`, and `config`, its name before Cargo 1.39.
const CARGO_CONFIGS: &[&str] = &["config.toml", "config"];

/// The folders in Cargo's home that hold the sources of the crates it downloaded, as the names
/// on the way to each: crates from registries, and checkouts of git dependencies.
const CARGO_SOURCES: &[&[&str]] = &[&["registry", "src"], &["git", "checkouts"]];

/// The extensions of the files Windows runs as programs, in the order a shell tries them on a
/// name without one (`PATHEXT`'s): what a command may name in a toolchain's `bin` there
/// ([`Workspace::with_programs`]), not its libraries.
const PROGRAM_EXTENSIONS: &[&str] = &["com", "exe", "bat", "cmd"];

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

    /// The homes to give the Copilot CLI when at least one is linked. The CLI discovers
    /// toolchains from its own environment, and even with both paths granted Rustup may
    /// not see a junction as a folder in the sandbox (#3343). Keep using the original
    /// toolchain for grants and denials so they cover both paths.
    pub(super) fn resolved_homes(&self, denied: &[PathBuf]) -> Option<Self> {
        let cargo = self.cargo_homes();
        let rustup = self.rustup_homes();
        // Only a linked home has a second path, its target.
        if cargo.len() < 2 && rustup.len() < 2 {
            return None;
        }
        let reachable = |homes: &[PathBuf]| {
            let target = match homes {
                [_, real] => real.clone(),
                // Don't fall back to the link itself if only the other home resolved.
                [home] if link_on_way(home).is_none() => plain_home(home.clone())?,
                _ => return None,
            };
            std::fs::read_dir(&target).ok().map(|_| target)
        };
        // Cargo's home isn't itself a grant. Its own credential files are denied inside
        // it, but neither name of the home may be inside a credential store.
        let cargo_denied = denied
            .iter()
            .flat_map(|path| named_and_real(path))
            .any(|secret| cargo.iter().any(|home| is_within(home, &secret)));
        let cargo_home = reachable(&cargo).filter(|_| !cargo_denied);
        let rustup = self.granted(rustup, denied);
        let rustup_home = reachable(&rustup);
        let redirect = (cargo.len() == 2 && cargo_home.is_some())
            || (rustup.len() == 2 && rustup_home.is_some());
        redirect.then_some(Self {
            cargo_home,
            rustup_home,
        })
    }

    /// What Proofkin adds to the Copilot CLI's own toolchain grants for a sandboxed shell
    /// to run Cargo: Cargo's config files, and Rustup's home, whose settings and
    /// toolchains the Rustup proxies in Cargo's `bin` read. And, whatever the CLI grants, the
    /// sources of the crates Cargo downloaded ([`Self::cargo_sources`]), so a model can read
    /// its project's dependencies. Each both in its home as named and in the folder that home
    /// leads to where it is a link ([`Self::cargo_homes`], [`Self::rustup_homes`]), by both
    /// paths or by neither (#3343). Never a path that is or holds Cargo's home, by either path,
    /// so Cargo's credential files are never granted, nor one that meets a `denied` path,
    /// links followed: no grant relies on a sandbox letting a denial inside it win, or opens a
    /// credential where the sandbox can't deny paths.
    pub fn readable(&self, denied: &[PathBuf]) -> Vec<PathBuf> {
        self.readable_with(denied, &BuildTools::default())
    }

    /// What every tool in the table ([`tools::TOOLS`]) has the sandbox read and run, this
    /// toolchain's among them. The other tools' folders are checked in the same way: one could
    /// lead to or contain Cargo's home under a different name.
    pub(super) fn readable_with(&self, denied: &[PathBuf], tools: &BuildTools) -> Vec<PathBuf> {
        self.granted(tools::folders(self, tools), denied)
    }

    /// What Rust's row of the table grants ([`Self::readable`]), before any path is refused.
    fn own_paths(&self) -> Vec<PathBuf> {
        let mut paths = self.cargo_configs();
        paths.extend(self.cargo_sources());
        paths.extend(self.rustup_homes());
        paths
    }

    /// Cargo's home as named, then the folder it leads to where it is a link ([`real_home`]).
    fn cargo_homes(&self) -> Vec<PathBuf> {
        with_real_home(self.cargo_home.as_deref())
    }

    /// Rustup's home as named, then the folder it leads to where it is a link ([`real_home`]).
    fn rustup_homes(&self) -> Vec<PathBuf> {
        with_real_home(self.rustup_home.as_deref())
    }

    /// The folders whose programs a model's shell command may name by their full paths
    /// ([`Workspace::with_programs`]), since the sandbox lets it run them: Cargo's `bin`, which
    /// the Copilot CLI grants, and the `bin` of each toolchain in Rustup's home where
    /// [`Self::readable`] grants that home, in each home as named and as resolved. Only where
    /// each name on the way from its home is a real folder, not a link that could lead
    /// elsewhere; never the homes themselves, nor a folder that meets a `denied` path.
    pub fn program_folders(&self, denied: &[PathBuf]) -> Vec<PathBuf> {
        let real = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
        let mut folders: Vec<PathBuf> = self
            .cargo_homes()
            .into_iter()
            .map(|home| home.join("bin"))
            .filter(|bin| real(bin))
            .collect();
        for toolchains in self
            .granted(self.rustup_homes(), denied)
            .iter()
            .map(|home| home.join("toolchains"))
        {
            let Some(entries) = real(&toolchains)
                .then(|| std::fs::read_dir(&toolchains).ok())
                .flatten()
            else {
                continue;
            };
            let mut bins: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|toolchain| real(toolchain) && real(&toolchain.join("bin")))
                .map(|toolchain| toolchain.join("bin"))
                .collect();
            bins.sort();
            folders.extend(bins);
        }
        self.granted(folders, denied)
    }

    /// The sources of the crates Cargo downloaded that [`Self::readable`] grants: what a
    /// model may read, not write, of its project's dependencies outside its workspace.
    pub fn dependency_sources(&self, denied: &[PathBuf]) -> Vec<PathBuf> {
        self.granted(self.cargo_sources(), denied)
    }

    /// Of `paths`, those that neither are nor hold Cargo's home, and neither are, hold nor lie
    /// in a `denied` path. Each path, each home and each denied path counts both as named and
    /// with its links followed ([`named_and_real`]), and a path in a toolchain home that is a
    /// link counts in both the home's paths ([`Self::linked_homes`]): so a path is kept by both
    /// paths or by neither, and none reaches Cargo's home or a credential store through a link.
    pub(super) fn granted(&self, mut paths: Vec<PathBuf>, denied: &[PathBuf]) -> Vec<PathBuf> {
        let cargo_homes: Vec<PathBuf> = self
            .cargo_homes()
            .iter()
            .flat_map(|home| named_and_real(home))
            .collect();
        let denied: Vec<PathBuf> = denied
            .iter()
            .flat_map(|secret| named_and_real(secret))
            .collect();
        let links = self.linked_homes();
        let allowed = |path: &Path| {
            let holds_cargo = cargo_homes.iter().any(|home| is_within(home, path));
            let meets_denied = denied
                .iter()
                .any(|secret| is_within(secret, path) || is_within(path, secret));
            !holds_cargo && !meets_denied
        };
        paths.retain(|path| {
            let twins = links.iter().flat_map(|(named, real)| {
                [(named, real), (real, named)]
                    .into_iter()
                    .filter_map(|(from, to)| Some(to.join(path.strip_prefix(from).ok()?)))
            });
            std::iter::once(path.clone())
                .chain(twins)
                .flat_map(|path| named_and_real(&path))
                .all(|path| allowed(&path))
        });
        paths
    }

    /// Each toolchain home that is or lies behind a link ([`real_home`]), as named, with the
    /// folder it leads to.
    fn linked_homes(&self) -> Vec<(PathBuf, PathBuf)> {
        [&self.cargo_home, &self.rustup_home]
            .into_iter()
            .flatten()
            .filter_map(|home| Some((home.clone(), real_home(home)?)))
            .collect()
    }

    /// Cargo's config files that exist in its home, as named and as resolved.
    pub fn cargo_configs(&self) -> Vec<PathBuf> {
        self.in_cargo_home(CARGO_CONFIGS, Path::is_file)
    }

    /// The folders in Cargo's home, as named and as resolved, that hold the sources of the
    /// crates it downloaded (`registry/src` and `git/checkouts`) where each name on the way
    /// from its home is a real folder, not a link: a shell that may write Cargo's registry
    /// can't make a grant of one lead elsewhere, to Cargo's home say.
    pub fn cargo_sources(&self) -> Vec<PathBuf> {
        let homes = self.cargo_homes();
        CARGO_SOURCES
            .iter()
            .flat_map(|names| {
                homes.iter().filter_map(move |home| {
                    names.iter().try_fold(home.clone(), |path, name| {
                        let path = path.join(name);
                        let folder = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
                        folder.then_some(path)
                    })
                })
            })
            .collect()
    }

    /// Cargo's credential files that exist in its home, as named and as resolved: a sandbox
    /// that denies them must deny them by both paths.
    pub fn cargo_credentials(&self) -> Vec<PathBuf> {
        self.in_cargo_home(CARGO_CREDENTIALS, Path::exists)
    }

    /// The paths of these names in Cargo's home, as named and as resolved, that `keep` keeps.
    fn in_cargo_home(&self, names: &[&str], keep: fn(&Path) -> bool) -> Vec<PathBuf> {
        let homes = self.cargo_homes();
        names
            .iter()
            .flat_map(|name| homes.iter().map(move |home| home.join(name)))
            .filter(|path| keep(path))
            .collect()
    }
}

/// `path`, then, where it exists, its path with every link followed ([`without_verbatim`]).
pub(super) fn named_and_real(path: &Path) -> Vec<PathBuf> {
    let real = std::fs::canonicalize(path).ok().map(without_verbatim);
    std::iter::once(path.to_path_buf()).chain(real).collect()
}

/// `home`, then the folder it leads to where it is a link ([`real_home`]).
fn with_real_home(home: Option<&Path>) -> Vec<PathBuf> {
    home.into_iter()
        .flat_map(|home| std::iter::once(home.to_path_buf()).chain(real_home(home)))
        .collect()
}

/// Where the toolchain home `home` leads, if it or a folder on its way is a link (a junction or
/// symbolic link, as a Windows worker's homes on a Dev Drive are, #3343, [`link_on_way`]): its
/// path with every link followed, where that is another existing folder at an absolute path in
/// Unicode that a sandbox policy can name, not a verbatim one (`\\?\Volume{…}\`).
fn real_home(home: &Path) -> Option<PathBuf> {
    link_on_way(home)?;
    let real = plain_home(std::fs::canonicalize(home).ok()?)?;
    (real != home && nameable_folder(&real)).then_some(real)
}

/// A drive path, never a verbatim Windows path, for both policy and environment.
fn plain_home(path: PathBuf) -> Option<PathBuf> {
    let path = without_verbatim(path);
    (!path.to_string_lossy().starts_with(r"\\?\")).then_some(path)
}

/// The last folder on the way to `path`, or `path` itself, that is a link (a junction or
/// symbolic link): a sandbox that checks access on a link's target checks the target of one
/// above a home as well (`C:\toolchains` linked to a Dev Drive, `C:\toolchains\rustup`).
fn link_on_way(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|path| std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()))
}

/// Doctor reports each link alongside the environment the Copilot CLI gets. An agent
/// only needs the warnings.
pub(crate) struct ToolchainLinks {
    pub resolved: RustToolchain,
    pub reachable: Vec<(&'static str, PathBuf)>,
    pub unreachable: Vec<UnreachableHome>,
}

/// A toolchain home that is a link (a junction or symbolic link) whose target a model's
/// sandbox can't reach, so Cargo can't start in the model's shell (#3343).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreachableHome {
    /// The variable that sets it: `CARGO_HOME` or `RUSTUP_HOME`.
    pub var: &'static str,
    /// The home as named: the variable's value, else `~/.cargo` or `~/.rustup`.
    pub home: PathBuf,
    /// Where the link leads, links followed where they can be; none where it can't be read.
    pub target: Option<PathBuf>,
    /// Why the sandbox can't reach it.
    pub why: Unreachable,
}

/// Why a model's sandbox can't reach a toolchain home's target ([`UnreachableHome`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreachable {
    /// The target is missing, or isn't a folder.
    Missing,
    /// The link can't be followed or the target folder can't be read.
    Unreadable,
    /// The target has no path a sandbox policy can name: one on a volume without a drive
    /// letter (`\\?\Volume{…}\`), or not in Unicode.
    Unnameable,
    /// The target is a folder the sandbox doesn't grant ([`RustToolchain::readable`]): a
    /// Rustup home that is or holds Cargo's home, or one that is, holds or lies in a denied
    /// path; or a Cargo home that is or lies in a denied path, by its name or its target, so
    /// the sandbox denies all of it.
    NotGranted,
}

impl UnreachableHome {
    /// What doctor and an agent that runs models say of it: the home, its target and what to
    /// do.
    pub fn warning(&self) -> String {
        let whose = if self.var == "CARGO_HOME" {
            "Cargo's"
        } else {
            "Rustup's"
        };
        let target = self.target.as_ref().map_or_else(
            || "an unknown target".to_owned(),
            |target| target.display().to_string(),
        );
        const SANDBOXED: &str = "so Cargo can't start in a model's sandboxed shell";
        let (what, effect, fix) = match self.why {
            Unreachable::Missing => (
                "which is missing",
                "so Cargo can't use it, in a model's sandboxed shell or out of it",
                format!(
                    "mount the drive it is on, or link it to the folder the toolchain is in, or \
                     set {} to that folder",
                    self.var
                ),
            ),
            Unreachable::Unreadable => (
                "which can't be read",
                "so the sandbox can't reach it",
                format!(
                    "check the link and the folder's permissions, or set {} to a readable folder",
                    self.var
                ),
            ),
            Unreachable::Unnameable => (
                "which has no path the sandbox can name",
                SANDBOXED,
                format!(
                    "give its drive a letter, then link it by that path, or set {} to it",
                    self.var
                ),
            ),
            Unreachable::NotGranted if self.var == "CARGO_HOME" => (
                "which the sandbox doesn't grant, since it is or lies in a credential store",
                SANDBOXED,
                format!(
                    "move Cargo's home to a folder outside any credential store and set {} to it",
                    self.var
                ),
            ),
            Unreachable::NotGranted => (
                "which the sandbox doesn't grant, since it is or holds Cargo's home or meets a \
                 credential store",
                SANDBOXED,
                format!(
                    "move Rustup's home to a folder of its own and set {} to it",
                    self.var
                ),
            ),
        };
        format!(
            "{whose} home {} is a link to {target}, {what}, {effect}: {fix}",
            self.home.display()
        )
    }
}

impl RustToolchain {
    /// [`Self::unreachable_homes`] of the toolchain the Cargo of this process uses, with what
    /// a model's sandbox denies: the home folder's credential stores and Cargo's credential
    /// files.
    pub fn unreachable_from_env() -> Vec<UnreachableHome> {
        Self::links_from_env().unreachable
    }

    pub(crate) fn links_from_env() -> ToolchainLinks {
        let mut denied = home_secret_paths();
        denied.extend(Self::from_env().cargo_credentials());
        Self::home_links(
            std::env::var_os("CARGO_HOME").as_deref(),
            std::env::var_os("RUSTUP_HOME").as_deref(),
            std::env::home_dir().as_deref(),
            &denied,
        )
    }

    /// The toolchain homes, for these values of `CARGO_HOME` and `RUSTUP_HOME` and this home
    /// folder ([`Self::locate`]), that are links, or lie behind one ([`link_on_way`]), whose
    /// targets a model's sandbox can't reach with these `denied` paths: the target is missing
    /// or unreadable, or it resolves to no folder the sandbox grants ([`real_home`],
    /// [`Self::readable`]), or Cargo's home is or lies in a denied path, which the sandbox
    /// then denies all of. A home with no link on its way has none, nor one that isn't there
    /// behind a link that leads somewhere.
    pub fn unreachable_homes(
        cargo_home: Option<&OsStr>,
        rustup_home: Option<&OsStr>,
        home: Option<&Path>,
        denied: &[PathBuf],
    ) -> Vec<UnreachableHome> {
        Self::home_links(cargo_home, rustup_home, home, denied).unreachable
    }

    pub(crate) fn home_links(
        cargo_home: Option<&OsStr>,
        rustup_home: Option<&OsStr>,
        home: Option<&Path>,
        denied: &[PathBuf],
    ) -> ToolchainLinks {
        let rust = Self::locate(cargo_home, rustup_home, home);
        let resolved = rust.resolved_homes(denied).unwrap_or_default();
        let mut reachable = Vec::new();
        let mut unreachable = Vec::new();
        for (var, value, default, reached) in [
            ("CARGO_HOME", cargo_home, ".cargo", &resolved.cargo_home),
            ("RUSTUP_HOME", rustup_home, ".rustup", &resolved.rustup_home),
        ] {
            let Some(named) = named_home(value, home, default) else {
                continue;
            };
            let Some(link) = link_on_way(&named) else {
                continue;
            };
            let target = std::fs::canonicalize(&named).map(without_verbatim);
            let (target, why) = match target {
                Err(error) => {
                    let missing = error.kind() == std::io::ErrorKind::NotFound;
                    // A missing home below a working link isn't a broken link.
                    if missing && link != named.as_path() && std::fs::canonicalize(link).is_ok() {
                        continue;
                    }
                    let rest = named.strip_prefix(link).unwrap_or(Path::new(""));
                    let target = std::fs::read_link(link).ok().map(|target| {
                        let target = without_verbatim(target);
                        if rest.as_os_str().is_empty() {
                            target
                        } else {
                            target.join(rest)
                        }
                    });
                    let why = if missing {
                        Unreachable::Missing
                    } else {
                        Unreachable::Unreadable
                    };
                    (target, why)
                }
                Ok(real) if reached.as_ref() == Some(&real) => {
                    reachable.push((var, named));
                    continue;
                }
                Ok(real) => {
                    let why = match std::fs::metadata(&real) {
                        Err(_) => Unreachable::Unreadable,
                        Ok(meta) if !meta.is_dir() => Unreachable::Missing,
                        Ok(_) if real_home(&named).is_none() => Unreachable::Unnameable,
                        Ok(_) if std::fs::read_dir(&real).is_err() => Unreachable::Unreadable,
                        Ok(_) => Unreachable::NotGranted,
                    };
                    (Some(real), why)
                }
            };
            unreachable.push(UnreachableHome {
                var,
                home: named,
                target,
                why,
            });
        }
        ToolchainLinks {
            resolved,
            reachable,
            unreachable,
        }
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

/// What the name of each file has that the Copilot CLI saves a tool's long output in.
pub(crate) const SAVED_OUTPUT: &str = "-copilot-tool-output-";

/// The folder that holds the private folders of Copilot sessions for long outputs
/// ([`crate::profile::Profile::outputs_folder`]). A session reads only its own folder there, even
/// one whose workspace holds them all ([`Workspace::in_profile`]).
pub(crate) const PRIVATE_OUTPUTS: &str = ".proofkin-outputs";

/// Whether `path` is or is in a folder named [`PRIVATE_OUTPUTS`], in any letter case.
fn in_private_outputs(path: &Path) -> bool {
    path.components()
        .any(|name| lower(name.as_os_str()) == PRIVATE_OUTPUTS)
}

/// The temp folder of the model whose workspace is `workspace` (see [`TEMP_DIR`]).
pub fn temp_folder(workspace: &Path) -> PathBuf {
    workspace.join(TEMP_DIR)
}

/// The variable of a developer prompt that names Visual C++'s folder.
const VC_INSTALL_DIR: &str = "VCINSTALLDIR";

/// The variables of the MSVC environment a Visual Studio developer prompt has, which the
/// Copilot CLI starts with so that a model's shell, which gets the CLI's environment, has them
/// too (#1524). With `VCINSTALLDIR` set, rustc and the cc crate take `link.exe` and `cl.exe`
/// from `PATH`, as in a developer prompt, rather than search for Visual Studio with its setup
/// API, `vswhere` and the registry, which fail in the sandbox.
const MSVC_VARS: [&str; 5] = ["PATH", "LIB", "INCLUDE", "LIBPATH", VC_INSTALL_DIR];

/// The MSVC linker rustc's MSVC target links with and the C compiler build scripts compile
/// with, as the cc crate finds them (the way rustc and the cc crate in build scripts find
/// them): the tools, and the folders on the variables of the MSVC environment they run with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundLinker {
    pub linker: PathBuf,
    /// `cl.exe`, if the linker's toolset has it.
    pub compiler: Option<PathBuf>,
    pub lib: Vec<PathBuf>,
    pub path: Vec<PathBuf>,
    pub include: Vec<PathBuf>,
    pub libpath: Vec<PathBuf>,
    /// Visual C++'s folder, if the tools run with a `VCINSTALLDIR` (in a developer prompt).
    pub vc: Option<PathBuf>,
}

impl FoundLinker {
    /// The `link.exe` and `cl.exe` for this machine's architecture, if Visual Studio (or its
    /// Build Tools) has a linker. Each variable holds the folders the cc crate's discovery
    /// gives the tools (the toolset's and the Windows SDK's, then this process's), else, where
    /// it gives none, this process's, which the tools inherit: so in a developer prompt, whose
    /// tools discovery takes from `PATH`.
    #[cfg(windows)]
    pub fn discover() -> Option<Self> {
        let arch = std::env::consts::ARCH;
        let linker = cc::windows_registry::find_tool(arch, "link.exe")?;
        let compiler = cc::windows_registry::find_tool(arch, "cl.exe");
        let tools: Vec<&cc::Tool> = std::iter::once(&linker).chain(&compiler).collect();
        let folders = |name: &str| -> Vec<PathBuf> {
            // A later value of a variable wins over an earlier one, as when the tool runs.
            let given: Vec<OsString> = tools
                .iter()
                .filter_map(|tool| {
                    tool.get_envs()
                        .rev()
                        .find(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, value)| value.to_os_string())
                })
                .collect();
            let values = if given.is_empty() {
                std::env::var_os(name).into_iter().collect()
            } else {
                given
            };
            values
                .iter()
                .flat_map(std::env::split_paths)
                .filter(|folder| !folder.as_os_str().is_empty())
                .collect()
        };
        Some(Self {
            linker: linker.path().to_path_buf(),
            compiler: compiler.as_ref().map(|tool| tool.path().to_path_buf()),
            lib: folders("LIB"),
            path: folders("PATH"),
            include: folders("INCLUDE"),
            libpath: folders("LIBPATH"),
            vc: folders(VC_INSTALL_DIR).into_iter().next(),
        })
    }
}

/// What a model's shell runs besides the Rust toolchain on a Windows worker, whose sandbox
/// grants only what it is told to: PowerShell 7, the shell itself, the MSVC linker and C
/// compiler, with the MSVC environment a developer prompt has for them, the Windows SDK they
/// use, Node.js and Python. The table of the tools ([`tools::TOOLS`]) says how each is found,
/// what of it the sandbox grants and what goes on `PATH`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildTools {
    /// The MSVC linker found, if one was.
    pub linker: Option<PathBuf>,
    /// The C compiler found with it, if one was.
    pub compiler: Option<PathBuf>,
    /// The folders in Visual Studio and Windows Kits the tools need: their own, and those the
    /// variables of their MSVC environment name.
    pub msvc_folders: Vec<PathBuf>,
    /// The MSVC environment of a developer prompt for the tools found, which the Copilot CLI
    /// starts with ([`Self::developer_env`]): each of its variables (`PATH`, `LIB`, `INCLUDE`,
    /// `LIBPATH` and `VCINSTALLDIR`) that names a folder, with the folders it names in order.
    pub msvc_env: Vec<(&'static str, Vec<PathBuf>)>,
    /// The PowerShell 7 the shell is, as [`POWERSHELL`] finds it.
    pub powershell: Option<FoundTool>,
    /// The Node.js the shell runs, as [`NODE`] finds it.
    pub node: Option<FoundTool>,
    /// The Python the shell runs, as [`PYTHON`] finds it.
    pub python: Option<FoundTool>,
    /// The folder with the `python3` that runs it, where it has none of its own
    /// ([`tools::python3_for`]).
    pub python3: Option<PathBuf>,
}

/// How often a copy that can't be held, as an agent removes it, is looked for. Its folder goes at
/// once, before what is in it.
const HOLD_TRIES: usize = 5;
const HOLD_RETRY: std::time::Duration = std::time::Duration::from_millis(100);

impl BuildTools {
    /// This machine's: on Windows, the linker and compiler the cc crate finds, and the
    /// PowerShell 7, Node.js and Python the table finds; elsewhere none, since the sandboxes
    /// there read system folders anyway.
    pub fn from_env() -> Self {
        Self::locate(Self::linker_here(), Some(&Search::here()))
    }

    /// As [`Self::from_env`], with the Python to use if it starts in the sandbox, for a check
    /// that finds out.
    pub(super) fn to_check() -> Self {
        Self::locate_with(Self::linker_here(), Some(&Search::here()), Tool::search)
    }

    fn linker_here() -> Option<FoundLinker> {
        #[cfg(windows)]
        return FoundLinker::discover();
        #[cfg(not(windows))]
        None
    }

    /// This machine's linker and compiler with the PowerShell 7, Node.js and Python of `shell`.
    pub(super) fn with_shell_of(shell: &Self) -> Self {
        Self {
            powershell: shell.powershell.clone(),
            node: shell.node.clone(),
            python: shell.python.clone(),
            python3: shell.python3.clone(),
            ..Self::locate(Self::linker_here(), None)
        }
    }

    /// The build tools of discovery `found` and, on Windows, those the table finds with
    /// `search`. What discovery doesn't give comes from the toolset found: `PATH` has the tools'
    /// own folders first, `LIBPATH` the
    /// toolset's library folders (those on `LIB` in Visual C++'s folder), and `VCINSTALLDIR` is
    /// Visual C++'s folder (the nearest one named `VC` that holds the linker). Of the folders
    /// the tools are in and these variables name, only those in Visual Studio or Windows Kits
    /// are kept for the sandbox (a folder that lies in one named `Microsoft Visual Studio…` or
    /// `Windows Kits`): the variables hold the rest of the machine's too. Each kept folder is
    /// an existing one at an absolute path in Unicode, which a sandbox policy can name.
    pub fn locate(found: Option<FoundLinker>, search: Option<&Search>) -> Self {
        Self::locate_with(found, search, Tool::proven)
    }

    /// [`Self::locate`], with the Python that `python` picks.
    fn locate_with(
        found: Option<FoundLinker>,
        search: Option<&Search>,
        python: fn(&Tool, &Search) -> Option<FoundTool>,
    ) -> Self {
        let search = search.filter(|search| search.windows);
        let mut tools = Self {
            powershell: search.and_then(|search| POWERSHELL.search(search)),
            node: search.and_then(|search| NODE.search(search)),
            python: search.and_then(|search| python(&PYTHON, search)),
            ..Self::default()
        };
        if let Some((python, search)) = tools.python.as_ref().zip(search) {
            let places = [&search.tools, &search.user_tools].into_iter().flatten();
            let places: Vec<&Path> = places.map(PathBuf::as_path).collect();
            tools.python3 = tools::python3_for(python, &places).unwrap_or_else(|error| {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    eprintln!(
                        "  copilot: a model's shell has no `python3`, only `python`: {error}"
                    );
                });
                None
            });
        }
        let Some(found) = found else {
            return tools;
        };
        let own: Vec<PathBuf> = std::iter::once(&found.linker)
            .chain(&found.compiler)
            .filter_map(|tool| tool.parent().map(Path::to_path_buf))
            .collect();
        let vc = found.vc.or_else(|| vc_folder(&found.linker));
        let toolset_lib = found
            .lib
            .iter()
            .filter(|folder| vc.as_ref().is_some_and(|dir| is_within(folder, dir)))
            .cloned();
        let libpath = distinct(toolset_lib.chain(found.libpath));
        let path = distinct(own.iter().cloned().chain(found.path));
        let (lib, include) = (distinct(found.lib), distinct(found.include));
        let vc: Vec<PathBuf> = vc.into_iter().collect();
        let named = [&lib, &path, &include, &libpath, &vc];
        for folder in own.iter().chain(named.into_iter().flatten()) {
            let known = tools
                .msvc_folders
                .iter()
                .any(|kept| same_folder(kept, folder));
            if !known && in_build_tools(folder) && nameable_folder(folder) {
                tools.msvc_folders.push(folder.clone());
            }
        }
        tools.msvc_env = MSVC_VARS
            .into_iter()
            .zip([path, lib, include, libpath, vc])
            .filter(|(_, folders)| !folders.is_empty())
            .collect();
        tools.linker = Some(found.linker);
        tools.compiler = found.compiler;
        tools
    }

    /// The variables of [`Self::msvc_env`] as the Copilot CLI starts with them: the folders
    /// each names, joined as `PATH` joins them, and `VCINSTALLDIR` with a separator at its end,
    /// as a developer prompt has it. One whose folders can't be joined is left out.
    pub fn developer_env(&self) -> Vec<(String, OsString)> {
        self.msvc_env
            .iter()
            .filter_map(|(name, folders)| {
                let value = match *name {
                    VC_INSTALL_DIR => folders.first()?.join("").into_os_string(),
                    _ => std::env::join_paths(folders).ok()?,
                };
                Some(((*name).to_owned(), value))
            })
            .collect()
    }

    /// What a sandboxed shell may read and run of these tools, never write: their folders,
    /// except one that is, holds or lies in a `denied` path, links followed.
    pub fn readable(&self, denied: &[PathBuf]) -> Vec<PathBuf> {
        RustToolchain::default().readable_with(denied, self)
    }

    /// The folders the shell's `PATH` starts with, in the table's order: PowerShell 7's, then
    /// that of a Node.js Proofkin brought, then that of the `python3` made for Python, whose own
    /// folder may have a `python3` that is another program, and Python's. Only those among
    /// `granted`, what the sandbox may read and run ([`RustToolchain::readable_with`]), and a
    /// `python3` only with the Python it runs.
    pub(super) fn first_on_path(&self, granted: &[PathBuf]) -> Vec<PathBuf> {
        let python = self.granted_python(granted);
        let python3 = self.python3.as_ref();
        let python3 = python3.filter(|folder| python.is_some() && granted.contains(folder));
        let mut folders = Vec::new();
        for tool in tools::TOOLS {
            if tool.name == PYTHON.name {
                folders.extend(python3.map(|folder| folder.join(tools::PYTHON3_ON_PATH)));
            }
            let found = (tool.first_on_path)(self).map(|found| &found.folder);
            folders.extend(found.filter(|folder| granted.contains(folder)).cloned());
        }
        folders
    }

    /// `granted` without the folders of Python and its `python3` that have a credential store now:
    /// one may have come since those were granted.
    pub(super) fn without_credentials(&self, mut granted: Vec<PathBuf>) -> Vec<PathBuf> {
        let now = (PYTHON.folders)(&RustToolchain::default(), self);
        let python = self.python.iter().map(|found| &found.folder);
        let own: Vec<_> = python.chain(&self.python3).collect();
        granted.retain(|folder| !own.contains(&folder) || now.contains(folder));
        granted
    }

    /// The Python the shell has, if its folder is among `granted`, what the sandbox may read and
    /// run.
    pub(super) fn granted_python(&self, granted: &[PathBuf]) -> Option<&FoundTool> {
        let python = self.python.as_ref();
        python.filter(|python| granted.contains(&python.folder))
    }

    /// The program of [`Self::granted_python`]: the one a command may name by its full path.
    pub(super) fn python_program(&self, granted: &[PathBuf]) -> Option<PathBuf> {
        let python = self.granted_python(granted)?;
        Some(python.folder.join("python.exe"))
    }

    /// Whether `python` runs in the shell: one is still there, its folder is among `granted`, and
    /// no check found that it doesn't start in the sandbox, or hangs there.
    pub(super) fn runs_python(&self, granted: &[PathBuf]) -> bool {
        let there = self.python_program(granted).is_some_and(|it| it.is_file());
        let python = self.granted_python(granted);
        there && python.is_some_and(|found| PYTHON.starts(found) && !PYTHON.hung(found))
    }

    /// The folders of the PowerShell 7, Node.js and Python the shell has, and that with the
    /// `python3` made for it.
    pub(super) fn shell_folders(&self) -> Vec<PathBuf> {
        let found = [&self.powershell, &self.node, &self.python];
        let found = found.into_iter().flatten().map(|tool| &tool.folder);
        found.chain(&self.python3).cloned().collect()
    }

    /// [`Self::shell_folders`] of this machine now.
    pub(super) fn shell_folders_now() -> Vec<PathBuf> {
        Self::locate(None, Some(&Search::here())).shell_folders()
    }

    /// The tools `look` finds, with the copies Proofkin brought among them held for use: while
    /// those are kept, no agent removes them. One that an agent is removing just now is looked
    /// for again, for another to take its place, and is left out if none does. `look` may block:
    /// it asks programs their version and searches for the linker.
    pub(super) async fn held(
        look: impl Fn() -> Self + Send + Sync + 'static,
    ) -> anyhow::Result<(Self, Vec<crate::brought_tools::InUse>)> {
        let look = Arc::new(look);
        let mut tries = 1;
        loop {
            let look = look.clone();
            let mut tools = tokio::task::spawn_blocking(move || look()).await?;
            let (mut held, mut going) = (Vec::new(), false);
            for (tool, found) in [
                (&POWERSHELL, &mut tools.powershell),
                (&NODE, &mut tools.node),
                (&PYTHON, &mut tools.python),
            ] {
                let Some(copy) = found.as_ref().filter(|copy| copy.brought) else {
                    continue;
                };
                match tool.hold(copy) {
                    Ok(Some(copy)) => held.push(copy),
                    Ok(None) => {
                        *found = None;
                        going = true;
                    }
                    // Nothing says that it goes: it serves, as the machine's own does.
                    Err(error) => {
                        eprintln!("  copilot: {} can't be held for use: {error}", tool.name);
                    }
                }
            }
            if !going || tries == HOLD_TRIES {
                tools.python3 = tools.python3.filter(|_| tools.python.is_some());
                return Ok((tools, held));
            }
            tries += 1;
            tokio::time::sleep(HOLD_RETRY).await;
        }
    }

    /// Whether a model step's shell can link Rust code, and so build and run its tests, in
    /// the sandbox on this machine, under these denials; and why not when it can't. It can
    /// only when the Copilot CLI starts with a developer prompt's MSVC environment and the
    /// sandbox reads the folders it names in Visual Studio and Windows Kits (#1524).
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
        let granted = |folder: &Path| readable.iter().any(|kept| same_folder(kept, folder));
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
        let sdk = self
            .msvc_folders
            .iter()
            .any(|folder| tools::in_sdk(folder) && granted(folder));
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
        let Some(compiler) = &self.compiler else {
            return (
                false,
                format!(
                    "{CANT}: no C compiler (cl.exe) was found with the linker {}, and build \
                     scripts that compile C code need one; install the C++ workload (Desktop \
                     development with C++) with Visual Studio's installer",
                    linker.display()
                ),
            );
        };
        if !compiler.parent().is_some_and(granted) {
            return (
                false,
                format!(
                    "{CANT}: the sandbox grants only folders in Visual Studio and Windows Kits, \
                     outside credential folders, and the C compiler {} isn't in one",
                    compiler.display()
                ),
            );
        }
        let env = self.developer_env();
        let missing: Vec<&str> = MSVC_VARS
            .into_iter()
            .filter(|var| !env.iter().any(|(name, _)| name == var))
            .collect();
        if !missing.is_empty() {
            return (
                false,
                format!(
                    "{CANT}: the Copilot CLI would start without {} of the MSVC environment a \
                     developer prompt has, which its shell needs to find and run the tools; \
                     repair the C++ workload and the Windows SDK with Visual Studio's installer",
                    and_list(&missing)
                ),
            );
        }
        for (name, folders) in &self.msvc_env {
            let ours: Vec<&PathBuf> = folders
                .iter()
                .filter(|folder| in_build_tools(folder) && nameable_folder(folder))
                .collect();
            if let Some(folder) = ours.iter().find(|folder| !granted(folder)) {
                return (
                    false,
                    format!(
                        "{CANT}: the sandbox can't read {}, which {name} names: it is, holds or \
                         lies in a credential folder",
                        folder.display()
                    ),
                );
            }
            if ours.is_empty() {
                return (
                    false,
                    format!(
                        "{CANT}: the sandbox grants only folders in Visual Studio and Windows \
                         Kits, and none of the folders {name} names is in one"
                    ),
                );
            }
        }
        let node = match &self.node {
            Some(node) if granted(&node.folder) => {
                format!("; Node.js in {}", node.folder.display())
            }
            _ => "; no Node.js 18 or later found".to_owned(),
        };
        (
            true,
            format!(
                "a model step can link and run tests: its shell gets a developer prompt's {} \
                 from the Copilot CLI, and its sandbox reads {}, {} and {} folders of Visual \
                 Studio and Windows Kits{node}",
                and_list(&MSVC_VARS),
                linker.display(),
                compiler.display(),
                self.msvc_folders.len()
            ),
        )
    }
}

/// Visual C++'s folder: the nearest one named `VC` that holds `linker`, as Visual Studio keeps
/// its MSVC toolsets in `VC\Tools\MSVC`.
fn vc_folder(linker: &Path) -> Option<PathBuf> {
    linker
        .ancestors()
        .skip(1)
        .find(|folder| {
            folder
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("vc"))
        })
        .map(Path::to_path_buf)
}

/// `folders` without repeats, each where it first is ([`same_folder`]).
fn distinct(folders: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut kept: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if !kept.iter().any(|seen| same_folder(seen, &folder)) {
            kept.push(folder);
        }
    }
    kept
}

/// Whether `a` and `b` are the same folder, regardless of case ([`is_within`]).
fn same_folder(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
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

/// `path` without the `\\?\` that canonicalizing gives a path on a Windows drive.
fn without_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// A toolchain home: the variable's value unless it is empty, else `default` in the home
/// folder. Keep its name even for a link: grants and denials need it as well as the target
/// the CLI uses ([`RustToolchain::resolved_homes`]). Only an existing folder at an absolute
/// path in Unicode: Cargo resolves a relative one against each command's folder.
fn toolchain_home(var: Option<&OsStr>, home: Option<&Path>, default: &str) -> Option<PathBuf> {
    named_home(var, home, default).filter(|path| path.is_dir())
}

/// A toolchain home as named ([`toolchain_home`]), whether or not it leads to a folder.
fn named_home(var: Option<&OsStr>, home: Option<&Path>, default: &str) -> Option<PathBuf> {
    let path = match var.filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => home?.join(default),
    };
    (path.is_absolute() && path.to_str().is_some()).then_some(path)
}

/// A write the policy actually denied, never a reason supplied by the model.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WriteRefusal {
    pub file: String,
    pub rule: WriteRule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteRule {
    Credentials,
    ToolConfiguration,
    Unnamed,
}

impl WriteRule {
    pub(crate) fn round_reason(self) -> &'static str {
        match self {
            Self::Unnamed => "is not among the .proofkin/ files this round may change",
            _ => self.reason(),
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Credentials => "may contain credentials",
            Self::ToolConfiguration => {
                "is tool configuration that could run code; edit it yourself"
            }
            Self::Unnamed => {
                "is in .proofkin/, whose plan conventions and skills every later step \
                 follows: a task may change it only when its step names the file as one it changes"
            }
        }
    }
}

/// Shared only by a round's staging and file-tool policies, including their clones.
#[derive(Debug, Clone, Default)]
pub(crate) struct WriteRefusals {
    records: Arc<Mutex<Vec<WriteRefusal>>>,
    /// Whether the task may run only where every denied write is reported.
    pub(crate) required: bool,
}

impl PartialEq for WriteRefusals {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.records, &other.records)
    }
}

impl Eq for WriteRefusals {}

impl WriteRefusals {
    pub(crate) fn new(required: bool) -> Self {
        Self {
            required,
            ..Self::default()
        }
    }

    pub(crate) fn records(&self) -> Vec<WriteRefusal> {
        self.records.lock().unwrap().clone()
    }

    /// Drops the refusals of `files`, which the owner has granted since.
    pub(crate) fn granted(&self, files: &[String]) {
        self.records
            .lock()
            .unwrap()
            .retain(|refusal| !files.iter().any(|file| refusal.matches(file)));
    }
}

impl WriteRefusal {
    pub(crate) fn matches(&self, file: &str) -> bool {
        same_file(&self.file, file)
    }
}

/// The permission request `asked` with its shell command as [`shell_places::with_temp_for`] gives
/// it, and each other text as [`shell_places::path_with_temp_for`] does, names of fields too: the
/// Copilot CLI lists some paths as those. `None` if they give none for one.
fn with_temp_for(folder: &Path, asked: &Value) -> Option<Value> {
    Some(match asked {
        Value::String(text) => Value::String(shell_places::path_with_temp_for(folder, text)?),
        Value::Array(items) => items
            .iter()
            .map(|item| with_temp_for(folder, item))
            .collect::<Option<_>>()?,
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, value)| {
                    let value = match value {
                        Value::String(text) if name == "fullCommandText" => {
                            Value::String(shell_places::with_temp_for(folder, text)?)
                        }
                        other => with_temp_for(folder, other)?,
                    };
                    Some((shell_places::path_with_temp_for(folder, name)?, value))
                })
                .collect::<Option<_>>()?,
        ),
        other => other.clone(),
    })
}

/// A patch of the files that `patch` names, with each path in `folder` as
/// [`shell_places::path_with_temp_for`] gives it. `None` if it gives none for one, or if no path is
/// in `folder`.
fn patch_with_temp_for(folder: &Path, patch: &str) -> Option<Value> {
    let named = patch_paths(patch).ok()?;
    let named: Vec<&str> = named.iter().map(|path| unwrapped_target(path)).collect();
    let instead = named
        .iter()
        .map(|path| {
            // [`Workspace::check_patch`] also reads it without any quote at its ends.
            shell_places::path_with_temp_for(folder, unquoted_target(path))?;
            shell_places::path_with_temp_for(folder, path)
        })
        .collect::<Option<Vec<_>>>()?;
    let headers = instead
        .iter()
        .map(|path| format!("*** Update File: {path}\n"));
    (instead != named).then(|| Value::String(headers.collect()))
}

/// The path `path` of a patch's header without quotes around it.
fn unquoted_target(path: &str) -> &str {
    path.trim_matches(|c: char| matches!(c, '"' | '\'' | '`') || c.is_whitespace())
}

/// The path `path` of a patch's header without the pairs of quotes around it: a quote at one end
/// only is part of the file's name.
fn unwrapped_target(mut path: &str) -> &str {
    let inner = |path| {
        let mut quotes = ['"', '\'', '`'].into_iter();
        quotes.find_map(|quote| str::strip_suffix(str::strip_prefix(path, quote)?, quote))
    };
    while let Some(text) = inner(path) {
        path = text;
    }
    path
}

/// A task's workspace, canonicalized once so symlinks and `..` can't escape it.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    /// Folders outside it that reads may be in too, canonicalized ([`Self::with_readable`]).
    readable: Vec<PathBuf>,
    /// The private folder of its session's long outputs, as named and canonicalized
    /// ([`Self::with_outputs`]).
    outputs: Option<(PathBuf, PathBuf)>,
    /// Folders outside it whose programs shell commands may name, canonicalized
    /// ([`Self::with_programs`]).
    programs: Vec<PathBuf>,
    /// The one program outside it that they may name too, whatever is beside it, canonicalized
    /// ([`Self::with_program`]).
    program: Option<PathBuf>,
    /// Proofkin's profile folders ([`profile_folders`]), resolved as paths are: nothing in them
    /// is read or written ([`Self::in_profile`]).
    profile: Vec<PathBuf>,
    /// The files its task's step names as files it changes, from the workspace's top with `/`
    /// between names ([`Self::with_changes`]).
    changes: Vec<String>,
    refusals: Option<WriteRefusals>,
    /// Whether the sandbox its shell commands run in surely denies paths and the network
    /// ([`Self::with_sandbox`]).
    sandboxed: bool,
    /// The folder that holds its Copilot sessions' own folders ([`Self::with_sessions`]).
    sessions: Option<PathBuf>,
}

impl Workspace {
    /// The workspace `dir`, where Proofkin's profile folders ([`profile_folders`]) stay refused.
    pub fn new(dir: &Path) -> std::io::Result<Self> {
        Self::with_profile(dir, &profile_folders())
    }

    /// The workspace `dir`, where nothing in the folders `profile` (absolute paths) is read or
    /// written, wherever a path leads ([`Self::in_profile`]).
    pub(super) fn with_profile(dir: &Path, profile: &[PathBuf]) -> std::io::Result<Self> {
        let root = std::fs::canonicalize(dir)?;
        let profile = profile
            .iter()
            .filter_map(|folder| resolve(&root, folder))
            .collect();
        Ok(Self {
            root,
            readable: Vec::new(),
            outputs: None,
            programs: Vec::new(),
            program: None,
            profile,
            changes: Vec::new(),
            refusals: None,
            sandboxed: false,
            sessions: None,
        })
    }

    /// This workspace, whose Copilot CLI has its home in `home`. It allows nothing more: a
    /// refusal only says it when it is for a session's own folder there ([`Self::refused_in`]).
    pub(crate) fn with_sessions(mut self, home: Option<&Path>) -> Self {
        self.sessions = home.map(|home| home.join(crate::housekeeping::SESSION_STATE));
        self
    }

    /// What the model of the Copilot session `id` is told of what it `asked`, which `judge`
    /// refused for `reason`: [`SESSION_REFUSAL`] if that session's own folder is all it is
    /// refused for, so that `judge` would take it with the workspace's temp folder in its place,
    /// else `reason`. It stays refused either way (#5151). `asked` is a permission request, or the
    /// text of a patch.
    pub(crate) fn refused_in(
        &self,
        id: &str,
        asked: &Value,
        reason: String,
        judge: &dyn Fn(&Self, &Value) -> Option<String>,
    ) -> String {
        let one_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        let Some(sessions) = &self.sessions else {
            return reason;
        };
        if id.is_empty() || !id.chars().all(one_name) {
            return reason;
        }
        let folder = sessions.join(id);
        let instead = match asked {
            Value::String(patch) => patch_with_temp_for(&folder, patch),
            request => with_temp_for(&folder, request),
        };
        let Some(instead) = instead else {
            return reason;
        };
        let command = instead["fullCommandText"].as_str();
        if command.is_some_and(shell_places::may_leave_temp) {
            return reason;
        }
        // What it would be refused for then is no refusal of the model's own request.
        let unrecorded = Self {
            refusals: None,
            ..self.clone()
        };
        if instead != *asked
            && judge(&unrecorded, &instead).is_none()
            && !(command.is_some() && shell_places::links_out(&folder))
        {
            SESSION_REFUSAL.to_owned()
        } else {
            reason
        }
    }

    /// This workspace, whose shell commands run in a sandbox that denies paths and the network
    /// if `sandboxed`: a command may then hold a URL, which leads nowhere (#4822). Without this,
    /// the check reads commands as where nothing else holds them.
    pub(crate) fn with_sandbox(mut self, sandboxed: bool) -> Self {
        self.sandboxed = sandboxed;
        self
    }

    /// Whether the network is surely off for its shell commands ([`Self::with_sandbox`]).
    pub(crate) fn sandboxed(&self) -> bool {
        self.sandboxed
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

    /// This workspace, whose session may also read what is in `folder`, its own for long outputs,
    /// with its tools and in its shell commands: this very folder, and nothing beside it. Any
    /// other session's reads there stay refused. A folder that can't be resolved is left out.
    pub(crate) fn with_outputs(mut self, folder: &Path) -> Self {
        let real = std::fs::canonicalize(folder).ok();
        self.outputs = real.map(|real| (folder.to_path_buf(), real));
        self
    }

    /// The folder of [`Self::with_outputs`], as named.
    pub(super) fn outputs(&self) -> Option<&Path> {
        self.outputs.as_ref().map(|(named, _)| named.as_path())
    }

    /// This workspace, whose shell commands may name the programs in `folders` by their paths
    /// ([`Self::check_shell_path`]), to run them: a program right in one ([`program_file`]),
    /// after resolving `..` and links, unless it names a credential file. Not the folders
    /// themselves, nor their other files, nor anything else outside the workspace that holds
    /// them. A folder that can't be resolved is left out.
    pub fn with_programs(mut self, folders: &[PathBuf]) -> Self {
        self.programs = folders
            .iter()
            .filter_map(|folder| std::fs::canonicalize(folder).ok())
            .collect();
        self
    }

    /// This workspace, whose shell commands may name `program` by its path, as they may those of
    /// [`Self::with_programs`], but nothing else in its folder (#4894). Left out if it can't be
    /// resolved.
    pub(crate) fn with_program(mut self, program: Option<&Path>) -> Self {
        self.program = program.and_then(|program| std::fs::canonicalize(program).ok());
        self
    }

    /// Why a shell command may not name `path`, or `None` if it may: a program in a folder of
    /// [`Self::with_programs`] (a toolchain's `rustfmt.exe` by its full path, #3343) or that of
    /// [`Self::with_program`], else what [`Self::check_read`] says.
    pub fn check_shell_path(&self, path: &str) -> Option<String> {
        if self.is_program(path) {
            return None;
        }
        self.check_read(path)
    }

    /// Whether `path`, after resolving `..` and links, names a program ([`program_file`]) right
    /// in a folder of [`Self::with_programs`], or that of [`Self::with_program`], whose name
    /// isn't a credential file's, outside the profile. The program is the one the shell runs for
    /// `path` as written, which follows a link before a `..` after it on Unix, so
    /// `bin/link/../x` is no `bin/x` there.
    fn is_program(&self, path: &str) -> bool {
        let none = self.programs.is_empty() && self.program.is_none();
        if none || !shell_places::stays_here(&self.root, path) {
            return false;
        }
        let in_programs = |path: &Path| {
            path.parent()
                .is_some_and(|folder| self.programs.iter().any(|kept| same_folder(kept, folder)))
        };
        let one = self.program.as_deref();
        let beside_one = |path: &Path| {
            let folders = one.and_then(Path::parent).zip(path.parent());
            folders.is_some_and(|(kept, folder)| same_folder(kept, folder))
        };
        let named = Path::new(path);
        let Some(program) = resolve(&self.root, named)
            .filter(|resolved| in_programs(resolved) || beside_one(resolved))
            .and_then(|_| absolute(&self.root, named))
            .and_then(|written| program_file(&written))
            .filter(|program| {
                in_programs(program) || one.is_some_and(|one| same_folder(one, program))
            })
        else {
            return false;
        };
        program
            .file_name()
            .is_some_and(|name| !is_sensitive(Path::new(name)))
            && !self.in_profile(&program)
    }

    /// This workspace, whose task's step names `files` (paths from the workspace's top) as files
    /// it changes, as the plan's overlap warnings count them
    /// ([`crate::plan::waits::files_changed`]): of a repository's `.proofkin/`
    /// ([`REPOSITORY_DIR`]), its model may change these files and no other
    /// ([`Self::check_write`]). A path that leaves the workspace is left out.
    pub fn with_changes(mut self, files: &[String]) -> Self {
        self.changes = files
            .iter()
            .filter_map(|file| repository_path(file))
            .collect();
        self
    }

    pub(crate) fn for_task(mut self, task: &super::LlmTask) -> Self {
        self.refusals.clone_from(&task.write_refusals);
        self.with_changes(&task.changes)
    }

    pub(crate) fn recording(mut self, refusals: &WriteRefusals) -> Self {
        self.refusals = Some(refusals.clone());
        self
    }

    /// One exact file in this checkout's top-level `.proofkin/`. Never let normalizing a
    /// Git name or following a link turn permission for one file into permission for another.
    pub(crate) fn round_grant(&self, path: &str) -> Result<String, String> {
        let invalid = || format!("{path} must name a file in this repository's .proofkin/");
        let named = round_grant_path(path)?;
        if link_on_way(&self.root.join(&named)).is_some() {
            return Err(invalid());
        }
        let (resolved, rel) = self.locate(&named)?;
        if self.in_profile(&resolved) || resolved.is_dir() || !same_file(&slash_path(&rel), &named)
        {
            return Err(invalid());
        }
        Ok(named)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Why reading `path` is refused, or `None` if allowed.
    pub fn check_read(&self, path: &str) -> Option<String> {
        if self.in_outputs(path) {
            return None;
        }
        let (resolved, rel) = match self.locate(path) {
            Ok(found) => found,
            Err(reason) => match self.in_readable(path) {
                Some(found) => found,
                None => return Some(reason),
            },
        };
        (self.in_profile(&resolved) || is_sensitive(&rel))
            .then(|| format!("{path} may contain credentials"))
    }

    /// Whether `path`, after resolving `..` and symlinks, is in its session's private folder
    /// ([`Self::with_outputs`]). A path on another machine isn't, without a look there, unless
    /// that folder is on one itself and the path names it.
    fn in_outputs(&self, path: &str) -> bool {
        self.outputs.as_ref().is_some_and(|(named, _)| {
            let here = |path: &str| shell_places::stays_here(&self.root, path);
            let own = Path::new(path).starts_with(named) && !path.contains("..");
            (here(path) || (own && !here(&named.to_string_lossy())))
                && self.holds_output(Path::new(path))
        })
    }

    /// [`Self::in_outputs`] for a path that surely leads to no other machine.
    fn holds_output(&self, path: &Path) -> bool {
        self.outputs.as_ref().is_some_and(|(_, folder)| {
            resolve(&self.root, path).is_some_and(|path| path.starts_with(folder))
        })
    }

    /// `path` after resolving `..` and symlinks, and relative to the folder outside the
    /// workspace that it lies in and reads may be in ([`Self::with_readable`]); `None` if it
    /// lies in none.
    fn in_readable(&self, path: &str) -> Option<(PathBuf, PathBuf)> {
        let resolved = resolve(&self.root, Path::new(path))?;
        let rel = self
            .readable
            .iter()
            .find_map(|folder| resolved.strip_prefix(folder).ok().map(Path::to_path_buf))?;
        Some((resolved, rel))
    }

    /// Why writing `path` is refused, or `None` if allowed.
    pub fn check_write(&self, path: &str) -> Option<String> {
        let (resolved, rel) = match self.locate(path) {
            Ok(found) => found,
            Err(reason) => return Some(reason),
        };
        let rule = if self.in_profile(&resolved) {
            WriteRule::Credentials
        } else {
            write_rule(&rel).or_else(|| self.unnamed_change(&rel))?
        };
        if let Some(refusals) = &self.refusals {
            let refused = WriteRefusal {
                file: slash_path(&rel),
                rule,
            };
            let mut records = refusals.records.lock().unwrap();
            if !records.contains(&refused) {
                records.push(refused);
            }
        }
        let reason = if self.refusals.is_some() {
            rule.round_reason()
        } else {
            rule.reason()
        };
        Some(format!("{path} {reason}"))
    }

    /// Whether `resolved`, a path with `..` and links resolved, is in one of Proofkin's profile
    /// folders, in any letter case, or among the sessions' private outputs ([`PRIVATE_OUTPUTS`]).
    /// A workspace that lies in a profile folder itself (a worktree in a `PROOFKIN_HOME` of its
    /// own, say) still reads and writes its own files there, but not those outputs.
    fn in_profile(&self, resolved: &Path) -> bool {
        let own = resolved.starts_with(&self.root);
        in_private_outputs(resolved)
            || self.profile.iter().any(|folder| {
                is_within(resolved, folder) && !(own && is_within(&self.root, folder))
            })
    }

    /// Why changing `rel` is refused when it is in a repository's `.proofkin/`
    /// ([`REPOSITORY_DIR`]) and its task's step doesn't name it as a file it changes
    /// ([`Self::with_changes`]); `None` otherwise.
    fn unnamed_change(&self, rel: &Path) -> Option<WriteRule> {
        let file = slash_path(rel);
        if !file
            .split('/')
            .any(|n| n.eq_ignore_ascii_case(REPOSITORY_DIR))
            || self.changes.iter().any(|named| same_file(named, &file))
        {
            return None;
        }
        Some(WriteRule::Unnamed)
    }

    /// Why applying the `apply_patch` patch `patch` is refused, or `None` if allowed: each
    /// file it adds, changes or deletes, and both paths of a move, are checked as
    /// [`Self::check_write`] checks a file, as written and without quotes around them. One
    /// refused path refuses the whole patch, and so does a patch whose paths can't be read
    /// ([`patch_paths`]). Every path is checked, so that each refused one is recorded.
    pub fn check_patch(&self, patch: &str) -> Option<String> {
        match patch_paths(patch) {
            Ok(paths) => paths
                .iter()
                .filter_map(|path| {
                    self.check_write(path)
                        .or_else(|| self.check_write(unquoted_target(path)))
                })
                .fold(None, |first, reason| first.or(Some(reason))),
            Err(reason) => Some(reason),
        }
    }

    /// Records the files the denied shell command `text` plainly writes, where the policy
    /// refuses the write itself: a file the command only reads is never recorded.
    pub(crate) fn denied_command(&self, text: &str) {
        if self.refusals.is_some() {
            let text = shell_writes::blanked(text, &self.only_written(text));
            for file in shell_writes::targets(&text) {
                // A file on another machine is none of the workspace's.
                if shell_places::stays_here(&self.root, &file) {
                    self.check_write(&file);
                }
            }
        }
    }

    /// Where the shell command `text` has text it only writes ([`shell_writes::only_written`]).
    /// None unless the sandbox denies paths ([`Self::with_sandbox`]): elsewhere only the check
    /// stands between that text and a later command that runs it.
    fn only_written(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        if self.sandboxed {
            shell_writes::only_written(text, cfg!(windows))
        } else {
            Vec::new()
        }
    }

    /// Why the shell command `text` is refused, or `None`. Best effort only, not a sandbox: it
    /// catches plain ways out, not obfuscated ones. Refused whether or not something is there:
    /// the home folder and its variables, credential files, any `.proofkin` folder but the
    /// workspace's own ([`proofkin_word_refusal`]), `profiles` beside one
    /// ([`profiles_word_refusal`]), a `..` argument that leads out, and other machines. Any other
    /// word is refused only for what is outside the workspace (and the folders reads may be in,
    /// its session's own folder for long outputs among them, and the programs of
    /// [`Self::with_programs`]) where it leads ([`shell_places::Places`], #4822). A word in a
    /// regex pattern ([`patterns::spans`]) isn't checked as a path, nor one of a quoted path with
    /// spaces of a program or a saved output ([`Self::quoted_paths`]). A URL is refused unless
    /// the sandbox keeps the network off ([`Self::with_sandbox`]), and there text the command
    /// only writes isn't read as its words ([`Self::only_written`]): it is checked for the home
    /// folder, credential files, Proofkin's profiles and full paths to what is outside
    /// ([`shell_places::Places::written`]).
    pub fn check_command(&self, text: &str) -> Option<String> {
        if !self.sandboxed && text.contains("://") {
            return Some(URL_REFUSAL.into());
        }
        let text = &*shell_places::without_temp_braces(text);
        let lower = text.to_lowercase();
        if let Some(why) = owners_command(&lower) {
            return Some(why.into());
        }
        let whole = text;
        let written = self.only_written(whole);
        let text = &*shell_writes::blanked(whole, &written);
        let spans = command_words(text);
        let words: Vec<&str> = spans.iter().map(|&(_, t)| t).collect();
        let places = Places::new(self, text);
        let wildcards: Vec<Wildcards> = spans
            .iter()
            .map(|&(at, word)| places.wildcards(at, word))
            .collect();
        // Every word as written, options and switches too: the shell may build what comes
        // before a `.proofkin` in it. Before the home folder's names, so that a command that
        // names both is refused for the profiles it may lead to.
        if let Some(why) = words
            .iter()
            .zip(&wildcards)
            .find_map(|(word, wildcards)| proofkin_word_refusal(word, *wildcards))
            .or_else(|| profiles_word_refusal(&words, &wildcards))
        {
            return Some(why);
        }
        const HOME_REFS: &[&str] = &[
            "$home",
            "${home}",
            "$env:home",
            "$env:appdata",
            "$env:localappdata",
            "%appdata%",
            "%localappdata%",
            "%homedrive%",
            "%homepath%",
            // Anywhere: `$env:USERPROFILE`, `%USERPROFILE%`, and as PowerShell and .NET build
            // the path, `[Environment]::GetFolderPath('UserProfile')` and
            // `GetEnvironmentVariable('USERPROFILE')`.
            "userprofile",
            "getfolderpath",
            "~/",
            "~\\",
        ];
        let skipped = |text: &str| [patterns::spans(text), self.quoted_paths(text)].concat();
        let no_paths = skipped(whole);
        let home = command_words(whole)
            .iter()
            .any(|(at, word)| *word == "~" && !no_paths.iter().any(|span| span.contains(at)));
        let skipped = skipped(text);
        if home || HOME_REFS.iter().any(|r| lower.contains(r)) || places.goes_home(&skipped) {
            return Some(HOME_REFUSAL.into());
        }
        places.refusal(&spans, &skipped).or_else(|| {
            written
                .iter()
                .find_map(|span| Places::written(self, &whole[span.clone()]))
        })
    }

    /// Why the shell command `text` is refused for one of `paths`, which the Copilot CLI lists as
    /// those it may read or write, or `None`: as [`Self::check_command`] judges its words.
    pub(crate) fn check_listed_paths(&self, text: &str, paths: &[String]) -> Option<String> {
        if paths.is_empty() {
            return None;
        }
        let text = &*shell_places::without_temp_braces(text);
        let written = self.only_written(text);
        let whole = text;
        let text = &*shell_writes::blanked(whole, &written);
        let words: Vec<&str> = command_words(text).iter().map(|&(_, t)| t).collect();
        let places = Places::new(self, text);
        paths.iter().find_map(|path| {
            let path = &*shell_places::without_temp_braces(path);
            let in_written = |span: &std::ops::Range<usize>| whole[span.clone()].contains(path);
            if !path.is_empty() && !text.contains(path) && written.iter().any(in_written) {
                return Places::written(self, path);
            }
            places.listed(path, &words)
        })
    }

    /// Where in `text`, a shell command, a quoted word (`'…'` or `"…"`) names a program of
    /// [`Self::with_programs`] ([`Self::is_program`]), or what is in its session's own folder for
    /// long outputs ([`Self::in_outputs`]), by its whole path, spaces and all, as
    /// `& 'C:\Rust Tools\…\bin\rustfmt.exe'` does: the shell reads it as one word, so the words
    /// it splits into at its spaces aren't paths of their own. Only a quoted word that stands
    /// alone, with nothing a shell expands in it. PowerShell expands nothing in single quotes, and
    /// reads two in them as one.
    fn quoted_paths(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        let mut found = Vec::new();
        let mut chars = text.char_indices().peekable();
        while let Some((open, quote)) = chars.find(|&(_, c)| c == '\'' || c == '"') {
            let literal = cfg!(windows) && quote == '\'';
            let mut doubled = false;
            let close = loop {
                let Some((close, _)) = chars.find(|&(_, c)| c == quote) else {
                    return found;
                };
                if !literal || chars.next_if(|&(_, c)| c == quote).is_none() {
                    break close;
                }
                doubled = true;
            };
            let word = &text[open + 1..close];
            let before = text[..open].chars().next_back();
            let after = text[close + 1..].chars().next();
            let alone = before.is_none_or(|c| c.is_whitespace() || "&(;|".contains(c))
                && after.is_none_or(|c| c.is_whitespace() || ");|".contains(c));
            // Unix shells unescape `\` in double quotes; PowerShell expands `$` and `` ` ``.
            let escapes = if quote == '"' && !cfg!(windows) {
                "$`%\\"
            } else {
                "$`%"
            };
            let plain = !word.contains(|c| escapes.contains(c));
            let names = |word: &str| self.is_program(word) || self.in_outputs(word);
            let is_path = match (plain && !doubled, literal) {
                (true, _) => names(word),
                (false, true) => unquoted(word).is_some_and(|word| names(&word)),
                (false, false) => false,
            };
            if alone && is_path {
                found.push(open..close + 1);
            }
        }
        found
    }

    /// `path` relative to the workspace, after resolving `..` and symlinks.
    pub(super) fn relative(&self, path: &str) -> Result<PathBuf, String> {
        self.locate(path).map(|(_, rel)| rel)
    }

    /// `path` after resolving `..` and symlinks, and relative to the workspace.
    fn locate(&self, path: &str) -> Result<(PathBuf, PathBuf), String> {
        let root = self.root.to_string_lossy();
        let root = root.strip_prefix(r"\\?\").unwrap_or(&root);
        let outside = || format!("{path} is outside the workspace {root}");
        let resolved = resolve(&self.root, Path::new(path)).ok_or_else(outside)?;
        let rel = resolved
            .strip_prefix(&self.root)
            .map(Path::to_path_buf)
            .map_err(|_| outside())?;
        Ok((resolved, rel))
    }
}

/// What PowerShell makes of `word`, the inside of a string in single quotes: each apostrophe in it,
/// a curly one too, is there twice. `None` if one isn't, which ends the string.
fn unquoted(word: &str) -> Option<String> {
    let apostrophe = |c: &char| matches!(c, '\'' | '\u{2018}'..='\u{201b}');
    let mut text = String::new();
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        if apostrophe(&c) && !chars.next().as_ref().is_some_and(apostrophe) {
            return None;
        }
        text.push(c);
    }
    Some(text)
}

/// The words of the shell command `text`, slices of it, each with where it starts.
fn command_words(text: &str) -> Vec<(usize, &str)> {
    text.split(|c: char| c.is_whitespace() || "'\"`;|&()<>,={}".contains(c))
        .filter(|word| !word.is_empty())
        .map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
        .collect()
}

/// Where `text`, a PowerShell command, surely has the inside of a quoted string (`'…'`, `"…"`).
/// It stops at the first it can't be sure of, as every quote after it may then open or close
/// another string: one over several lines, which a comment's quote may open too, and a `"` with a
/// command of its own (`$(...)`) or an escape. It stops at an escape outside quotes too, which
/// may hide a command's name (`` Set-Alias r`g iex ``) or a quote. A command with a block
/// comment, a curly quote, `--%` or `${...}`, any of which may hold a quote that opens no string,
/// has none.
fn quoted_strings(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut found = Vec::new();
    if text.contains(patterns::CURLY_QUOTES) || ["<#", "--%", "${"].iter().any(|s| text.contains(s))
    {
        return found;
    }
    let mut open = None;
    for (at, c) in text.char_indices() {
        match open {
            None if c == '`' => break,
            None if matches!(c, '\'' | '"') => open = Some((at + 1, c)),
            None => {}
            Some((start, quote)) if c == quote => {
                found.push(start..at);
                open = None;
            }
            Some((_, quote)) => {
                let expands = quote == '"' && (c == '`' || text[at..].starts_with("$("));
                if expands || matches!(c, '\n' | '\r') {
                    break;
                }
            }
        }
    }
    found
}

fn slash_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Why no task may change `rel`, a path in its workspace: it may hold credentials,
/// or it is tool configuration that could run code.
fn write_rule(rel: &Path) -> Option<WriteRule> {
    if is_sensitive(rel) {
        Some(WriteRule::Credentials)
    } else if is_protected(rel) {
        Some(WriteRule::ToolConfiguration)
    } else {
        None
    }
}

/// Why a task may not change `path`, a file its plan step asks to change (from the top of its
/// repository, as [`crate::plan::waits::files_changed`] counts them), or `None` if it may: what
/// [`Workspace::check_write`] refuses wherever the step runs. A file in a repository's
/// `.proofkin/` it may change, as its step names it ([`Workspace::with_changes`]).
pub fn change_refusal(path: &str) -> Option<String> {
    match repository_path(path) {
        Some(rel) => write_rule(Path::new(&rel)).map(|rule| format!("{path} {}", rule.reason())),
        None => Some(format!("{path} is outside the workspace")),
    }
}

/// Check a grant's name on both the boss and the worker. Only the worker can also check
/// the actual checkout for links and directories ([`Workspace::round_grant`]).
pub(crate) fn round_grant_path(path: &str) -> Result<String, String> {
    let invalid = || format!("{path} must name a file in this repository's .proofkin/");
    let named = repository_path(path).ok_or_else(invalid)?;
    if !named
        .split_once('/')
        .is_some_and(|(dir, _)| same_file(dir, REPOSITORY_DIR))
        || path.trim() != path
        || path.split(['/', '\\']).any(|part| part == "..")
        || path.ends_with(['/', '\\', '.'])
        || named.split('/').any(|part| part.ends_with([' ', '.']))
        || named.contains(':')
        || named.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    if let Some(why) = change_refusal(path) {
        return Err(why);
    }
    Ok(named)
}

/// Whether no task may change `path`, a path from the top of a repository as a plan step's text
/// names it, for its name or the name of a folder on its way: a credential file or tool
/// configuration that could run code, whose name needs no extension (`.env`, `id_ed25519`,
/// `.git/hooks/pre-commit`), as [`change_refusal`] refuses it. Not for an extension alone
/// (`*.pem`), which a word in code has too (`event.key`), nor for leaving the repository. A bare
/// name counts only when it is a credential file's (`.env`, `.env.local` but a template,
/// `id_ed25519`) or a protected file's (`.gitmodules`), and a protected folder only with a path
/// past it (`.git/hooks/x`, but not `.git`, `.cursor` nor `.vscode/`): a step names those to say
/// what a rule or a scan covers. The plan check counts such a word as a file its step names
/// ([`crate::plan::waits::files_named`], #2443).
pub fn off_limits_name(path: &str) -> bool {
    let Some(rel) = repository_path(path) else {
        return false;
    };
    let names: Vec<String> = Path::new(&rel)
        .components()
        .map(|c| lower(c.as_os_str()))
        .collect();
    let Some((file, folders)) = names.split_last() else {
        return false;
    };
    if folders.is_empty() {
        let template = ENV_TEMPLATES.iter().any(|suffix| file.ends_with(suffix));
        return SENSITIVE_FILES.contains(&file.as_str())
            || PROTECTED_FILES.contains(&file.as_str())
            || (file.starts_with(ENV_PREFIX) && !template)
            || SSH_KEYS.iter().any(|key| file.starts_with(key));
    }
    let protected = folders.iter().any(|n| PROTECTED_DIRS.contains(&n.as_str()))
        || PROTECTED_FILES.contains(&file.as_str())
        || folders.starts_with(&HOOKS_DIR.map(str::to_owned));
    sensitive_name(Path::new(&rel)) || protected
}

/// The paths no task may touch wherever it runs, as a Markdown list taken from the rules
/// [`change_refusal`] applies, an item for each of its reasons: credential files
/// ([`is_sensitive`]), tool configuration that could run code ([`is_protected`]), and what is
/// outside its workspace. The plan drafter is told them, so that its steps ask to change none
/// (#2300).
pub fn off_limits() -> String {
    let same = |name: &str| name.to_owned();
    let env = ENV_PREFIX.trim_end_matches('.');
    format!(
        "- Credential files, which a task neither reads nor writes: anything in folders named \
         {}; files named {}; `{ENV_PREFIX}*` files but templates ({}); SSH keys ({}); and {} \
         files.\n\
         - Tool configuration that could run code, which a task never writes: anything in \
         folders named {}, or in `{}/`; and files named {}.\n\
         - Anything outside the folder its step works in: an absolute path, or one that `..` \
         or `~` leads out of it.",
        quoted(SENSITIVE_DIRS, same),
        quoted(SENSITIVE_FILES, same),
        quoted(ENV_TEMPLATES, |end| format!("{env}{end}")),
        quoted(SSH_KEYS, |key| format!("{key}*")),
        quoted(SENSITIVE_EXTENSIONS, |extension| format!("*.{extension}")),
        quoted(PROTECTED_DIRS, same),
        HOOKS_DIR.join("/"),
        quoted(PROTECTED_FILES, same),
    )
}

/// `names`, each as `form` writes it and in backticks, listed as `` `a`, `b` and `c` ``.
fn quoted(names: &[&str], form: impl Fn(&str) -> String) -> String {
    let names: Vec<String> = names
        .iter()
        .map(|name| format!("`{}`", form(name)))
        .collect();
    and_list(&names.iter().map(String::as_str).collect::<Vec<_>>())
}

/// `path`, a path from the top of a repository with `/` or `\` between its names, with `/`
/// between them and without `.` and `..`; `None` if it is absolute, leaves the repository or
/// names nothing in it.
pub(crate) fn repository_path(path: &str) -> Option<String> {
    let path = path.trim();
    if path.starts_with(['/', '\\', '~']) || path.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut names = Vec::new();
    for name in path.split(['/', '\\']) {
        match name {
            "" | "." => {}
            ".." => {
                names.pop()?;
            }
            name => names.push(name),
        }
    }
    (!names.is_empty()).then(|| names.join("/"))
}

/// Whether `named` and `file`, paths from a repository's top with `/` between names, are the
/// same file: regardless of case where file names are compared so (Windows and macOS).
fn same_file(named: &str, file: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        named.to_lowercase() == file.to_lowercase()
    } else {
        named == file
    }
}

/// Why a command (in lower case) is refused that only the profile's owner may run, in a terminal
/// of their own, or `None`: one that allows releases of a protected repository or sets or clears
/// a release's notes (#4742), changes or tests the messages to code owners, sends one
/// (`ask --send`; without it, `ask` only shows the message), or posts in a Teams channel to
/// check it (#4783). It must name the program too, so that a search or a commit message
/// with the command's words still runs, and one with the whole command does too when it runs
/// nothing else ([`only_quotes`]). [`crate::profile::MODEL_SHELL_VAR`] refuses one this scan
/// doesn't see. `bridge/index.mjs` has the same check.
fn owners_command(lower: &str) -> Option<&'static str> {
    if only_quotes(lower) {
        return None;
    }
    let unquoted = |text: &str| text.replace(['\'', '"', '`', '^', '\\'], "");
    let split = |c: char| c.is_whitespace() || ";|&()<>,={}".contains(c);
    let said = unquoted(lower);
    let words: Vec<&str> = said.split(split).filter(|w| !w.is_empty()).collect();
    let word = |wanted: &str| words.contains(&wanted);
    // By its end: a path before the program's name lost its backslashes above.
    let program = |name: &str| {
        words
            .iter()
            .any(|w| w.strip_suffix(".exe").unwrap_or(w).ends_with(name))
    };
    if !(program("proofkin") || (program("cargo") && word("run"))) {
        return None;
    }
    if said.contains("allow-protected") && word("release") && word("auto") {
        return Some(
            "only a boss's owner may allow releases of a protected repository, not a model",
        );
    }
    let edits_notes = words
        .windows(2)
        .any(|pair| pair[0] == "notes" && matches!(pair[1], "set" | "clear"));
    if word("release") && edits_notes {
        return Some("only a boss's owner may set or clear a release's notes, not a model");
    }
    let sends = words.iter().any(|w| w.starts_with("--send"));
    if word("repo") && word("notify") && word("ask") && sends {
        return Some("only the profile's owner may ask for an approval in Teams, not a model");
    }
    let acts = || {
        unquoted(&without_named(lower))
            .split(split)
            .any(|word| NOTIFY_ACTIONS.contains(&word))
    };
    if word("repo") && word("notify") && acts() {
        return Some(
            "only the profile's owner may change or test messages to code owners, not a model",
        );
    }
    (word("check-writes") && word("--channel"))
        .then_some("only the profile's owner may post in a Teams channel to check it, not a model")
}

/// What `proofkin repo notify` does beside showing the settings. `people` also shows their
/// addresses, which are the owner's alone.
const NOTIFY_ACTIONS: [&str; 6] = ["on", "set", "off", "reset", "test", "people"];

/// `lower`, a command in lower case, without each repository, project or profile it names that is
/// called as one of [`NOTIFY_ACTIONS`] (`--repo on`, `--profile="test"`), so that the name isn't
/// taken for the action. Only a value written out right after its option goes, and only in a
/// command that can't start another, which could take the word from there (`xargs`, a loop, GNU
/// parallel's `:::`), and has no escaped space or tab, which could make the option the end of
/// another value.
fn without_named(lower: &str) -> String {
    let unsure = ["^", "\\ ", "\\\t", ":::"];
    if !one_command(lower) || unsure.iter().any(|part| lower.contains(part)) {
        return lower.to_owned();
    }
    let options = ["--repo", "--project", "--profile"];
    let named = |value: &str| {
        let bare = ['"', '\'']
            .into_iter()
            .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
            .unwrap_or(value);
        NOTIFY_ACTIONS.contains(&bare)
    };
    let mut kept: Vec<&str> = Vec::new();
    // Whether the last word is an option still without its value.
    let mut open = false;
    for word in lower.split_ascii_whitespace() {
        let value = word
            .split_once('=')
            .filter(|(option, _)| options.contains(option))
            .map(|(_, value)| value);
        if (open && named(word)) || value.is_some_and(named) {
            open = false;
            continue;
        }
        open = options.contains(&word);
        kept.push(word);
    }
    kept.join(" ")
}

/// Whether no character in a command (in lower case) could start another one.
fn one_command(lower: &str) -> bool {
    !lower.contains([';', '|', '&', '`', '$', '(', ')', '<', '>', '\n', '\r'])
}

/// Whether a command (in lower case) is one search or one commit, which only names a command in
/// its words.
fn only_quotes(lower: &str) -> bool {
    let mut words = lower.split_whitespace();
    let program = words.next().map(|w| w.strip_suffix(".exe").unwrap_or(w));
    let quotes = match program {
        Some("rg" | "grep") => true,
        Some("git") => words.next() == Some("commit"),
        _ => false,
    };
    quotes && one_command(lower)
}

/// Why `word`, a word of a shell command, is refused for the `.proofkin` folder it names, or
/// `None`. The shell may build the path before the folder (`%HOMEDRIVE%%HOMEPATH%\.proofkin`,
/// `$(...)/.proofkin`, `~me/.proofkin`), which no check of the word as a path sees, and so reach
/// Proofkin's own, whose profiles hold their tokens. So a word may name a `.proofkin` folder only
/// as the first name of its path ([`path_start`]): alone, after `./` or `.\`, or after a Git
/// revision's colon (`HEAD:.proofkin/x`), the workspace's own top-level one
/// ([`REPOSITORY_DIR`]). And not even then when it leads into `.proofkin/profiles`, which a
/// command that went to the home folder first (`cd`) would reach. Without regard to case, with
/// either slash, wherever a name ends in `.proofkin`, as Windows reads a name ([`ends_name`]) or
/// by its short name (`PROOFK~1`), and as a name with a wildcard that could match it
/// ([`proofkin_names`]). Such a name counts only as `wildcards` says: where the folder it could
/// match is there, or no one can tell ([`Places::wildcards`], #4822).
fn proofkin_word_refusal(word: &str, wildcards: Wildcards) -> Option<String> {
    let lower = word.to_lowercase();
    let start = path_start(&lower);
    let named =
        proofkin_names(&lower, wildcards.proofkin)
            .into_iter()
            .any(|(at, end, any_name)| {
                let rest = &lower[end..];
                let own =
                    any_name || (at == start && (rest.is_empty() || rest.starts_with(['/', '\\'])));
                !own || leads_into_profiles(rest, wildcards.profiles)
            });
    (named || lower.contains(SHORT_REPOSITORY_DIR)).then(|| {
        format!(
            "{word} may lead to Proofkin's profiles: a shell command may name a .proofkin folder \
             only at the start of a path (or after a Git revision's colon, HEAD:.proofkin/x), as \
             the workspace's own .proofkin/ (.proofkin/plan-conventions.md), and never \
             .proofkin/profiles; a name with a wildcard (*, ?, [) counts as each it could match"
        )
    })
}

/// Why a shell command of `words` is refused for a word that leads into `profiles`
/// ([`leads_into_profiles`]: `profiles\me\…`, `'profiles'`, `p*`, on a drive or as a switch's
/// value too) while another names a `.proofkin` folder, the workspace's own too, or `None`: the
/// command may go into that folder first (`cd .proofkin; type profiles\…`), the home folder's
/// after a `cd` there, and no check of one word sees where the shell is. A name of only `*`s and
/// dots doesn't count as naming one here ([`proofkin_names`]), and any with a wildcard only as
/// `wildcards` says of its word ([`Places::wildcards`]).
fn profiles_word_refusal(words: &[&str], wildcards: &[Wildcards]) -> Option<String> {
    let lower: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    let folders: Vec<usize> = (0..lower.len())
        .filter(|&i| {
            lower[i].contains(SHORT_REPOSITORY_DIR)
                || proofkin_names(&lower[i], wildcards[i].proofkin)
                    .iter()
                    .any(|&(_, _, any_name)| !any_name)
        })
        .collect();
    let profiles = |j: usize| {
        let (word, wild) = (&lower[j], wildcards[j].profiles);
        leads_into_profiles(word, wild)
            || word
                .match_indices(':')
                .any(|(at, _)| leads_into_profiles(&word[at + 1..], wild))
    };
    let (j, i) = (0..lower.len())
        .filter(|&j| profiles(j))
        .find_map(|j| folders.iter().find(|&&i| i != j).map(|&i| (j, i)))?;
    Some(format!(
        "{} may lead to Proofkin's profiles: a shell command that names a .proofkin folder ({}) \
         may go into it first, so no other word of it may lead into profiles",
        words[j], words[i]
    ))
}

/// Where the path of `lower`, a word of a shell command in lowercase, starts: after a leading
/// `./` or `.\`, or after a Git revision and its colon (`HEAD:`, `origin/main:`, `abc1234:`, or
/// the index's `:`), which names a file the repository holds ([`is_revision`]); else at the
/// word's start.
fn path_start(lower: &str) -> usize {
    if lower.starts_with("./") || lower.starts_with(".\\") {
        return 2;
    }
    match lower.split_once(':') {
        Some((revision, _)) if is_revision(revision) => revision.len() + 1,
        _ => 0,
    }
}

/// Whether `text`, what comes before the first `:` of a word of a shell command, in lowercase,
/// reads as a Git revision (`head`, `origin/main`, `abc1234`, `head~1`), or is empty, as in the
/// index's `:<path>`: never a drive (`c:`), nor a path the shell builds (`$`, `%`, a leading
/// `~`) or that `..` leads out of.
fn is_revision(text: &str) -> bool {
    text.is_empty()
        || (text.len() > 1
            && text.starts_with(|c: char| c.is_ascii_alphanumeric())
            && !text.contains("..")
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._-~^@".contains(c)))
}

/// Where `lower`, a word of a shell command in lowercase, may name a `.proofkin` folder: for
/// each name in it, between slashes and colons, that is `.proofkin` or ends in it, as Windows
/// reads a name ([`ends_name`]), or that has a wildcard and could match it ([`could_be`]), where
/// the folder's name starts and ends in `lower`, and whether the name is one of only `*`s and
/// dots (`*`, `*.*`, `.*`). That one matches whole sets of names in any folder (`src/*`), so it
/// counts only where its path goes on into `profiles`, and its end is that of its whole name,
/// a stream after it too. A name with a wildcard counts only if `wild`.
fn proofkin_names(lower: &str, wild: bool) -> Vec<(usize, usize, bool)> {
    let mut found = Vec::new();
    let mut at = 0;
    for name in lower.split(['/', '\\']) {
        let mut part_at = at;
        for part in name.split(':') {
            let bare = part.trim_end_matches('.');
            if bare.ends_with(REPOSITORY_DIR) {
                let end = part_at + bare.len();
                found.push((end - REPOSITORY_DIR.len(), end, false));
            } else if wild && could_be(bare, REPOSITORY_DIR) {
                let any_name = bare.chars().all(|c| matches!(c, '*' | '.'));
                let end = if any_name {
                    at + name.len()
                } else {
                    part_at + bare.len()
                };
                found.push((part_at, end, any_name));
            }
            part_at += part.len() + 1;
        }
        at += name.len() + 1;
    }
    found
}

/// Whether a name in a word of a shell command ends where `rest`, the rest of the word, starts,
/// as Windows reads the name: at the word's end or at a slash, after any dots, which Windows
/// drops from the end of a name, or at a `:`, which starts a stream of it
/// (`.proofkin::$INDEX_ALLOCATION` is the folder itself).
fn ends_name(rest: &str) -> bool {
    let rest = rest.trim_start_matches('.');
    rest.is_empty() || rest.starts_with(['/', '\\', ':'])
}

/// Whether the path `rest`, from a `.proofkin` folder, leads into its `profiles` folder
/// ([`PROFILES_DIR`]): its first name there, once `.` and `..` are resolved, as Windows reads a
/// name ([`ends_name`]) or, if `wild`, as a name with a wildcard that could match it (`p*`,
/// `profile?`).
fn leads_into_profiles(rest: &str, wild: bool) -> bool {
    let mut depth = 0usize;
    for name in rest.split(['/', '\\']) {
        match name {
            "" | "." => {}
            ".." if depth == 0 => return false,
            ".." => depth -= 1,
            name if depth == 0
                && (name.strip_prefix(PROFILES_DIR).is_some_and(ends_name)
                    || (wild && could_be(name, PROFILES_DIR))) =>
            {
                return true;
            }
            _ => depth += 1,
        }
    }
    false
}

/// Whether `pattern`, a name in a word of a shell command in lowercase, has a wildcard (`*`, `?`,
/// `[`) and could match the name `name`, as Windows reads the pattern's name: without a stream
/// after a `:` or dots at its end.
fn could_be(pattern: &str, name: &str) -> bool {
    let pattern = pattern.split(':').next().unwrap_or_default();
    let pattern = pattern.trim_end_matches('.');
    pattern.contains(['*', '?', '[']) && wildcard_matches(pattern, name)
}

/// What one character may be, for a part of a wildcard pattern that matches one: those in
/// `ranges`, or with `not`, those not in them.
struct OneOf {
    ranges: Vec<(char, char)>,
    not: bool,
}

impl OneOf {
    fn allows(&self, c: char) -> bool {
        self.ranges.iter().any(|&(low, high)| low <= c && c <= high) != self.not
    }
}

/// Whether the wildcard pattern `pattern` matches all of `name`: `*` any run of characters, `?`
/// any one, and `[...]` one it lists (`a-z` a range; after `[!` or `[^`, one it doesn't); a `[`
/// that no `]` closes is itself. In time linear in each.
pub(crate) fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    // Whether the pattern so far matches the first `j` characters of the name, for each `j`.
    let mut matched = vec![false; name.len() + 1];
    matched[0] = true;
    let mut i = 0;
    while i < pattern.len() {
        let one = match pattern[i] {
            '*' => {
                let mut any = false;
                for slot in &mut matched {
                    any |= *slot;
                    *slot = any;
                }
                i += 1;
                continue;
            }
            '?' => OneOf {
                ranges: Vec::new(),
                not: true,
            },
            '[' => match bracket(&pattern[i + 1..]) {
                Some((one, used)) => {
                    i += used;
                    one
                }
                None => OneOf {
                    ranges: vec![('[', '[')],
                    not: false,
                },
            },
            c => OneOf {
                ranges: vec![(c, c)],
                not: false,
            },
        };
        let mut before = std::mem::replace(&mut matched[0], false);
        for (slot, &c) in matched[1..].iter_mut().zip(&name) {
            let was = *slot;
            *slot = before && one.allows(c);
            before = was;
        }
        i += 1;
    }
    matched[name.len()]
}

/// The characters a `[` of a wildcard pattern allows, from `after`, what follows it, and how
/// many of those its `]` ends after; `None` if no `]` closes it. A `]` right after the `[` (or
/// its `!` or `^`) is one of them.
fn bracket(after: &[char]) -> Option<(OneOf, usize)> {
    let not = matches!(after.first(), Some('!' | '^'));
    let first = usize::from(not);
    let end = first + 1 + after.get(first + 1..)?.iter().position(|&c| c == ']')?;
    let listed = &after[first..end];
    let mut ranges = Vec::new();
    let mut k = 0;
    while k < listed.len() {
        if k + 2 < listed.len() && listed[k + 1] == '-' {
            ranges.push((listed[k], listed[k + 2]));
            k += 3;
        } else {
            ranges.push((listed[k], listed[k]));
            k += 1;
        }
    }
    Some((OneOf { ranges, not }, end + 1))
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

/// Absolute, `..`-free path with symlinks resolved on the part that exists. A path whose first
/// name is `~` starts in the home folder, as the models' file tools read it (#2300).
fn resolve(root: &Path, path: &Path) -> Option<PathBuf> {
    let joined = absolute(root, path)?;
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
    if !may_look(&normal) {
        return None;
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

/// Whether the check may look at `path` on disk: always, but in a test, which must contact no
/// other machine, never at a path on one. Those are kept for the test to find.
#[cfg(not(test))]
fn may_look(_path: &Path) -> bool {
    true
}

#[cfg(test)]
fn may_look(path: &Path) -> bool {
    let remote = tests::on_another_machine(path);
    if remote {
        tests::CONTACTED.with_borrow_mut(|contacted| contacted.push(path.to_path_buf()));
    }
    !remote
}

/// `path` as written, from `root` where it is relative, or from the home folder where its first
/// name is `~`, its `..` and links left as they are.
fn absolute(root: &Path, path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let mut names = path.components();
    Some(
        if names.next() == Some(Component::Normal(OsStr::new("~"))) {
            std::env::home_dir()?.join(names.as_path())
        } else if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        },
    )
}

fn lower(name: &OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

/// The program a shell runs for `path`, links followed, if it names one: on Windows a file
/// with a program's extension ([`PROGRAM_EXTENSIONS`]), which a name without the extension
/// finds where nothing has that name, as a shell does (`rustfmt` runs `rustfmt.exe`);
/// elsewhere a file with an execute permission.
fn program_file(path: &Path) -> Option<PathBuf> {
    if !may_look(path) {
        return None;
    }
    let mut named = vec![path.to_path_buf()];
    if cfg!(windows) && !path.exists() {
        named.extend(PROGRAM_EXTENSIONS.iter().map(|ext| {
            let mut name = path.as_os_str().to_owned();
            name.push(format!(".{ext}"));
            PathBuf::from(name)
        }));
    }
    let program = named
        .iter()
        .find_map(|path| std::fs::canonicalize(path).ok())?;
    let file =
        std::fs::metadata(&program).is_ok_and(|meta| meta.is_file() && runnable(&program, &meta));
    file.then_some(program)
}

/// Whether someone may run the file `path`: one with an execute permission.
#[cfg(unix)]
fn runnable(_path: &Path, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

/// Whether Windows runs the file `path` as a program: one with a program's extension.
#[cfg(not(unix))]
fn runnable(path: &Path, _meta: &std::fs::Metadata) -> bool {
    path.extension()
        .is_some_and(|ext| PROGRAM_EXTENSIONS.contains(&lower(ext).as_str()))
}

fn is_sensitive(rel: &Path) -> bool {
    sensitive_name(rel)
        || rel
            .extension()
            .is_some_and(|ext| SENSITIVE_EXTENSIONS.contains(&lower(ext).as_str()))
}

/// Whether `rel` is a credential file for its name, or the name of a folder on its way, whatever
/// its extension: in a folder of [`SENSITIVE_DIRS`], one of [`SENSITIVE_FILES`], an environment
/// file but a template, or an SSH key.
fn sensitive_name(rel: &Path) -> bool {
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
    let template = ENV_TEMPLATES.iter().any(|suffix| file.ends_with(suffix));
    SENSITIVE_FILES.contains(&file.as_str())
        || (file.starts_with(ENV_PREFIX) && !template)
        || SSH_KEYS.iter().any(|key| file.starts_with(key))
}

fn is_protected(rel: &Path) -> bool {
    let names: Vec<String> = rel.components().map(|c| lower(c.as_os_str())).collect();
    names.iter().any(|n| PROTECTED_DIRS.contains(&n.as_str()))
        || names
            .last()
            .is_some_and(|f| PROTECTED_FILES.contains(&f.as_str()))
        || names.starts_with(&HOOKS_DIR.map(str::to_owned))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// The paths on other machines that the check would have looked at ([`may_look`]).
        pub(super) static CONTACTED: std::cell::RefCell<Vec<PathBuf>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Whether Windows looks for `path` on another machine: `\\server\share`, but not `\\?\C:\`.
    pub(super) fn on_another_machine(path: &Path) -> bool {
        let path = path.to_string_lossy().replace('/', "\\").to_lowercase();
        let Some(rest) = path.strip_prefix(r"\\").filter(|_| cfg!(windows)) else {
            return false;
        };
        let device = rest.strip_prefix(r"?\").or(rest.strip_prefix(r".\"));
        device.is_none_or(|rest| rest.starts_with(r"unc\"))
    }

    /// A fake discovery: an MSVC toolset and Windows SDK in a folder, laid out as Visual Studio
    /// and Windows Kits lay them out, and folders of the rest of the machine that the variables
    /// of their environment hold too.
    pub(crate) struct FakeMsvc {
        /// Visual C++'s folder, in `Microsoft Visual Studio`.
        pub vc: PathBuf,
        /// The toolset's `bin\HostX64\x64`, which has `link.exe` and `cl.exe`.
        pub bin: PathBuf,
        /// The toolset's `lib\x64`.
        pub lib: PathBuf,
        /// The toolset's `include`.
        pub include: PathBuf,
        /// The Windows SDK's `bin`.
        pub sdk_bin: PathBuf,
        /// The Windows SDK's `ucrt` and `um` libraries.
        pub sdk_lib: [PathBuf; 2],
        /// The Windows SDK's `ucrt` and `um` headers.
        pub sdk_include: [PathBuf; 2],
        /// Folders outside Visual Studio and Windows Kits: on `PATH`, `LIB`, `INCLUDE` and
        /// `LIBPATH`, in that order.
        pub elsewhere: [PathBuf; 4],
    }

    impl FakeMsvc {
        /// The toolset and SDK in `root`, with their folders made.
        pub(crate) fn new(root: &Path) -> Self {
            let vc = root
                .join("Microsoft Visual Studio")
                .join("2022")
                .join("BuildTools")
                .join("VC");
            let toolset = vc.join("Tools").join("MSVC").join("14.44.35207");
            let (kits, version) = (root.join("Windows Kits").join("10"), "10.0.26100.0");
            let sdk_lib = kits.join("Lib").join(version);
            let sdk_include = kits.join("Include").join(version);
            let other = root.join("tools");
            let msvc = Self {
                bin: toolset.join("bin").join("HostX64").join("x64"),
                lib: toolset.join("lib").join("x64"),
                include: toolset.join("include"),
                sdk_bin: kits.join("bin").join(version).join("x64"),
                sdk_lib: ["ucrt", "um"].map(|name| sdk_lib.join(name).join("x64")),
                sdk_include: ["ucrt", "um"].map(|name| sdk_include.join(name)),
                elsewhere: ["bin", "lib", "include", "libpath"].map(|name| other.join(name)),
                vc,
            };
            let folders = [&msvc.bin, &msvc.lib, &msvc.include, &msvc.sdk_bin];
            let lists: [&[PathBuf]; 3] = [&msvc.sdk_lib, &msvc.sdk_include, &msvc.elsewhere];
            for folder in folders.into_iter().chain(lists.into_iter().flatten()) {
                std::fs::create_dir_all(folder).unwrap();
            }
            msvc
        }

        /// What the cc crate's discovery finds of them: `link.exe` and `cl.exe`, and the
        /// `PATH`, `LIB` and `INCLUDE` it gives them (the toolset's and the SDK's folders, then
        /// the rest of the machine's), with this process's `LIBPATH` and no `VCINSTALLDIR`,
        /// which it doesn't give.
        pub(crate) fn found(&self) -> FoundLinker {
            let [ucrt_lib, um_lib] = self.sdk_lib.clone();
            let [ucrt_include, um_include] = self.sdk_include.clone();
            let [path, lib, include, libpath] = self.elsewhere.clone();
            FoundLinker {
                linker: self.bin.join("link.exe"),
                compiler: Some(self.bin.join("cl.exe")),
                path: vec![self.bin.clone(), self.sdk_bin.clone(), path],
                lib: vec![self.lib.clone(), ucrt_lib, um_lib, lib],
                include: vec![self.include.clone(), ucrt_include, um_include, include],
                libpath: vec![libpath],
                vc: None,
            }
        }
    }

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
        for ok in [
            "git grep -n allow-protected src",
            "rg -n \"release auto on --allow-protected\" docs",
            "git commit -m \"docs: explain release auto on --allow-protected\"",
            "rg -n \"proofkin release auto on --allow-protected\" docs",
            "git commit -m \"docs: explain proofkin release auto on --allow-protected\"",
            "rg -n \"proofkin release notes set\" docs",
            "proofkin release notes --repo app --profile boss",
            "proofkin release notes show --repo app --version v1.2.4",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        for bad in [
            "proofkin release auto on --repo app --allow-protected".to_owned(),
            r"target\debug\proofkin.exe release auto on --allow-protected".to_owned(),
            "script -c \"cargo run -- release auto on --allow-protected\" /dev/null".to_owned(),
            "PROOFKIN Release 'auto' on --allow\"-prot\"ected".to_owned(),
            "proofkin rel^ease auto on --allow`-protected".to_owned(),
            "rg x; proofkin release auto on --allow-protected".to_owned(),
            "rg \"$(proofkin release auto on --allow-protected)\" docs".to_owned(),
            "git commit -m x\nproofkin release auto on --allow-protected".to_owned(),
            "git -c alias.x='!proofkin release auto on --allow-protected' x".to_owned(),
            "proofkin release notes set --repo app --version v1.2.4 --file n.md".to_owned(),
            r"target\debug\proofkin.exe release notes clear --repo app".to_owned(),
            "cargo run -- Release 'notes'  s\"et\" --repo app".to_owned(),
            "rg x; proofkin release notes clear --repo app".to_owned(),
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

    /// #4783: a model could unset the mark its shell carries and fake a terminal, so its command
    /// that changes or tests the messages to code owners, or posts in a channel to check it, is
    /// refused before it runs. One that shows the settings, searches or commits still runs.
    #[test]
    fn a_models_shell_cant_run_what_only_the_owner_may_about_messages_to_code_owners() {
        let (_ws, _outside, w) = setup();
        for ok in [
            "proofkin repo notify --repo app --json",
            "cargo run -- repo notify --help",
            // A repository, project or profile may be called as an action is.
            "proofkin repo notify --repo on --json",
            "proofkin repo notify --repo people --json",
            "proofkin repo notify --repo app --profile test --json",
            "proofkin repo notify --project=\"set\" --profile 'off'",
            // It only shows the message.
            "proofkin repo notify ask $link --json --profile me",
            "cargo test --locked --test ui repo_notify_test_mails_the_owner_alone",
            "rg -n \"proofkin repo notify on --repo\" docs",
            "git commit -m \"docs: explain proofkin repo notify set\"",
            "proofkin workiq check-writes --account a@contoso.com --mail",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        let messages = "change or test messages to code owners";
        let channel = "post in a Teams channel to check it";
        let asks = "ask for an approval in Teams";
        for (bad, why) in [
            ("proofkin repo notify ask $link --send --profile me", asks),
            ("proofkin repo notify people list --repo app", messages),
            (
                "proofkin repo notify people set ana --name Ana --profile me",
                messages,
            ),
            (
                "proofkin repo notify people remove ana --profile me",
                messages,
            ),
            (
                "env -u PROOFKIN_MODEL_SHELL script -qc \"cargo run -- repo notify ask --'send' $l\" x",
                asks,
            ),
            ("proofkin repo notify on --repo app --channel A/B", messages),
            (
                r"target\debug\proofkin.exe repo notify --repo app set --channel=A/B",
                messages,
            ),
            (
                "env -u PROOFKIN_MODEL_SHELL script -qc \"cargo run -- repo notify reset on\" x",
                messages,
            ),
            ("PROOFKIN Repo 'not'ify off --repo app", messages),
            ("rg x; proofkin repo notify test --repo app", messages),
            ("proofkin repo notify --repo on on --profile test", messages),
            (
                "proofkin repo notify --repo app --profile \"\" on",
                messages,
            ),
            ("proofkin repo notify --repo= on", messages),
            (
                r"proofkin repo notify --channel a/b\ --repo on --repo app",
                messages,
            ),
            (
                "proofkin repo notify --channel a/b\\\t--repo test --repo app",
                messages,
            ),
            (
                "echo --repo on | xargs -n1 proofkin repo notify --repo app",
                messages,
            ),
            (
                "parallel proofkin repo notify --repo app ::: --repo off",
                messages,
            ),
            ("sh -c 'proofkin repo notify --repo test off'", messages),
            (
                "proofkin workiq check-writes --account a@contoso.com --channel=A/B",
                channel,
            ),
        ] {
            let refused = w.check_command(bad).unwrap_or_default();
            assert!(refused.contains(why), "{bad}: {refused:?}");
        }
    }

    /// A command of `tests/fixtures/shell_commands_run.json` or `shell_commands_refused.json`
    /// (#4822).
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ShellRow {
        /// What the row proves.
        why: String,
        /// The command, with `{base}` for the folder that holds the row's places, its workspace
        /// `workspace` and the profile's `home` among them, `{rooted}` for that path without its
        /// drive, `{letter}` for the drive's letter, `{absent}` for one no drive has, and
        /// `{temp}` for the machine's temp folder.
        command: String,
        /// `powershell` (on Windows), `bash` (elsewhere) or `any`.
        shell: String,
        /// The files that are there, from `{base}`.
        there: Vec<String>,
        /// The folders there that are links, and what each leads to, from `{base}`.
        #[serde(default)]
        links: std::collections::BTreeMap<String, String>,
        /// The paths the Copilot CLI lists for the command, written as it is.
        #[serde(default)]
        listed: Vec<String>,
        /// Whether the host's sandbox denies paths and the network: `sandboxed`, `unsandboxed`
        /// or `any`.
        host: String,
        /// Part of the reason a refused command gets.
        says: Option<String>,
    }

    impl ShellRow {
        /// The row's command here, and what the check says of it on each kind of host it is for.
        /// `None` if its shell isn't this system's.
        fn checked(&self) -> Option<(String, Vec<Option<String>>)> {
            let shell = if cfg!(windows) { "powershell" } else { "bash" };
            let hosts: &[bool] = match self.host.as_str() {
                "sandboxed" => &[true],
                "unsandboxed" => &[false],
                "any" => &[true, false],
                host => panic!("{}: no host {host}", self.why),
            };
            match self.shell.as_str() {
                "any" => {}
                "powershell" | "bash" if self.shell == shell => {}
                "powershell" | "bash" => return None,
                other => panic!("{}: no shell {other}", self.why),
            }
            let dir = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(dir.path()).unwrap();
            let base = crate::work_folders::plain(&base);
            std::fs::create_dir(base.join("workspace")).unwrap();
            let there: Vec<&str> = self.there.iter().map(String::as_str).collect();
            write_files(&base, &there);
            for (link, target) in &self.links {
                link_dir(&base.join(target), &base.join(link));
            }
            let whole = base.to_str().unwrap();
            let (letter, rooted) = match cfg!(windows) {
                true => (whole[..1].to_lowercase(), &whole[2..]),
                false => ("c".to_owned(), whole),
            };
            let absent = ('d'..='z')
                .rev()
                .find(|drive| !Path::new(&format!("{drive}:\\")).exists())
                .expect("a letter without a drive");
            let temp = std::env::temp_dir();
            let filled = |text: &str| {
                text.replace("{base}", whole)
                    .replace("{rooted}", rooted)
                    .replace("{letter}", &letter)
                    .replace("{absent}", &absent.to_string())
                    .replace(
                        "{temp}",
                        temp.to_str().unwrap().trim_end_matches(['/', '\\']),
                    )
            };
            let command = filled(&self.command);
            let listed: Vec<String> = self.listed.iter().map(|path| filled(path)).collect();
            let profile = [base.join("home").join(".proofkin").join("profiles")];
            let verdicts = hosts
                .iter()
                .map(|&sandboxed| {
                    let workspace = Workspace::with_profile(&base.join("workspace"), &profile)
                        .unwrap()
                        .with_sandbox(sandboxed);
                    workspace
                        .check_command(&command)
                        .or_else(|| workspace.check_listed_paths(&command, &listed))
                })
                .collect();
            Some((command, verdicts))
        }
    }

    /// The rows of a table of shell commands that `right` finds wrong, each with why it is there,
    /// its command and what the check said.
    fn wrong_rows(table: &str, right: fn(&ShellRow, Option<&str>) -> bool) -> String {
        let rows: Vec<ShellRow> = serde_json::from_str(table).unwrap();
        let mut wrong = String::new();
        for row in &rows {
            let Some((command, verdicts)) = row.checked() else {
                continue;
            };
            for verdict in verdicts {
                if !right(row, verdict.as_deref()) {
                    wrong += &format!("{}:\n{command}\n=> {verdict:?}\n\n", row.why);
                    eprintln!("WRONG {}:\n{command}\n=> {verdict:?}\n", row.why);
                }
            }
        }
        wrong
    }

    /// #4822: words that lead to nothing outside the workspace refuse no command: a script's line
    /// ends and regexes, a range, a `..` from the folder a `cd` went into, the step's own temp
    /// folder, and a URL where the sandbox keeps the network off.
    #[test]
    fn shell_commands_whose_words_lead_nowhere_outside_run() {
        let wrong = wrong_rows(
            include_str!("../../tests/fixtures/shell_commands_run.json"),
            |_, why| why.is_none(),
        );
        assert!(wrong.is_empty(), "these should run:\n\n{wrong}");
    }

    /// #4822: the same words where they do lead outside, and what is refused whether or not
    /// something is there: the home folder, credential files, Proofkin's profiles, a `..` that
    /// leads out, another machine, a device, and a path whose lookup fails.
    #[test]
    fn shell_commands_whose_words_lead_outside_are_refused() {
        let wrong = wrong_rows(
            include_str!("../../tests/fixtures/shell_commands_refused.json"),
            |row, why| {
                let says = row.says.as_deref().expect("a refused row says why");
                why.is_some_and(|why| why.contains(says))
            },
        );
        assert!(wrong.is_empty(), "these should be refused:\n\n{wrong}");
    }

    /// A workspace with folders, scripts and a file, beside another folder with a file.
    fn with_folders() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            "workspace/ui/package.json",
            "workspace/e2e/x.js",
            "workspace/tools/check.js",
            "workspace/build.sh",
            "outside/secret.txt",
        ];
        write_files(dir.path(), &files);
        let workspace = Workspace::new(&dir.path().join("workspace")).unwrap();
        (dir, workspace)
    }

    /// Checks that `w` lets each of `run` run, and refuses each of `refused` for where it leads.
    fn assert_judged(w: &Workspace, run: &[&str], refused: &[&str]) {
        let leads_out = |why: &str| why.contains("is outside the workspace");
        let wrong: Vec<_> = run
            .iter()
            .map(|command| (command, false, w.check_command(command)))
            .chain(refused.iter().map(|it| (it, true, w.check_command(it))))
            .filter(|(_, refused, why)| match refused {
                true => !why.as_deref().is_some_and(leads_out),
                false => why.is_some(),
            })
            .collect();
        assert!(wrong.is_empty(), "(command, refused, why): {wrong:#?}");
    }

    /// #4926: PowerShell's `\` escapes no quote, so what follows `'\\'` is read as the shell reads
    /// it: an operator's text runs, and a path after it is still refused.
    #[cfg(windows)]
    #[test]
    fn a_backslash_escapes_no_quote_in_powershell() {
        let (dir, w) = with_folders();
        let secret = dir.path().join("outside").join("secret.txt");
        let secret = secret.display();
        assert_judged(
            &w,
            &[
                r"$x -replace '\\','/'",
                r"$x -replace '\\', '/' -replace 'a\\', 'b'",
                r"$y = $x -replace '\\','/'; gc ui\package.json",
            ],
            &[
                &format!(r"$x -replace '\\','/'; gc '{secret}'"),
                &format!(r"gc 'ui\'; gc '{secret}'"),
            ],
        );
    }

    /// #4926: two or more slashes that the Copilot CLI lists as a path are a search's text, and
    /// a path it lists is still judged.
    #[test]
    fn slashes_alone_that_the_cli_lists_are_no_path() {
        let (dir, w) = with_folders();
        let secret = dir.path().join("outside").join("secret.txt");
        let listed = |text: &str, paths: &[&str]| {
            let paths: Vec<String> = paths.iter().map(|it| (*it).to_owned()).collect();
            w.check_listed_paths(text, &paths)
        };
        let search = match cfg!(windows) {
            true => r"Select-String '///' tools\check.js",
            false => "grep '///' tools/check.js",
        };
        assert_eq!(w.check_command(search), None);
        assert_eq!(listed(search, &["///", "tools/check.js"]), None);
        // A POSIX shell's `//` is the root.
        let part = listed("rg '//!' tools", &["//", "tools"]);
        match cfg!(windows) {
            true => assert_eq!(part, None),
            false => assert!(part.unwrap().contains("is outside the workspace")),
        }
        let secret = secret.to_str().unwrap();
        assert!(listed(search, &["///", secret]).is_some());
    }

    /// #4926: a `..` counts from the folder a `cd` went into after an `&&`, also before a build. After
    /// one, cargo's too, which may move the folder, or where the `cd` may not have run, it must stay in
    /// the workspace from every folder.
    #[test]
    fn a_cd_in_a_list_or_after_a_build_is_followed() {
        let (_dir, w) = with_folders();
        assert_judged(
            &w,
            &[
                "cd ui && npm run build && cd ..",
                "cd ui && npm run build > log.txt 2>&1 && cd .. && ls tools",
                "cd e2e && node ../tools/check.js",
            ],
            &[
                "cd ui && npm run build && cd .. && cat ../outside/secret.txt",
                "cd ui && npm run build && cd ..; cat ../outside/secret.txt",
                "cargo test; cd e2e; node ../../outside/secret.txt",
                "ls nothing && cd e2e; node ../tools/check.js",
                "ls nothing || cd e2e; node ../tools/check.js",
                "./build.sh; cd e2e; node ../tools/check.js",
                "npm run build && cd e2e && node ../tools/check.js",
                "cargo run; cd e2e; node ../tools/check.js",
                "cargo test; cd e2e; node ../tools/check.js",
                "cargo t; cd e2e; node ../tools/check.js",
                "cargo build --locked && cd e2e && node ../tools/check.js",
                "mv e2e e3 && cd e2e && node ../tools/check.js",
                "cd e2e && mv ../e2e ../../e3 && node ../tools/check.js",
            ],
        );
    }

    /// #4926: a `cd` to the workspace's full path through a link above it is followed, as macOS's
    /// `/tmp` is one, and a `..` that leads out from there is refused.
    #[test]
    fn a_cd_through_a_link_above_the_workspace_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["real/ws/src/a.rs", "real/ws/notes.txt", "real/secret.txt"];
        write_files(dir.path(), &files);
        link_dir(&dir.path().join("real"), &dir.path().join("link"));
        let w = Workspace::new(&dir.path().join("link").join("ws")).unwrap();
        let through = dir.path().join("link").join("ws").join("src");
        let through = through.display();
        assert_judged(
            &w,
            &[&format!("cd {through}; cat ../notes.txt")],
            &[&format!("cd {through}; cat ../../secret.txt")],
        );
    }

    /// #4926: a variable that the command gives a text once counts as that text, so a `..` after
    /// it is judged from there, and refused where it leads out.
    #[test]
    fn a_dotdot_after_a_variable_counts_from_the_text_it_was_given() {
        let (_dir, w) = with_folders();
        let (run, refused): (&[&str], &[&str]) = if cfg!(windows) {
            (
                &[
                    r"$ui='ui'; node $ui\..\tools\check.js",
                    "$ui = \"ui\"\nnode \"$ui\\..\\tools\\check.js\"",
                ],
                &[
                    r"$ui='ui'; gc $ui\..\..\outside\secret.txt",
                    r"$ui='..\outside'; gc $ui\..\outside\secret.txt",
                    r"$ui='ui'; $ui='.'; node $ui\..\tools\check.js",
                    r"if ($x) { $ui='ui' }; node $ui\..\tools\check.js",
                    r"node $ui\..\tools\check.js; $ui='ui'",
                    r"$null='ui'; node $null\..\tools\check.js",
                    r"param($ui='ui'); node $ui\..\tools\check.js",
                ],
            )
        } else {
            (
                &[
                    "ui=ui; node $ui/../tools/check.js",
                    "ui='ui' && node \"$ui/../tools/check.js\"",
                ],
                &[
                    "ui=ui; cat $ui/../../outside/secret.txt",
                    "ui=../outside; cat $ui/../outside/secret.txt",
                    "ui=ui; ui=.; node $ui/../tools/check.js",
                    "if x; then ui=ui; fi; node $ui/../tools/check.js",
                    "[ -n \"$ui\" ] || ui=ui; node $ui/../tools/check.js",
                    "node $ui/../tools/check.js; ui=ui",
                ],
            )
        };
        assert_judged(&w, run, refused);
    }

    /// #4926: in a POSIX shell, a variable given the shell's argument or the temp folder isn't
    /// empty, and a slash a script splits by or `echo` prints isn't the root. Each is refused where
    /// it may be.
    #[cfg(unix)]
    #[test]
    fn values_and_slashes_of_a_posix_shell_that_lead_nowhere_run() {
        let (_dir, w) = with_folders();
        let python = |script: &str| format!("python3 - <<'EOF'\n{script}\nEOF\n");
        assert_judged(
            &w,
            &[
                r#"d="$1"; mkdir $d/bin"#,
                "d=$TMPDIR; mkdir $d/bin",
                &python("print(s.split('/'))"),
                "echo '///'",
            ],
            &[
                "d=; mkdir $d/bin",
                "d=$x; mkdir $d/bin",
                "cat $1/etc/passwd",
                &python("print(os.listdir('/'))"),
                "ls '//'",
                "echo '//' | xargs ls",
            ],
        );
    }

    /// #4926: a path on another machine is refused before anything looks there, also where it is
    /// quoted and the session has programs and saved outputs of its own. The name can't exist, and
    /// a look at it is kept from the disk and found here.
    #[cfg(windows)]
    #[test]
    fn a_quoted_path_on_another_machine_is_refused_without_a_look_there() {
        let (dir, w) = with_folders();
        let outside = dir.path().join("outside");
        let refusals = WriteRefusals::default();
        let w = w
            .with_outputs(&outside)
            .with_programs(std::slice::from_ref(&outside))
            .recording(&refusals);
        CONTACTED.take();
        for path in [
            r"\\proofkin-test.invalid\share\x",
            "//proofkin-test.invalid/share/x",
            r"\\?\UNC\proofkin-test.invalid\share\x",
            r"\\proofkin-test.invalid\share\my files\x",
        ] {
            for command in [
                format!("gc '{path}'"),
                format!("& \"{path}\""),
                format!("Set-Content '{path}' x"),
                format!("echo x > '{path}'"),
            ] {
                let why = w.check_command(&command).unwrap_or_default();
                assert!(why.contains("is outside the workspace"), "{command}: {why}");
                w.denied_command(&command);
            }
            let paths = [path.to_owned()];
            assert!(w.check_listed_paths("gc $x", &paths).is_some(), "{path}");
        }
        assert_eq!(CONTACTED.take(), Vec::<PathBuf>::new());
        // What would look there is seen.
        assert_eq!(
            resolve(&w.root, Path::new(r"\\proofkin-test.invalid\share\x")),
            None
        );
        assert_eq!(CONTACTED.take().len(), 1);
        // Its own saved output is still read.
        let saved = outside.join("secret.txt");
        assert_eq!(w.check_command(&format!("gc '{}'", saved.display())), None);
    }

    /// #3220: the pattern a search or a PowerShell operator takes isn't checked as a path, while
    /// the files the command reads still are, its pattern files too.
    #[test]
    fn a_search_commands_pattern_is_no_path_but_its_files_are() {
        let (_ws, outside, w) = setup();
        let secret = outside.path().join("secret.txt");
        let secret = secret.display();
        let replace = format!("$x -replace '{secret}', ''");
        let mut ok = vec![format!("rg -F '{secret}' src")];
        let mut bad = vec![
            format!("rg x '{secret}'"),
            format!("rg -e '{secret}' '{secret}'"),
            format!("grep -f '{secret}' src"),
            format!("Select-String -Pattern x -Path '{secret}'"),
            format!("cat >rg '{secret}'"),
            format!("grep --fil '{secret}' src"),
            format!("alias rg=cat; rg '{secret}'"),
            format!("rg --files '{secret}'"),
            format!("./rg '{secret}'"),
            format!("grep -m $opts '{secret}'"),
            format!("cat >&rg '{secret}'"),
            format!("rg '{secret}' >out -f pats.txt"),
        ];
        // PowerShell's operators are operators only where PowerShell is the shell: a POSIX
        // shell runs `$x -replace ...` as the command in `$x`.
        if cfg!(windows) {
            ok.push(replace);
        } else {
            bad.push(replace);
        }
        for ok in ok {
            assert_eq!(w.check_command(&ok), None, "{ok} should run");
        }
        for bad in bad {
            let why = w.check_command(&bad).unwrap_or_default();
            assert!(why.contains("is outside the workspace"), "{bad}: {why}");
        }
    }

    /// #3220: on Windows a regex in a shell command (`\s+`, `\d+`, `\w+`) isn't taken for a path
    /// from the drive's root, in a pattern or anywhere it starts as only a regex does, while a
    /// real path from the root (`\Windows\win.ini`) is still refused, as the files a search reads.
    #[cfg(windows)]
    #[test]
    fn a_regex_in_a_shell_command_is_no_path_from_the_drives_root() {
        let (_ws, _outside, w) = setup();
        for ok in [
            r"$x -replace '\s+', ' '",
            r"Select-String -Pattern '\d+' notes.txt",
            r"rg 'fn \w+_idle' src",
            r"Get-WinEvent -LogName System | ForEach-Object { ($_.Message -replace '\s+', ' ') }",
            r"$line -match '\(\d+\)'",
            r"rg -n '\.unwrap\(' src",
            r"grep -e '\bfoo\b' src/main.rs",
            r#"findstr /R "\.x\>" src\main.rs"#,
            r"echo \s+ \d+",
            // No `\d` is at the drive's root, so nothing is in it.
            r"type \d\Windows\win.ini",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        assert_outside(
            &w,
            &[
                r"Get-Content \Windows\win.ini",
                r"rg foo \Windows\win.ini",
                r"Select-String -Pattern x -Path \Windows\win.ini",
                r"rg -e x \Windows\win.ini",
                r"rg --files \Windows",
                r"grep -f \Windows\win.ini src",
                r#"findstr /G:"\Windows\win.ini" src\main.rs"#,
                r"Select-String -NotMatch x \Windows\win.ini",
                r"type -match \Windows\win.ini",
                r"rg `' \Windows\win.ini `'",
                r"type \s+\..\Windows\win.ini",
                r"gc >rg \Windows\win.ini",
                r"cmd /c {rg 'x \Windows\win.ini '}",
                r"$y = cmd /c type -split '\Windows\win.ini'",
                "cat x,\nrg \\Windows\\win.ini",
                // A wildcard may match a path from the root, a quoted name is a string, and past
                // `--` `-Pattern` is no parameter's name.
                r"Get-Content '\w*\win.ini'",
                r"Get-Content @('rg', '\Windows\win.ini')",
                r"Select-String -- -Pattern '\Windows\win.ini'",
            ],
        );
    }

    /// Checks that `w` refuses each of `commands` for a path outside the workspace, and names all
    /// that it doesn't.
    #[cfg(windows)]
    fn assert_outside(w: &Workspace, commands: &[&str]) {
        let wrong: Vec<_> = commands
            .iter()
            .map(|command| (command, w.check_command(command)))
            .filter(|(_, why)| {
                !why.as_deref()
                    .is_some_and(|why| why.contains("is outside the workspace"))
            })
            .collect();
        assert!(wrong.is_empty(), "these should be refused: {wrong:#?}");
    }

    /// #4456: the pattern of a git search isn't checked as a path from the drive's root, while its
    /// revisions, pathspecs, folders and pattern files are, and so is the command after it.
    #[cfg(windows)]
    #[test]
    fn a_git_searchs_pattern_is_no_path_but_its_other_operands_are() {
        let (ws, _outside, w) = setup();
        let temp = ws.path().join(".proofkin-tmp");
        let temp = temp.display();
        let reported = format!(
            concat!(
                "$null = New-Item -ItemType Directory -Force -Path '{temp}'; ",
                "$env:TMP = '{temp}'; $env:TEMP = '{temp}'; ",
                r"git --no-pager grep -n -E 'then\(\|\| (ran\.own\.passed|passed as f64|ok as f64)",
                r"|^mod tests \{{|^pub\(super\) struct ImprovementBody' 45b376e9 863c09c3 ",
                "-- src/main.rs",
            ),
            temp = temp
        );
        for ok in [
            reported.as_str(),
            r"git grep -E 'a\|b'",
            r"git grep -P '\.x\(' src",
            r"git grep -n -e '\.x' -e '\.y' -- src",
            r"git grep --regexp '\.x' src",
            r"git grep --regexp='\.x' src",
            r"git -C src -c color.ui=never grep '\.x'",
            r"git log -G 'x\(y'",
            r"git log -G '\.x' -- src",
            r"git log -S '\.x\(' HEAD",
            r"git log -S'\.x'",
            r"git diff -G '\.x' HEAD -- src",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        assert_outside(
            &w,
            &[
                r"git grep -e x -- \Windows\win.ini",
                r"git grep x -- \Windows\win.ini",
                r"git grep x \Windows\win.ini",
                r"git grep -f \Windows\win.ini",
                r"git -C \Windows grep x",
                r"git log -G x -- \Windows\win.ini",
                r"git diff --no-index -G x \Windows\win.ini src\main.rs",
                r"git grep -e '\.x' \Windows\win.ini",
                r"git grep -f'\Windows\win.ini' x",
                r"git --git-dir=\Windows grep x",
                r"git diff -O \Windows\win.ini -G x",
                // Past `--end-of-options`, `-G` is a path, and past an operator of `git grep`'s no
                // argument is the pattern.
                r"git diff --no-index --end-of-options -G ..\..",
                r"git diff --no-index --end-of-options -G \Windows\win.ini",
                r"git grep '(' ..\..\x",
                r"git grep --not ..\..\x",
                r"git grep --end-of-options -e ..\..\x",
                // What takes the option before a path for its value: `-S` after `-p`, `-S` once
                // Windows PowerShell leaves out the empty argument, and `--shallow-file`.
                r"git diff --no-index -pS -G \Windows\win.ini src\main.rs",
                r"git diff --no-index -S '' -G \Windows\win.ini src\main.rs",
                r"rg -e x -g '' -e \Windows\win.ini",
                r"git --shallow-file log blame -S \Windows\win.ini src\main.rs",
                r"git grep '\.x' src; Get-Content \Windows\win.ini",
                r"git grep '\.x' src | Get-Content \Windows\win.ini",
                r"Set-Alias git gc; git grep '\Windows\win.ini'",
                r"Set-Alias -Name ('git') -Value Copy-Item; git grep '\Windows\win.ini'",
                r"Set-Alias -Name ('g' + 'it') -Value Copy-Item; git grep '\Windows\win.ini'",
                r"$function:git = { Get-Content $args[1] }; git grep '\Windows\win.ini'",
                r"${function:git} = { Get-Content $args[1] }; git grep '\Windows\win.ini'",
                r"$alias:git = 'gc'; git grep '\Windows\win.ini'",
            ],
        );
    }

    /// #4456: a backslash before a `|`, a parenthesis or a brace in the quoted regex of a search
    /// is an escape, while one outside quotes, before anything else, in a file the search reads,
    /// or in a string of another command, which may run it, is the drive's root.
    #[cfg(windows)]
    #[test]
    fn a_quoted_backslash_that_escapes_a_separator_is_no_path() {
        let (_ws, _outside, w) = setup();
        for ok in [
            r"Select-String -Pattern '\('",
            r"Select-String '\(\)' src\main.rs",
            r#"Select-String "\{\}|\|" src\main.rs"#,
            r"Get-ChildItem src | ForEach-Object { sls '\(' $_ }",
            r"git log --grep='\(x\)'",
            r"git log --grep='\(x\)' $branch",
            r"rg '\(' $folder; cmd /c ver",
            r"rg 'foo\(bar'",
            r#"git grep -n "a\|b""#,
            r"git log --author '\(x\)' -- src",
            r"Select-String -Path src\main.rs -CaseSensitive '\(', '\)'",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        assert_outside(
            &w,
            &[
                r"Get-Content \Windows\win.ini",
                r"Get-ChildItem \",
                r"(Get-ChildItem \)",
                r"Get-ChildItem \|Select-Object Name",
                r"Get-ChildItem \ | Select-Object Name",
                r"Get-ChildItem '\'",
                r"Get-ChildItem '\'|Select-Object Name",
                r"Get-ChildItem '\ |'",
                r"Get-ChildItem '\,|'",
                // Quotes that open no string, and a command in one.
                r"echo `'; Get-ChildItem \|Select-Object Name; echo `'",
                "# don't\nGet-ChildItem \\|Select-Object Name # '",
                "# don't\necho 'a'; Get-ChildItem \\|Select-Object Name; echo 'b'",
                r"<# ' #> Get-ChildItem \|Select-Object Name # '",
                "echo \u{2018}a'; Get-ChildItem \\|Select-Object Name; echo 'b\u{2019}",
                // Strings that run as commands.
                r"cmd /c '(cd \)&type Windows\win.ini'",
                r#"powershell.exe -Command "(Set-Location \); Get-Content Windows\win.ini""#,
                r"& $env:ComSpec /c 'dir \|more'",
                r"iex '(Set-Location \)'",
                // Their runners named past a module or a folder of the workspace.
                r"Microsoft.PowerShell.Utility\Invoke-Expression '(Set-Location \); gc Windows\win.ini'",
                r"& .\tools\pwsh.exe -Command '(Set-Location \); Get-Content Windows\win.ini'",
                r"tools/cmd.exe /c '(cd \)&type Windows\win.ini'",
                r"& ([scriptblock]::Create('(Set-Location \)'))",
                r#"& "$env:windir\System32\cmd.exe" /c '(cd \)&type Windows\win.ini'"#,
                concat!(
                    r"& ([System.Management.Automation.ScriptBlock]::Create(",
                    r"'(Set-Location \); gc Windows\win.ini'))",
                ),
                r"$ExecutionContext.InvokeCommand.InvokeScript('(cd \); gc Windows\win.ini')",
                r#"python -c "import os; os.system('(cd \\)&type Windows\\win.ini')""#,
                r#"npx -c "(cd \)&type Windows\win.ini""#,
                r"npx -c {rg x '&(cd \)&type Windows\win.ini'}",
                r"function rg { npx -c $args[0] }; rg '(cd \)&type Windows\win.ini'",
                // PowerShell drops an escape's backtick from a name, and opens no string at the quote
                // after one.
                r"i`ex '(Set-Location \); Get-Content Windows\win.ini'",
                r"Set-Alias r`g iex; rg '(cd \); gc Windows\win.ini'",
                r"i`ex $env:DEFINES; rg '(cd \); gc Windows\win.ini'",
                r#"rg `" ; iex '(cd \); gc Windows\win.ini' ; rg `""#,
                // What git runs: another subcommand's command, an option's, and a pager.
                r"git submodule foreach '(cd \)&type Windows\win.ini'",
                r"git -c diff.external='(cd \)&type Windows\win.ini' diff",
                r"git grep -O'(cd \)&type Windows\win.ini' x",
                r"git grep --open-files-in-pager='(cd \)&type Windows\win.ini' x",
                concat!(
                    r#"$pager = '-O'; git grep "$pager powershell -NoProfile -Command "#,
                    r#"'(cd \); gc Windows\win.ini'" x"#,
                ),
                // The files a search reads, which `..` may lead anywhere on the drive.
                r"rg . '\(x\..\Windows\win.ini'",
                r"rg -f '\{x\..\Windows\win.ini' src",
                r"grep x '\)x\..\Windows\win.ini'",
                r"findstr x '\(x\..\Windows\win.ini'",
                r"git grep x -- '\|x\..\Windows\win.ini'",
                r"git log -- '\(x\..\Windows\win.ini'",
                r"git diff --no-index x '\(x\..\Windows\win.ini'",
                r"Select-String -Pattern x -Path '\(x\..\Windows\win.ini'",
                r"Select-String x '\(x\..\Windows\win.ini'",
                r"Select-String -Path: '\(x\..\Windows\win.ini' x",
                r"Select-String '\(x\..\Windows\win.ini' -Pattern x",
                "Select-String '\\(x\\..\\Windows\\win.ini' \u{2013}Pattern x",
                "Select-String '\\(x\\..\\Windows\\win.ini',\n'y' -Pattern x",
                // A pattern that what the shell expands may make a file.
                r"rg '\(x\..\Windows\win.ini' $options",
                r"Select-String '\(x\..\Windows\win.ini' @options",
                r"Select-String '\(x\..\Windows\win.ini' (gci) -Pattern x",
                r#"echo "$(Get-ChildItem \)""#,
                r#"echo "$(echo "a"; Get-ChildItem \|Select-Object Name; echo "b")""#,
            ],
        );
    }

    /// #4822: words that the scan took for paths outside the workspace in 1 of 13 of the workers'
    /// commands: a script's line ends, `as f:`, and PowerShell's range operator.
    #[cfg(windows)]
    #[test]
    fn line_ends_absent_drives_and_ranges_in_a_command_are_no_paths() {
        let (_ws, _outside, w) = setup();
        let absent = ('a'..='z')
            .find(|drive| !Path::new(&format!("{drive}:\\")).exists())
            .expect("a letter without a drive");
        let python = format!(
            "@'\nimport io\nwith io.open(path, \"w\", newline=\"\") as {absent}:\n    \
             {absent}.write(s.replace(\"\\r\\n\", \"\\n\"))\n'@ | python -"
        );
        for ok in [
            python.as_str(),
            "@'\ns = s.replace(\"use a;\\n\", \"use a;\\nuse b;\\n\").replace('\\\\', '')\n'@ | python -",
            "$s = 1; @'\r\nconsole.log(\"a;\\nfn\", \"\\\\\")\r\n'@ | node -",
            r#"python -c "nl = '\r\n' if '\r\n' in s else '\n'""#,
            r"python -c 'print(1)'; $s.Replace('\r\n', '\n')",
            r#"node -e "s.split('\n').join('\r\n\r\n').replace('\t', '')""#,
            r#"python -c "crlf=b'\r\n' in raw; t=('\n'.join(l) + '\n') if '\r\n' in s else ''""#,
            r"$text -split $nl; $nl = '\r\n'",
            r"$l = Get-Content src\main.rs; $l[($a-1)..($b-1)]",
            r"$x.Lines[($a)..($b)]; echo ($l[($a)..($b)])",
            r"foreach ($n in $s) { ($n - 12)..($n + 45) | Where-Object { $_ -le $l.Count } }",
            r"(Get-Content $f)[($a-1)..($b-1)]",
            r#"function s($f,$a,$b){ "== $f $a"; (gc $f)[($a-1)..($b-1)] }; "$s"; $s[($a)..($b)]"#,
            r#"echo '"'; $l[($a)..($b)]"#,
            r"(($a)..($b)) | ForEach-Object { $_ }",
            // Nothing by these names is at the drive's root, whatever command takes them.
            r"Get-Content \r\n",
            r"Get-Content '\r\n\x.txt'",
            r"Get-Content '\r\n",
            r"Set-Content -Path:'\n' x",
            r#"cmd /c dir /s /b "\t""#,
            "@'\ntype \\nuse\n'@ | cmd",
            "@'\nx\n'@ | python -; type \\nuse",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        let drive = format!("New-PSDrive {absent} FileSystem $env:windir; Get-ChildItem {absent}:");
        assert!(w.check_command(&drive).is_some(), "{drive}");
        assert_outside(
            &w,
            &[
                r"Get-Content '\r\..\Windows\win.ini'",
                // `cmd` joins a quoted part to what follows it.
                r#"cmd /c 'cd "\W"indows & cd'"#,
                r#"cmd /c 'type ="\W"indows\win.ini'"#,
                r#"cmd /c 'type ="\W"'indows\win.ini"#,
                r#"cmd /c 'cd ="\W"^indows & cd'"#,
                r#"cmd /c 'dir =\W"indows"'"#,
                // A script whose words may be paths: it names one there, or another program runs it.
                "@'\nopen(r'\\Windows\\win.ini')\n'@ | python -",
                "@'\nopen(r'\\n\\..\\Windows\\win.ini')\n'@ | python -",
                "@'\nimport os; os.listdir('..')\n'@ | python -",
                "@'\ntype \\Windows\\win.ini\n'@ | cmd",
                "@'\ntype \\Windows\\win.ini\n'@ | iex",
                "@'\nx\n'@ | python -; type \\Windows\\win.ini",
                r"cd C:",
                r"cd ..",
                r"cd (Get-Location)..('')",
                r"cd ($x)..($y)",
                r"cd ('')..('')",
                r"Get-ChildItem ('(')..('x')",
                r"[IO.File]::ReadAllText(($x)../secret)",
                r"$l[($a)..]; cd ..",
                r"$l[($a)../($b)]",
                // An argument of its own, where an expression could stand too.
                r"cmd /c dir [($x)..($x)]",
                r"cmd /c dir a[($x)..($x)]",
                r"cmd /c dir a][($x)..($x)]",
                r"cmd /c dir $l [($x)..($x)]",
                r"cmd /c dir foo$l[($x)..($x)]",
                r"cmd /c dir $l$l[($x)..($x)]",
                r"cmd /c dir a=$l[($x)..($x)]",
                r"cmd /c dir $l..x[($x)..($x)]",
                r"cmd /c dir a$(1)[($x)..($x)]",
                r#"iex "cmd /c dir $l[(1)..(1)]""#,
                r#"echo "a"; iex "cmd /c dir $l[(1)..(1)]""#,
                r#"echo '"'; iex "cmd /c dir $l[(1)..(1)]""#,
                r#"echo "$(1)"; iex "cmd /c dir $l[(1)..(1)]""#,
                r#"powershell -NoProfile -Command "cmd /c dir $l[(1)..(1)]""#,
                r"cmd /c cd `;($x)..($x) '&' cd",
                r"cmd /c cd `{($x)..($x) '&' cd",
                r"cmd /c cd `(($x)..($x) '&' cd",
                "cmd /c cd `\n($x)..($x) '&' type secret.txt",
                "cmd /c dir .,\n($x)..($x)",
                "cmd /c dir ., # note\n($x)..($x)",
            ],
        );
    }

    /// #2426: a word of a shell command may name a `.proofkin` folder only as its first name,
    /// the workspace's own top-level `.proofkin/` (after a Git revision's colon too, a file the
    /// repository holds), and never lead into `.proofkin/profiles`: the shell may build the path
    /// before it (`%HOMEDRIVE%%HOMEPATH%`, `$env:`, `$(...)`, `[Environment]::...`, `~me`), or go
    /// to the home folder first, and reach Proofkin's own, whose profiles hold their tokens. In
    /// any case, with either slash, as an option's value or a switch, as Windows reads a name
    /// (with a trailing dot, a stream or a short name), and as a name with a wildcard that could
    /// match it. Nor may another word of a command that names one lead into `profiles`, as the
    /// command may go into the folder first. Ordinary globs (`src/*`) still run, and the ways
    /// PowerShell and cmd name the home folder are refused as the home folder.
    #[test]
    fn a_shell_command_names_no_proofkin_folder_but_the_workspaces_own() {
        let (ws, _outside, w) = setup();
        write_files(
            ws.path(),
            &[".proofkin/plan-conventions.md", ".proofkin/skills/x.md"],
        );
        for ok in [
            r"type .proofkin\plan-conventions.md",
            "cat .proofkin",
            r"Get-Content .\.PROOFKIN\Skills\x.md",
            "ls ./.proofkin/skills/",
            "git diff -- .proofkin/",
            "cat .proofkin/skills/../plan-conventions.md",
            "cat .proofkin/profiles.md",
            "ls .proofkin-tmp",
            // The repository's own files, at a Git revision or in its index.
            "git show HEAD:.proofkin/plan-conventions.md",
            "git show origin/main:.proofkin/skills/x.md",
            "git show abc1234:.proofkin/skills/x.md",
            "git show :.proofkin/plan-conventions.md",
            // Globs of a folder's files, and of the workspace's own .proofkin/.
            "ls src/*",
            "cat crates/*/Cargo.toml",
            r"Copy-Item src\*.* dest",
            "wc -l src/**/*.rs",
            "ls *",
            "cat .proofkin/*.md",
            "ls .proofk?n/skills",
        ] {
            assert_eq!(w.check_command(ok), None, "{ok} should run");
        }
        let skill = ws.path().join(".proofkin").join("skills").join("x.md");
        let skill = format!("cat {}", skill.display());
        for bad in [
            // The issue's: a path the shell builds, a cd to the home folder, a link planted.
            r"cmd /c type %HOMEDRIVE%%HOMEPATH%\.proofkin\profiles\me\codex\auth.json",
            concat!(
                r"cd ([Environment]::GetFolderPath('UserProfile')); ",
                r"type .proofkin\profiles\me\claude\.credentials.json",
            ),
            r"mklink /J x %HOMEDRIVE%%HOMEPATH%\.proofkin",
            "cat .proofkin/profiles/x",
            // Other paths the shell builds, and other folders than the workspace's own.
            r"Get-Content $env:SystemDrive\Users\me\.PROOFKIN\x",
            r#"Get-Content "$([Environment]::GetFolderPath('UserProfile'))\.proofkin\x""#,
            "cat $(dirname $PWD)/.proofkin/x",
            "cat ~me/.proofkin/x",
            "cat src/.proofkin/x",
            skill.as_str(),
            "cat ./.proofkin/Profiles/me/x",
            r".\.proofkin\skills\..\.\profiles.\me\x",
            r"Get-Content -Path:..\.proofkin\x",
            "cat /c/Users/me/.proofkin/x",
            // As Windows reads a name: on a drive, with a trailing dot, a stream, a short name.
            r"type C:.proofkin\x",
            r"type %HOMEPATH%\.proofkin.\x",
            r"type %HOMEPATH%\.proofkin::$INDEX_ALLOCATION\x",
            r"type .proofkin\profiles:$I30:$INDEX_ALLOCATION\me\x",
            r"type %HOMEPATH%\PROOFK~1\x",
            // The path split across words: a command that names a .proofkin folder, its own
            // too, may go into it before another word leads into profiles.
            concat!(
                r"cd ([Environment]::GetFolderPath('UserProfile')); cd .proofkin; ",
                r"type profiles\me\codex\auth.json",
            ),
            concat!(
                r#"cmd /c "cd /d %HOMEDRIVE%%HOMEPATH% && pushd .proofkin && "#,
                r#"type profiles\me\codex\auth.json""#,
            ),
            "cd; cd .proofkin; cat profiles/me/codex/auth.json",
            concat!(
                r"type (Join-Path ([Environment]::GetFolderPath('UserProfile')) ",
                r"'.proofkin' 'profiles' 'me' 'codex' 'auth.json')",
            ),
            r"cd .proofkin; type C:profiles\me\x",
            r"cd .p*; Get-Content -Path:profiles\me\x",
            // A name with a wildcard that could match .proofkin or profiles.
            "cd ~me && cat .proofkin/profile?/me/codex/auth.json",
            concat!(
                r"cd ([Environment]::GetFolderPath('UserProfile')); ",
                r"gc .proofk?n\profiles\*\codex\auth.json",
            ),
            r"cd; gc .proofk?n\profiles\*\codex\auth.json",
            r"cd; gc .proofkin\p*\me\codex\auth.json",
            r"cd; gc */profiles/me/codex/auth.json",
            r"Get-Content $env:SystemDrive\Users\me\*\p*\me\x",
            "cat ~me/.proofk[a-z]n/x",
            r"Copy-Item -Recurse $env:SystemDrive\Users\me\.p* x",
            // A Git revision's file is the repository's own, but not on a drive or in profiles.
            "git show HEAD:.proofkin/profiles/x",
            "git show c:.proofkin/x",
        ] {
            let why = w.check_command(bad).unwrap_or_default();
            assert!(
                why.contains("may lead to Proofkin's profiles"),
                "{bad}: {why}"
            );
        }
        for home in [
            r"cd ([Environment]::GetFolderPath('UserProfile'))",
            r"[Environment]::GetEnvironmentVariable('USERPROFILE')",
            r"ls ([Environment]::GetFolderPath('MyDocuments'))",
            r#"cmd /c "cd /d %HOMEDRIVE%%HOMEPATH% && dir""#,
        ] {
            assert_eq!(
                w.check_command(home).as_deref(),
                Some(HOME_REFUSAL),
                "{home}"
            );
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

    /// Makes empty `files` (paths from `root`) with their folders.
    fn write_files(root: &Path, files: &[&str]) {
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
    }

    /// Issue #4836: a session reads its own private folder, with its tools and by its path in a
    /// shell command, and nothing else there: not another session's, nor through `..` or a link.
    /// It writes nothing there. A session whose folder holds them all, or is among them, doesn't
    /// read another's.
    #[test]
    fn a_private_folder_is_read_by_its_own_session_only() {
        let (machine, review) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = machine.path().join("my home");
        let all = home.join(PRIVATE_OUTPUTS).join("desk");
        let (own, other) = (all.join("outputs-1"), all.join("outputs-2"));
        for folder in [&own, &other] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("saved.txt"), "an output").unwrap();
        }
        link_dir(&other, &own.join("link"));
        let saved = own.join("saved.txt");
        let ws = |dir: &Path| Workspace::with_profile(dir, std::slice::from_ref(&home)).unwrap();
        let session = ws(review.path()).with_outputs(&own);
        let read = |ws: &Workspace, path: &Path| ws.check_read(path.to_str().unwrap());
        let commands = |path: &Path| {
            let path = path.display();
            [
                format!("Select-String -Pattern 'error' -Path '{path}'"),
                format!("tail -n 20 '{path}'"),
            ]
        };
        for path in [&saved, &own] {
            assert_eq!(read(&session, path), None);
            for command in commands(path) {
                assert_eq!(session.check_command(&command), None, "{command}");
            }
        }
        for path in [
            all.clone(),
            other.join("saved.txt"),
            own.join("..").join("outputs-2").join("saved.txt"),
            own.join("link").join("saved.txt"),
            all.join("outputs-11"),
        ] {
            assert!(read(&session, &path).is_some(), "{}", path.display());
            for command in commands(&path) {
                assert!(session.check_command(&command).is_some(), "{command}");
            }
        }
        assert!(session.check_write(saved.to_str().unwrap()).is_some());
        for root in [machine.path(), &home, &home.join(PRIVATE_OUTPUTS), &all] {
            let session = ws(root).with_outputs(&other);
            assert_eq!(read(&session, &other.join("saved.txt")), None);
            for ws in [ws(root), session] {
                assert!(read(&ws, &saved).is_some(), "{}", root.display());
                assert!(ws.check_write(saved.to_str().unwrap()).is_some());
            }
        }
        // Also by a path in the workspace that needs no quotes.
        let session = ws(&home).with_outputs(&own);
        let command = |folder: &Path| {
            let saved = folder.strip_prefix(&home).unwrap().join("saved.txt");
            session.check_command(&format!("cat {}", saved.display()))
        };
        assert_eq!(command(&own), None);
        let why = command(&other).unwrap_or_default();
        assert!(why.contains("may contain credentials"), "{why}");
        // Also where PowerShell reads two apostrophes in single quotes as the one in the path.
        if cfg!(windows) {
            let home = machine.path().join("Zoe O'Brien");
            let all = home.join(PRIVATE_OUTPUTS).join("desk");
            let (own, other) = (all.join("outputs-1"), all.join("outputs-2"));
            write_files(&own, &["saved.txt"]);
            write_files(&other, &["saved.txt"]);
            let session = ws(review.path()).with_outputs(&own);
            let refused = |folder: &Path| {
                let saved = folder.join("saved.txt").display().to_string();
                session.check_command(&format!("Get-Content '{}'", saved.replace('\'', "''")))
            };
            assert_eq!(refused(&own), None);
            assert!(refused(&other).is_some());
        }
        // The other files of a workspace that holds them stay its own.
        std::fs::write(home.join("notes.txt"), "its own").unwrap();
        assert_eq!(read(&ws(&home), &home.join("notes.txt")), None);
    }

    /// Links folder `link` to `target` (on Windows a junction, which needs no privileges).
    pub(crate) fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        crate::work_drive::copy::junction(target, link).unwrap();
    }

    /// #3343: on a Windows worker whose `~\.rustup` and `~\.cargo` are junctions to a Dev
    /// Drive, the shell may read the toolchain by the junctions' targets too, which the sandbox
    /// checks, while Cargo's home stays ungranted and its credentials denied by either path; and
    /// a command may run a toolchain's program by its full path, with or without its extension,
    /// though not name the homes or the toolchain's other files.
    #[cfg(windows)]
    #[test]
    fn toolchain_homes_that_are_junctions_are_granted_by_their_targets_too() {
        let (home, drive, ws) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (cargo_target, rustup_target) =
            (drive.path().join("cargo"), drive.path().join("rustup"));
        cargo_home_at(&cargo_target);
        let toolchain_bin = Path::new("toolchains")
            .join("stable-x86_64-pc-windows-msvc")
            .join("bin");
        write_files(
            &rustup_target,
            &[
                "settings.toml",
                r"toolchains\stable-x86_64-pc-windows-msvc\bin\rustfmt.exe",
                r"toolchains\stable-x86_64-pc-windows-msvc\bin\rustc_driver.dll",
                r"toolchains\stable-x86_64-pc-windows-msvc\lib\rustlib\x.dll",
            ],
        );
        std::fs::write(cargo_target.join("bin").join("cargo.exe"), "").unwrap();
        let (cargo, rustup) = (home.path().join(".cargo"), home.path().join(".rustup"));
        link_dir(&cargo_target, &cargo);
        link_dir(&rustup_target, &rustup);
        let real = |path: &Path| without_verbatim(std::fs::canonicalize(path).unwrap());
        let (real_cargo, real_rustup) = (real(&cargo_target), real(&rustup_target));

        let rust = RustToolchain::locate(None, None, Some(home.path()));
        assert_eq!(
            (rust.cargo_home.as_deref(), rust.rustup_home.as_deref()),
            (Some(cargo.as_path()), Some(rustup.as_path())),
            "the homes as named"
        );
        let readable = rust.readable(&[]);
        let sources = |cargo: &Path| {
            [
                cargo.join("registry").join("src"),
                cargo.join("git").join("checkouts"),
            ]
        };
        for path in [
            cargo.join("config.toml"),
            real_cargo.join("config.toml"),
            rustup.clone(),
            real_rustup.clone(),
        ]
        .into_iter()
        .chain(sources(&cargo))
        .chain(sources(&real_cargo))
        {
            assert!(readable.contains(&path), "{path:?} in {readable:?}");
        }
        assert!(
            readable
                .iter()
                .all(|path| !is_within(&cargo, path) && !is_within(&real_cargo, path)),
            "nothing is or holds Cargo's home, by either path: {readable:?}"
        );
        let denied = rust.cargo_credentials();
        for home in [&cargo, &real_cargo] {
            for name in CARGO_CREDENTIALS {
                assert!(denied.contains(&home.join(name)), "{name} in {home:?}");
            }
        }
        // A Rustup home that leads into Cargo's isn't granted by either path.
        let inside = home.path().join("inside");
        link_dir(&cargo_target, &inside);
        let wide = RustToolchain::locate(None, Some(inside.as_os_str()), Some(home.path()));
        assert!(!wide.readable(&[]).iter().any(|path| path == &inside));

        let w = Workspace::new(ws.path())
            .unwrap()
            .with_readable(&rust.dependency_sources(&denied))
            .with_programs(&rust.program_folders(&denied));
        for root in [&rustup, &real_rustup] {
            for rustfmt in
                ["rustfmt.exe", "rustfmt"].map(|name| root.join(&toolchain_bin).join(name))
            {
                let rustfmt = rustfmt.to_str().unwrap();
                assert_eq!(w.check_shell_path(rustfmt), None, "{rustfmt}");
                let command = format!(r"{rustfmt} --edition 2024 --check src\lib.rs");
                assert_eq!(w.check_command(&command), None, "{command}");
            }
        }
        for root in [&cargo, &real_cargo] {
            let command = format!(
                r"{} --version",
                root.join("bin").join("cargo.exe").display()
            );
            assert_eq!(w.check_command(&command), None, "{command}");
        }
        for path in [
            cargo.clone(),
            real_cargo.clone(),
            rustup.clone(),
            real_rustup.clone(),
            cargo.join("bin"),
            cargo.join("credentials.toml"),
            real_cargo.join("credentials.toml"),
            cargo.join("bin").join("..").join("credentials.toml"),
            rustup.join("settings.toml"),
            rustup.join(&toolchain_bin),
            rustup.join(&toolchain_bin).join("missing.exe"),
            rustup.join(&toolchain_bin).join("rustc_driver.dll"),
            real_rustup.join(&toolchain_bin).join("rustc_driver.dll"),
            rustup.join(r"toolchains\stable-x86_64-pc-windows-msvc\lib\rustlib\x.dll"),
        ] {
            let path = path.to_str().unwrap();
            assert!(
                w.check_shell_path(path).is_some(),
                "{path} should be refused"
            );
            let command = format!("dir {path}");
            assert!(w.check_command(&command).is_some(), "{command}");
        }
    }

    /// #3343: doctor and an agent's start warn of a toolchain home that is a junction to a
    /// missing folder, naming the home, its target and the variable to set; and of a Rustup home
    /// whose junction leads into Cargo's home, which the sandbox doesn't grant.
    #[cfg(windows)]
    #[test]
    fn toolchain_homes_that_are_junctions_to_missing_folders_are_warned_of() {
        let (home, drive) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (cargo_target, rustup_target) =
            (drive.path().join("cargo"), drive.path().join("rustup"));
        let (cargo, rustup) = (home.path().join(".cargo"), home.path().join(".rustup"));
        for (target, link) in [(&cargo_target, &cargo), (&rustup_target, &rustup)] {
            std::fs::create_dir_all(target).unwrap();
            link_dir(target, link);
            std::fs::remove_dir(target).unwrap();
        }
        let real = |path: &Path| without_verbatim(std::fs::canonicalize(path).unwrap());

        let found = RustToolchain::unreachable_homes(None, None, Some(home.path()), &[]);
        let homes: Vec<(&str, &Path, Unreachable)> = found
            .iter()
            .map(|found| (found.var, found.home.as_path(), found.why))
            .collect();
        assert_eq!(
            homes,
            [
                ("CARGO_HOME", cargo.as_path(), Unreachable::Missing),
                ("RUSTUP_HOME", rustup.as_path(), Unreachable::Missing),
            ]
        );
        for (found, name) in found.iter().zip(["cargo", "rustup"]) {
            let target = found.target.as_deref().expect("the junction's target");
            assert_eq!(target.file_name().unwrap(), name);
            assert_eq!(real(target.parent().unwrap()), real(drive.path()));
            let warning = found.warning();
            for said in [
                found.home.display().to_string(),
                target.display().to_string(),
                "which is missing".to_owned(),
                "in a model's sandboxed shell or out of it".to_owned(),
                "mount the drive it is on".to_owned(),
                format!("set {} to that folder", found.var),
            ] {
                assert!(warning.contains(&said), "{said:?} in {warning}");
            }
        }

        // A Rustup home whose junction leads to Cargo's home: resolved, but not granted.
        std::fs::create_dir_all(&cargo_target).unwrap();
        let inside = home.path().join("inside");
        link_dir(&cargo_target, &inside);
        let found = RustToolchain::unreachable_homes(
            Some(cargo_target.as_os_str()),
            Some(inside.as_os_str()),
            Some(home.path()),
            &[],
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].var, found[0].home.as_path(), found[0].why),
            ("RUSTUP_HOME", inside.as_path(), Unreachable::NotGranted)
        );
        assert_eq!(found[0].target, Some(real(&cargo_target)));
        let warning = found[0].warning();
        assert!(warning.contains("set RUSTUP_HOME to it"), "{warning}");
    }

    /// #3343: toolchain homes that are junctions to existing folders, or real folders, get no
    /// warning: the sandbox reaches them by their targets.
    #[cfg(windows)]
    #[test]
    fn toolchain_homes_that_are_junctions_to_existing_folders_get_no_warning() {
        let (home, drive) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (cargo_target, rustup_target) =
            (drive.path().join("cargo"), drive.path().join("rustup"));
        cargo_home_at(&cargo_target);
        write_files(&rustup_target, &["settings.toml"]);
        link_dir(&cargo_target, &home.path().join(".cargo"));
        link_dir(&rustup_target, &home.path().join(".rustup"));
        let denied = RustToolchain::locate(None, None, Some(home.path())).cargo_credentials();
        assert_eq!(
            RustToolchain::unreachable_homes(None, None, Some(home.path()), &denied),
            []
        );
        let (cargo, rustup) = (cargo_target.as_os_str(), rustup_target.as_os_str());
        assert_eq!(
            RustToolchain::unreachable_homes(Some(cargo), Some(rustup), Some(home.path()), &[]),
            [],
            "real folders"
        );
    }

    /// #3343: of the `bin` of a toolchain in a Rustup home the sandbox grants, a shell command
    /// may name only the programs by their full paths, on Windows with or without their
    /// extensions as a shell runs them: not the folder, the toolchain's other files, or a link
    /// to a program elsewhere, nor on Unix a path that leads elsewhere by a `..` after a link
    /// in it. In a Rustup home the sandbox doesn't grant, one that holds Cargo's home, it may
    /// name none.
    #[test]
    fn of_a_toolchains_bin_a_command_may_name_only_its_programs() {
        const PROGRAM: &str = if cfg!(windows) {
            "rustfmt.exe"
        } else {
            "rustfmt"
        };
        let (home, elsewhere, ws) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let rustup = home.path().join(".rustup");
        let bin = rustup.join("toolchains").join("stable").join("bin");
        write_files(&bin, &[PROGRAM, "rustc_driver.dll"]);
        write_files(elsewhere.path(), &[PROGRAM]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for program in [bin.join(PROGRAM), elsewhere.path().join(PROGRAM)] {
                std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            std::os::unix::fs::symlink(elsewhere.path().join(PROGRAM), bin.join("linked")).unwrap();
        }

        let rust = RustToolchain::locate(None, None, Some(home.path()));
        let folders = rust.program_folders(&[]);
        assert_eq!(folders, std::slice::from_ref(&bin));
        let w = Workspace::new(ws.path()).unwrap().with_programs(&folders);
        let mut programs = vec![bin.join(PROGRAM)];
        if cfg!(windows) {
            programs.extend([bin.join("rustfmt"), bin.join("RUSTFMT.EXE")]);
        }
        // `bin/hop/../rustfmt` is `bin/rustfmt` to Windows, which drops `..` first; a Unix
        // shell follows `hop` first, to the program elsewhere.
        std::fs::create_dir_all(elsewhere.path().join("child")).unwrap();
        link_dir(&elsewhere.path().join("child"), &bin.join("hop"));
        let through_link = bin.join("hop").join("..").join(PROGRAM);
        if cfg!(windows) {
            programs.push(through_link.clone());
        }
        for program in &programs {
            let program = program.to_str().unwrap();
            assert_eq!(w.check_shell_path(program), None, "{program}");
            let command = format!("{program} --check src/lib.rs");
            assert_eq!(w.check_command(&command), None, "{command}");
        }
        for path in [
            bin.clone(),
            bin.join("rustc_driver.dll"),
            bin.join("missing"),
            bin.join("linked"),
            elsewhere.path().join(PROGRAM),
        ]
        .into_iter()
        .chain((!cfg!(windows)).then_some(through_link))
        {
            let path = path.to_str().unwrap();
            assert!(
                w.check_shell_path(path).is_some(),
                "{path} should be refused"
            );
        }

        let cargo = rustup.join("cargo");
        std::fs::create_dir_all(cargo.join("bin")).unwrap();
        let wide = RustToolchain::locate(Some(cargo.as_os_str()), None, Some(home.path()));
        assert!(wide.readable(&[]).is_empty(), "Rustup's home holds Cargo's");
        assert_eq!(
            wide.program_folders(&[]),
            [cargo.join("bin")],
            "only Cargo's bin, no toolchain's in Rustup's home"
        );
    }

    /// #3343: a command may run a toolchain's program by a quoted full path with spaces in it,
    /// which the shell reads as one word, but not by the same path unquoted, nor with the quoted
    /// path joined to another word; a quoted path with spaces that names no program stays
    /// refused.
    #[test]
    fn a_command_may_name_a_program_by_a_quoted_path_with_spaces() {
        const PROGRAM: &str = if cfg!(windows) {
            "rustfmt.exe"
        } else {
            "rustfmt"
        };
        let (home, ws) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let rustup = home.path().join("Rust Tools").join("rustup");
        let bin = rustup.join("toolchains").join("stable").join("bin");
        write_files(&bin, &[PROGRAM, "rustc_driver.dll"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(bin.join(PROGRAM), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let rust = RustToolchain::locate(None, Some(rustup.as_os_str()), Some(home.path()));
        let w = Workspace::new(ws.path())
            .unwrap()
            .with_programs(&rust.program_folders(&[]));
        let program = bin.join(PROGRAM);
        let program = program.to_str().unwrap();
        let run = if cfg!(windows) { "& " } else { "" };
        for command in [
            format!("{run}'{program}' --check src/lib.rs"),
            format!("{run}\"{program}\" --check src/lib.rs"),
            format!("cd src; {run}'{program}' --check lib.rs"),
        ] {
            assert_eq!(w.check_command(&command), None, "{command}");
        }
        let other = bin.join("rustc_driver.dll");
        for command in [
            format!("{run}{program} --check src/lib.rs"),
            format!("{run}x'{program}' --check src/lib.rs"),
            format!("{run}'{program}'x --check src/lib.rs"),
            format!("{run}'{program}' --config-path '{}'", other.display()),
            format!("{run}'{program}' --check '{}'", rustup.display()),
        ] {
            assert!(w.check_command(&command).is_some(), "{command}");
        }
    }

    /// #3343: where a folder on the way to the toolchain homes is a link, not the homes
    /// themselves (`C:\toolchains` a junction to a Dev Drive), the sandbox grants them by the
    /// folders the link leads to too, a command may run their programs by either path, and
    /// doctor is quiet; where that link leads nowhere, doctor warns of the home, naming where
    /// it would be; a home that just isn't there behind a link that leads somewhere is no
    /// toolchain to warn of.
    #[test]
    fn toolchain_homes_behind_a_link_are_granted_by_their_targets_too() {
        const PROGRAM: &str = if cfg!(windows) {
            "rustfmt.exe"
        } else {
            "rustfmt"
        };
        let (home, drive, ws) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let tools = drive.path().join("tools");
        cargo_home_at(&tools.join("cargo"));
        let toolchain_bin = Path::new("toolchains").join("stable").join("bin");
        write_files(
            &tools.join("rustup"),
            &[
                "settings.toml",
                &toolchain_bin.join(PROGRAM).to_string_lossy(),
            ],
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let program = tools.join("rustup").join(&toolchain_bin).join(PROGRAM);
            std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let linked = home.path().join("tools");
        link_dir(&tools, &linked);
        let real_tools = without_verbatim(std::fs::canonicalize(&tools).unwrap());
        let (cargo, rustup) = (linked.join("cargo"), linked.join("rustup"));
        let (real_cargo, real_rustup) = (real_tools.join("cargo"), real_tools.join("rustup"));

        let rust = RustToolchain::locate(
            Some(cargo.as_os_str()),
            Some(rustup.as_os_str()),
            Some(home.path()),
        );
        let denied = rust.cargo_credentials();
        for credentials in [&cargo, &real_cargo].map(|home| home.join("credentials.toml")) {
            assert!(
                denied.contains(&credentials),
                "{credentials:?} in {denied:?}"
            );
        }
        let readable = rust.readable(&denied);
        for path in [
            cargo.join("config.toml"),
            real_cargo.join("config.toml"),
            rustup.clone(),
            real_rustup.clone(),
        ] {
            assert!(readable.contains(&path), "{path:?} in {readable:?}");
        }
        let folders = rust.program_folders(&denied);
        for bin in [&rustup, &real_rustup].map(|home| home.join(&toolchain_bin)) {
            assert!(folders.contains(&bin), "{bin:?} in {folders:?}");
        }
        let w = Workspace::new(ws.path()).unwrap().with_programs(&folders);
        for program in [&rustup, &real_rustup].map(|home| home.join(&toolchain_bin).join(PROGRAM)) {
            let command = format!("{} --check src/lib.rs", program.display());
            assert_eq!(w.check_command(&command), None, "{command}");
        }
        assert_eq!(
            RustToolchain::unreachable_homes(
                Some(cargo.as_os_str()),
                Some(rustup.as_os_str()),
                Some(home.path()),
                &denied,
            ),
            []
        );
        let none = linked.join("none");
        assert_eq!(
            RustToolchain::unreachable_homes(None, Some(none.as_os_str()), Some(home.path()), &[]),
            [],
            "no Rustup home behind a link that leads somewhere"
        );

        let gone = drive.path().join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        let broken = home.path().join("broken");
        link_dir(&gone, &broken);
        std::fs::remove_dir(&gone).unwrap();
        let behind = broken.join("rustup");
        let found = RustToolchain::unreachable_homes(
            None,
            Some(behind.as_os_str()),
            Some(home.path()),
            &[],
        );
        let [found] = &found[..] else {
            panic!("one warning: {found:?}");
        };
        assert_eq!(
            (found.var, found.home.as_path(), found.why),
            ("RUSTUP_HOME", behind.as_path(), Unreachable::Missing)
        );
        let target = found.target.as_deref().expect("where the link leads");
        assert!(
            target.ends_with(Path::new("gone").join("rustup")),
            "{target:?}"
        );
    }

    /// #3343: where a credential store in the home folder is a link into the folder a linked
    /// Rustup home leads to, the home is granted by neither path, nor are its toolchains'
    /// programs, and doctor says the sandbox doesn't grant it. Nor where a denied path that
    /// doesn't exist yet lies in the home by the path it is named by.
    #[test]
    fn a_linked_rustup_home_that_holds_a_linked_credential_store_is_granted_by_neither_path() {
        let (home, drive) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let target = drive.path().join("rustup");
        write_files(
            &target,
            &["settings.toml", "toolchains/stable/bin/x", "ssh/id_ed25519"],
        );
        let (rustup, ssh) = (home.path().join(".rustup"), home.path().join(".ssh"));
        link_dir(&target, &rustup);
        link_dir(&target.join("ssh"), &ssh);
        let real = without_verbatim(std::fs::canonicalize(&target).unwrap());
        let rust = RustToolchain::locate(None, None, Some(home.path()));
        assert_eq!(rust.readable(&[]), [rustup.clone(), real.clone()]);

        let denied = std::slice::from_ref(&ssh);
        assert_eq!(rust.readable(denied), Vec::<PathBuf>::new());
        assert_eq!(rust.program_folders(denied), Vec::<PathBuf>::new());
        let found = RustToolchain::unreachable_homes(None, None, Some(home.path()), denied);
        let found: Vec<_> = found
            .into_iter()
            .map(|found| (found.var, found.target, found.why))
            .collect();
        assert_eq!(
            found,
            [("RUSTUP_HOME", Some(real), Unreachable::NotGranted)]
        );

        let later = rustup.join("later");
        assert_eq!(
            rust.readable(std::slice::from_ref(&later)),
            Vec::<PathBuf>::new(),
            "a denied path named through the link, not there yet"
        );
    }

    /// #3343: doctor warns of a Cargo home that is a link into a credential store, or named in
    /// one, since the sandbox grants none of it then, not even its programs; not of a linked
    /// Cargo home elsewhere for holding its own credential files, which the sandbox denies too.
    #[test]
    fn a_linked_cargo_home_in_a_credential_store_is_warned_of() {
        let (home, drive) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let ssh = home.path().join(".ssh");
        let (in_store, elsewhere) = (ssh.join("cargo"), drive.path().join("cargo"));
        cargo_home_at(&in_store);
        cargo_home_at(&elsewhere);
        let (into_store, named_in_store, linked) = (
            home.path().join(".cargo"),
            ssh.join("linked"),
            home.path().join("linked"),
        );
        link_dir(&in_store, &into_store);
        link_dir(&elsewhere, &named_in_store);
        link_dir(&elsewhere, &linked);
        let real = |path: &Path| without_verbatim(std::fs::canonicalize(path).unwrap());

        for (cargo, target, warned) in [
            (&into_store, &in_store, true),
            (&named_in_store, &elsewhere, true),
            (&linked, &elsewhere, false),
        ] {
            let rust = RustToolchain::locate(Some(cargo.as_os_str()), None, Some(home.path()));
            let mut denied = vec![ssh.clone()];
            denied.extend(rust.cargo_credentials());
            let found: Vec<_> = RustToolchain::unreachable_homes(
                Some(cargo.as_os_str()),
                None,
                Some(home.path()),
                &denied,
            )
            .into_iter()
            .map(|found| {
                let warning = found.warning();
                (found.var, found.home, found.target, found.why, warning)
            })
            .collect();
            if !warned {
                assert!(found.is_empty(), "{cargo:?}: {found:?}");
                assert!(rust.readable(&denied).contains(&cargo.join("config.toml")));
                continue;
            }
            assert_eq!(rust.readable(&denied), Vec::<PathBuf>::new(), "{cargo:?}");
            assert_eq!(rust.program_folders(&denied), Vec::<PathBuf>::new());
            let [(var, named, found_target, why, warning)] = &found[..] else {
                panic!("one warning for {cargo:?}: {found:?}");
            };
            assert_eq!(
                (*var, named, found_target, *why),
                (
                    "CARGO_HOME",
                    cargo,
                    &Some(real(target)),
                    Unreachable::NotGranted
                )
            );
            for said in ["lies in a credential store", "set CARGO_HOME to it"] {
                assert!(warning.contains(said), "{said:?} in {warning}");
            }
        }
    }

    /// #2300: a task may read its repository's `.proofkin/`, the plan conventions and skills
    /// there, by Unix and Windows paths; a credential file there stays refused, as anywhere.
    #[test]
    fn a_repositorys_proofkin_docs_are_readable_but_not_its_credential_files() {
        let (ws, _outside, w) = setup();
        let docs = [".proofkin/plan-conventions.md", ".proofkin/skills/x.md"];
        write_files(ws.path(), &docs);
        let skill = ws.path().join(".proofkin").join("skills").join("x.md");
        let mut readable = vec![
            ".proofkin".to_owned(),
            "./.proofkin/skills/../plan-conventions.md".to_owned(),
            skill.to_string_lossy().into_owned(),
        ];
        readable.extend(docs.map(str::to_owned));
        if cfg!(windows) {
            let windows = [
                r".proofkin\plan-conventions.md",
                r".proofkin\skills\x.md",
                r".PROOFKIN\Skills\X.md",
            ];
            readable.extend(windows.map(str::to_owned));
        }
        for path in &readable {
            assert_eq!(w.check_read(path), None, "{path} should be readable");
            // A shell command names it from the workspace's top, not by its absolute path
            // (#2426: a_shell_command_names_no_proofkin_folder_but_the_workspaces_own).
            if !Path::new(path).is_absolute() {
                assert_eq!(w.check_command(&format!("cat {path}")), None, "{path}");
            }
        }
        let mut secrets = vec![
            ".proofkin/x.pem",
            ".proofkin/.env",
            ".proofkin/skills/id_ed25519",
            ".proofkin/.ssh/config",
        ];
        if cfg!(windows) {
            secrets.extend([r".proofkin\x.pem", r".proofkin\skills\.env.local"]);
        }
        for path in secrets {
            let why = w.check_read(path).unwrap_or_default();
            assert!(why.ends_with("may contain credentials"), "{path}: {why}");
        }
    }

    /// #2300: Proofkin's profile folders, `~/.proofkin`, `PROOFKIN_HOME` and the profiles folder,
    /// stay refused however a path reaches them: in a workspace that holds them (a share of the
    /// home folder), through `..`, from `~` (the home folder, as file tools read it), in another
    /// letter case on Windows, or through a `.proofkin` that links to one (on Windows a
    /// junction), as a worktree's could. A worktree in a `PROOFKIN_HOME` of its own still works
    /// on its own files.
    #[test]
    fn the_profile_stays_refused_however_a_path_reaches_it() {
        let home = tempfile::tempdir().unwrap();
        let (profile, custom) = (home.path().join(".proofkin"), home.path().join("pk"));
        let tokens = [
            ".proofkin/profiles/me/profile.json",
            "pk/profiles/me/secrets/key",
            "pk/bridge/index.mjs",
        ];
        write_files(home.path(), &tokens);
        write_files(home.path(), &["app/src/main.rs"]);
        link_dir(&profile, &home.path().join("app").join(".proofkin"));
        let folders = [profile.clone(), custom.clone(), custom.join("profiles")];
        let mut paths = vec![
            ".proofkin".to_owned(),
            "app/src/../../.proofkin/profiles/me/new.json".to_owned(),
            "app/.proofkin/profiles/me/profile.json".to_owned(),
            profile.join("profiles").to_string_lossy().into_owned(),
        ];
        paths.extend(tokens.map(str::to_owned));
        if cfg!(windows) {
            paths.push(r".PROOFKIN\Profiles\ME\profile.json".to_owned());
            paths.push(r"PK\PROFILES\me\secrets\KEY".to_owned());
            let upper = profile.join("profiles").join("me").join("profile.json");
            paths.push(upper.to_string_lossy().to_uppercase());
        }
        // Named as changes too: no step may change them.
        let named: Vec<String> = paths.clone();
        let w = Workspace::with_profile(home.path(), &folders)
            .unwrap()
            .with_changes(&named);
        for path in &paths {
            assert!(w.check_read(path).is_some(), "{path} should be refused");
            assert!(w.check_write(path).is_some(), "{path} should be refused");
        }
        assert_eq!(w.check_read("app/src/main.rs"), None);

        // A worktree whose `.proofkin` links into the profile reads and writes nothing there.
        let worktree = tempfile::tempdir().unwrap();
        link_dir(&profile, &worktree.path().join(".proofkin"));
        let w = Workspace::with_profile(worktree.path(), &folders)
            .unwrap()
            .with_changes(&[".proofkin/profiles/me/profile.json".to_owned()]);
        for path in [".proofkin", ".proofkin/profiles/me/profile.json"] {
            assert!(w.check_read(path).is_some(), "{path} should be refused");
            assert!(w.check_write(path).is_some(), "{path} should be refused");
        }

        // A worktree in a `PROOFKIN_HOME` of its own, where Proofkin puts them, works on its own
        // files, its repository's plan conventions too.
        let inside = custom.join(".proofkin-worktrees").join("me").join("app");
        let conventions = ".proofkin/plan-conventions.md";
        write_files(&inside, &["src/main.rs", conventions]);
        let w = Workspace::with_profile(&inside, &folders).unwrap();
        assert_eq!(w.check_read("src/main.rs"), None);
        assert_eq!(w.check_write("src/main.rs"), None);
        assert_eq!(w.check_read(conventions), None);
        let key = custom
            .join("profiles")
            .join("me")
            .join("secrets")
            .join("key");
        assert!(w.check_read(&key.to_string_lossy()).is_some());

        // Every task's workspace refuses this machine's own `~/.proofkin`, by its path from the
        // home folder and as `~/.proofkin`, which the models' file tools read from the home
        // folder: from a workspace elsewhere too, whose own `~` folder would hold no profile.
        let mut tilde = vec![
            "~/.proofkin".to_owned(),
            "~/.proofkin/profiles/me/profile.json".to_owned(),
        ];
        if cfg!(windows) {
            tilde.push(r"~\.PROOFKIN\Profiles\me\profile.json".to_owned());
        }
        let (_ws, _outside, elsewhere) = setup();
        let mut workspaces = vec![elsewhere];
        if let Some(home) = std::env::home_dir().filter(|home| home.is_dir()) {
            let w = Workspace::new(&home).unwrap();
            let token = ".proofkin/profiles/me/profile.json";
            assert!(w.check_read(token).is_some(), "{token} should be refused");
            workspaces.push(w);
        }
        for w in workspaces {
            let w = w.with_changes(&tilde);
            for path in &tilde {
                assert!(w.check_read(path).is_some(), "{path} should be refused");
                assert!(w.check_write(path).is_some(), "{path} should be refused");
            }
        }
    }

    /// #2300: a task may change a file in its repository's `.proofkin/` only when its step names
    /// it as a file it changes, as the plan's overlap warnings count them: not one the step
    /// names after "Read first:", "Follow" or "see", nor one it doesn't name. Its patches the
    /// same, and a credential file stays refused even when named.
    #[test]
    fn a_step_may_change_the_proofkin_files_it_names_and_no_other() {
        let (ws, _outside, plain) = setup();
        write_files(
            ws.path(),
            &[".proofkin/plan-conventions.md", ".proofkin/skills/x.md"],
        );
        let step = "Add two items to .proofkin/plan-conventions.md and create \
                    .proofkin/skills/new.md. Read first: .proofkin/skills/x.md. Follow \
                    .proofkin/skills/y.md (see .proofkin/z.md).";
        let named: Vec<String> = crate::plan::waits::files_changed(step)
            .into_iter()
            .collect();
        let w = plain.clone().with_changes(&named);
        let mut changed = vec![
            ".proofkin/plan-conventions.md",
            ".proofkin/skills/new.md",
            "src/main.rs",
        ];
        let mut unnamed = vec![
            ".proofkin/skills/x.md",
            ".proofkin/skills/y.md",
            ".proofkin/z.md",
            ".proofkin/settings.json",
        ];
        if cfg!(windows) {
            changed.extend([
                r".proofkin\plan-conventions.md",
                r".Proofkin\Plan-Conventions.md",
            ]);
            unnamed.push(r".proofkin\skills\x.md");
        }
        for path in changed {
            assert_eq!(w.check_write(path), None, "{path} should be writable");
            let patch = format!("*** Update File: {path}\n@@\n-a\n+b\n");
            assert_eq!(w.check_patch(&patch), None, "{path}");
        }
        for path in unnamed {
            let why = w.check_write(path).unwrap_or_default();
            assert!(
                why.contains("only when its step names the file"),
                "{path}: {why}"
            );
            let patch = format!("*** Add File: {path}\n+x\n");
            assert!(w.check_patch(&patch).is_some(), "{path}");
            assert_eq!(w.check_read(path), None, "{path} is still readable");
        }
        // A step that names none, or a requester from before #2300, changes nothing there.
        let why = plain.check_write(".proofkin/plan-conventions.md");
        assert!(why.is_some_and(|why| why.contains("names the file")));
        let w = plain.with_changes(&[".proofkin/x.pem".to_owned()]);
        let why = w.check_write(".proofkin/x.pem").unwrap_or_default();
        assert!(why.ends_with("may contain credentials"), "{why}");
    }

    /// #2300: the plan check's rule for a file a step asks to change, wherever the step runs: a
    /// file in `.proofkin/` its task may change (its step names it), as any other file of its
    /// repository; a credential file, tool configuration that could run code, or a path out of
    /// its repository it may not, for the reason its task would be given.
    #[test]
    fn the_plan_check_learns_whether_a_task_may_change_a_file_its_step_names() {
        for path in [
            ".proofkin/plan-conventions.md",
            r".proofkin\skills\x.md",
            "./.proofkin/skills/new.md",
            "docs/../README.md",
        ] {
            assert_eq!(change_refusal(path), None, "{path}");
        }
        for (path, why) in [
            (".proofkin/x.pem", "may contain credentials"),
            (r".proofkin\.env", "may contain credentials"),
            (".proofkin/skills/id_rsa", "may contain credentials"),
            (".git/hooks/pre-commit", "could run code"),
            (r".vscode\tasks.json", "could run code"),
            (
                "../app/.proofkin/plan-conventions.md",
                "outside the workspace",
            ),
            (
                "/home/me/.proofkin/profiles/me/profile.json",
                "outside the workspace",
            ),
            (
                r"C:\Users\me\.proofkin\profile.json",
                "outside the workspace",
            ),
            (
                "~/.proofkin/profiles/me/profile.json",
                "outside the workspace",
            ),
        ] {
            let reason = change_refusal(path).unwrap_or_default();
            assert!(
                reason.starts_with(path) && reason.contains(why),
                "{path}: {reason}"
            );
        }
        let (_ws, _outside, w) = setup();
        for path in [".proofkin/x.pem", ".git/hooks/pre-commit"] {
            assert_eq!(change_refusal(path), w.check_write(path), "{path}");
        }
    }
}
