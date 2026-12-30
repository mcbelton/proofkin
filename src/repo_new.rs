//! New repository (#1155): creates a GitHub repository with a profile's account, seeds its
//! first commit from a starter (an empty one, or a service or web app for a stack, with its
//! checks and a CI workflow that runs them, optionally with the spec and design starters),
//! and links it as one of the profile's folders with the starter's checks.
//!
//! [`plan`] checks everything and says what would be made, and makes nothing: the web UI
//! and the CLI show it, and only once the owner confirms the name, the visibility and the
//! owner do they call [`create`].
//!
//! A new repository can also go to a worker: a digital worker of the owner's
//! ([`create_for_worker`]), or a connected worker that isn't one ([`create_on_peer`]), which
//! its own agent links when the owner's agent asks it ([`link_for_peer`]). [`anywhere`] picks
//! between them for any worker or squad, and says why one can't have it.

pub mod anywhere;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::github::GithubCredentials;
use crate::repo_access::RepoAccess;
use crate::tracker::GhApi;
use crate::{Access, EndpointId, Profile};

/// What a new repository starts from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Starter {
    /// A README, a .gitignore and the license chosen.
    #[default]
    Empty,
    /// A Node and TypeScript service.
    Node,
    /// A Python service.
    Python,
    /// A Go service.
    Go,
    /// A .NET API.
    Dotnet,
    /// A static web app.
    Static,
}

/// Every starter, as the web UI and `proofkin repo create --starter` list them.
pub const STARTERS: [Starter; 6] = [
    Starter::Empty,
    Starter::Node,
    Starter::Python,
    Starter::Go,
    Starter::Dotnet,
    Starter::Static,
];

/// The licenses the web UI offers (GitHub's keys); the CLI takes any key GitHub knows.
pub const LICENSES: [(&str, &str); 5] = [
    ("mit", "MIT"),
    ("apache-2.0", "Apache 2.0"),
    ("gpl-3.0", "GPL 3.0"),
    ("bsd-3-clause", "BSD 3-Clause"),
    ("mpl-2.0", "MPL 2.0"),
];

type Template = (&'static str, &'static str);

const EMPTY: &[Template] = &[(
    "gitignore",
    include_str!("../repo-starters/empty/gitignore"),
)];

const NODE: &[Template] = &[
    ("gitignore", include_str!("../repo-starters/node/gitignore")),
    ("ci.yml", include_str!("../repo-starters/node/ci.yml")),
    (
        "package.json",
        include_str!("../repo-starters/node/package.json"),
    ),
    (
        "tsconfig.json",
        include_str!("../repo-starters/node/tsconfig.json"),
    ),
    (
        "src/server.ts",
        include_str!("../repo-starters/node/src/server.ts"),
    ),
    (
        "src/server.test.ts",
        include_str!("../repo-starters/node/src/server.test.ts"),
    ),
];

const PYTHON: &[Template] = &[
    (
        "gitignore",
        include_str!("../repo-starters/python/gitignore"),
    ),
    ("ci.yml", include_str!("../repo-starters/python/ci.yml")),
    (
        "pyproject.toml",
        include_str!("../repo-starters/python/pyproject.toml"),
    ),
    (
        "app/__init__.py",
        include_str!("../repo-starters/python/app/__init__.py"),
    ),
    (
        "app/main.py",
        include_str!("../repo-starters/python/app/main.py"),
    ),
    (
        "tests/__init__.py",
        include_str!("../repo-starters/python/tests/__init__.py"),
    ),
    (
        "tests/test_main.py",
        include_str!("../repo-starters/python/tests/test_main.py"),
    ),
];

const GO: &[Template] = &[
    ("gitignore", include_str!("../repo-starters/go/gitignore")),
    ("ci.yml", include_str!("../repo-starters/go/ci.yml")),
    ("go.mod", include_str!("../repo-starters/go/go.mod")),
    ("main.go", include_str!("../repo-starters/go/main.go")),
    (
        "main_test.go",
        include_str!("../repo-starters/go/main_test.go"),
    ),
];

const DOTNET: &[Template] = &[
    (
        "gitignore",
        include_str!("../repo-starters/dotnet/gitignore"),
    ),
    ("ci.yml", include_str!("../repo-starters/dotnet/ci.yml")),
    (
        "src/Api/Api.csproj",
        include_str!("../repo-starters/dotnet/src/Api/Api.csproj"),
    ),
    (
        "src/Api/Program.cs",
        include_str!("../repo-starters/dotnet/src/Api/Program.cs"),
    ),
    (
        "src/Api/Greeting.cs",
        include_str!("../repo-starters/dotnet/src/Api/Greeting.cs"),
    ),
    (
        "tests/Api.Tests/Api.Tests.csproj",
        include_str!("../repo-starters/dotnet/tests/Api.Tests/Api.Tests.csproj"),
    ),
    (
        "tests/Api.Tests/GreetingTests.cs",
        include_str!("../repo-starters/dotnet/tests/Api.Tests/GreetingTests.cs"),
    ),
];

const STATIC: &[Template] = &[
    (
        "gitignore",
        include_str!("../repo-starters/static/gitignore"),
    ),
    ("ci.yml", include_str!("../repo-starters/static/ci.yml")),
    (
        "index.html",
        include_str!("../repo-starters/static/index.html"),
    ),
    (
        "styles.css",
        include_str!("../repo-starters/static/styles.css"),
    ),
    ("app.js", include_str!("../repo-starters/static/app.js")),
    (
        "package.json",
        include_str!("../repo-starters/static/package.json"),
    ),
    (
        "tests/app.test.mjs",
        include_str!("../repo-starters/static/tests/app.test.mjs"),
    ),
];

/// Where a starter's CI workflow goes in the new repository.
pub const CI_WORKFLOW: &str = ".github/workflows/ci.yml";

impl Starter {
    pub fn id(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Node => "node",
            Self::Python => "python",
            Self::Go => "go",
            Self::Dotnet => "dotnet",
            Self::Static => "static",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Node => "Node and TypeScript service",
            Self::Python => "Python service",
            Self::Go => "Go service",
            Self::Dotnet => ".NET API",
            Self::Static => "static web app",
        }
    }

    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim().to_ascii_lowercase();
        STARTERS
            .into_iter()
            .find(|s| s.id() == input)
            .ok_or_else(|| {
                anyhow!(
                    "there is no starter '{input}': pick one of {}",
                    STARTERS.map(Starter::id).join(", ")
                )
            })
    }

    /// The starter's checks, `test` and `lint`, as run on Windows (`windows`) or elsewhere.
    /// Its CI workflow runs them as they run elsewhere.
    pub fn checks_for(self, windows: bool) -> BTreeMap<String, String> {
        let python = if windows { "python" } else { "python3" };
        let (test, lint) = match self {
            Self::Empty => return BTreeMap::new(),
            Self::Node => (
                "npm install --no-audit --no-fund && npm test".to_owned(),
                "npm install --no-audit --no-fund && npm run lint".to_owned(),
            ),
            Self::Python => (
                format!("{python} -m unittest discover -s tests -t ."),
                format!("{python} -m compileall -q app tests"),
            ),
            Self::Go => ("go test ./...".to_owned(), "go vet ./...".to_owned()),
            Self::Dotnet => (
                "dotnet test tests/Api.Tests/Api.Tests.csproj".to_owned(),
                "dotnet build src/Api/Api.csproj -warnaserror".to_owned(),
            ),
            Self::Static => (
                "node --test tests/app.test.mjs".to_owned(),
                "node --check app.js".to_owned(),
            ),
        };
        BTreeMap::from([("test".to_owned(), test), ("lint".to_owned(), lint)])
    }

    /// The checks a folder linked on this machine runs.
    pub fn checks(self) -> BTreeMap<String, String> {
        self.checks_for(cfg!(windows))
    }

    fn templates(self) -> &'static [Template] {
        match self {
            Self::Empty => EMPTY,
            Self::Node => NODE,
            Self::Python => PYTHON,
            Self::Go => GO,
            Self::Dotnet => DOTNET,
            Self::Static => STATIC,
        }
    }

    /// How to run what it starts, for the README.
    fn run_text(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Node => {
                "```sh\nnpm install\nnpm run build\nnpm start\n```\n\nThen open \
                 http://localhost:3000/health (PORT sets the port).\n"
            }
            Self::Python => {
                "```sh\npython -m app.main\n```\n\nThen open http://127.0.0.1:8000/health \
                 (PORT sets the port). It needs Python 3.10 or later and nothing else.\n"
            }
            Self::Go => {
                "```sh\ngo run .\n```\n\nThen open http://localhost:8080/health (PORT sets \
                 the port).\n"
            }
            Self::Dotnet => {
                "```sh\ndotnet run --project src/Api\n```\n\nThen open /health at the address \
                 it prints. It needs the .NET 8 SDK.\n"
            }
            Self::Static => {
                "Open index.html in a browser, or serve the folder:\n\n```sh\npython -m \
                 http.server\n```\n"
            }
        }
    }

    /// Its files for repository `name` of `owner` on `host`, with their paths in the
    /// repository: the README comes apart (see [`readme`]).
    pub fn files(self, host: &str, owner: &str, name: &str) -> Vec<(String, String)> {
        let ci = self.checks_for(false);
        let package = package_name(name);
        let module = format!("{host}/{owner}/{name}").to_ascii_lowercase();
        self.templates()
            .iter()
            .map(|(path, text)| {
                let path = match *path {
                    "gitignore" => ".gitignore",
                    "ci.yml" => CI_WORKFLOW,
                    other => other,
                };
                let text = text
                    .replace("\r\n", "\n")
                    .replace("{{name}}", name)
                    .replace("{{package}}", &package)
                    .replace("{{module}}", &module)
                    .replace("{{test}}", ci.get("test").map_or("", String::as_str))
                    .replace("{{lint}}", ci.get("lint").map_or("", String::as_str));
                (path.to_owned(), text)
            })
            .collect()
    }
}

/// `name` as an npm or Python package name: lower case, other characters as `-`.
fn package_name(name: &str) -> String {
    let lower: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = lower.trim_matches('-');
    if trimmed.is_empty() {
        "app".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The README of repository `name` started from `starter`, with `checks`.
pub fn readme(
    name: &str,
    starter: Starter,
    checks: &BTreeMap<String, String>,
    spec: bool,
) -> String {
    let mut text = format!("# {name}\n\n");
    if starter == Starter::Empty {
        text.push_str("Started with Proofkin.\n");
    } else {
        text.push_str(&format!(
            "A {} started with Proofkin.\n\n## Run it\n\n{}\n## Checks\n\n",
            starter.label(),
            starter.run_text()
        ));
        for (check, command) in checks {
            text.push_str(&format!("- `{check}`: `{command}`\n"));
        }
        text.push_str(&format!(
            "\nCI ({CI_WORKFLOW}) runs them on every push to main and every pull request.\n"
        ));
    }
    if spec {
        text.push_str(
            "\n## Spec and design\n\nThe spec (spec/SPEC.md, spec/openapi.json), its prototype \
             (prototype/) and the design, review and readiness packages (design/, review/, \
             ready/) start from Proofkin's starters: Proofkin's built-in checks (spec:spec, \
             design:arch and the others) check them.\n",
        );
    }
    text
}

/// A new repository, as the owner asks for it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewRepo {
    /// Its name on GitHub.
    pub name: String,
    /// The account or organization that owns it (default: the profile's account).
    #[serde(default)]
    pub owner: Option<String>,
    /// Whether only its owner and those they invite see it.
    #[serde(default = "private_by_default")]
    pub private: bool,
    #[serde(default)]
    pub starter: Starter,
    /// A GitHub license key (`mit`, `apache-2.0`…), or none.
    #[serde(default)]
    pub license: Option<String>,
    /// Also the spec and design starters.
    #[serde(default)]
    pub spec: bool,
    /// The folder it is linked as (default: its name).
    #[serde(default)]
    pub folder: Option<String>,
}

fn private_by_default() -> bool {
    true
}

/// What [`create`] would make, checked: nothing is made yet.
#[derive(Debug, Clone, Serialize)]
pub struct Planned {
    /// `owner/name`.
    pub slug: String,
    pub owner: String,
    pub name: String,
    pub host: String,
    pub private: bool,
    pub visibility: &'static str,
    pub starter: Starter,
    pub starter_label: &'static str,
    pub license: Option<String>,
    pub spec: bool,
    /// The profile it is linked on, and as which folder.
    pub profile: String,
    pub folder: String,
    pub checks: BTreeMap<String, String>,
    /// The files of its first commit.
    pub files: Vec<String>,
    /// All of it in a sentence, to confirm.
    pub summary: String,
    #[serde(skip)]
    license_text: Option<String>,
    #[serde(skip)]
    login: String,
}

/// What [`create`] made.
#[derive(Debug, Clone, Serialize)]
pub struct Made {
    pub slug: String,
    /// Its page on GitHub.
    pub url: String,
    pub private: bool,
    pub starter: Starter,
    pub folder: String,
    pub branch: String,
    pub path: PathBuf,
    pub checks: BTreeMap<String, String>,
    pub files: Vec<String>,
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("name the repository");
    }
    if name.len() > 100
        || matches!(name, "." | "..")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    {
        bail!(
            "'{name}' isn't a repository name GitHub takes: use letters, digits, '-', '_' and \
             '.' (at most 100)"
        );
    }
    Ok(())
}

fn check_owner(owner: &str) -> Result<()> {
    if owner.is_empty()
        || owner.len() > 39
        || owner.starts_with('-')
        || !owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        bail!("'{owner}' isn't a GitHub account or organization name");
    }
    Ok(())
}

fn check_folder(folder: &str) -> Result<()> {
    crate::profile::validate_name(folder).map_err(|_| {
        anyhow!("a folder name may only use letters, digits, '-', '_' and '.' (at most 64)")
    })
}

fn check_license(key: &str) -> Result<()> {
    if key.is_empty()
        || key.len() > 40
        || !key
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-'))
    {
        bail!(
            "'{key}' isn't a license key: use GitHub's, such as {}",
            LICENSES.map(|(k, _)| k).join(", ")
        );
    }
    Ok(())
}

fn given(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn not_found(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains("HTTP 404")
}

/// Checks `new` for linking on `target` (the owner's profile or a digital worker of
/// theirs, which uses its owner's GitHub account) and says what [`create`] would make:
/// the name is free on GitHub and as a folder of `target`, and the license exists, and a work
/// repository (see [`crate::work_guard`]) is made for `target` only where its machine is
/// company-managed (#2311). Makes nothing.
pub async fn plan(target: &Profile, new: &NewRepo) -> Result<Planned> {
    let planned = plan_on(target, &target.name, new, Folders::Of(target)).await?;
    let repo = crate::repo_account::RepoRef {
        host: planned.host.clone(),
        slug: planned.slug.clone(),
    };
    crate::work_guard::check_clone(target, &repo, false)?;
    Ok(planned)
}

/// The folders a new repository's folder name must not be one of.
enum Folders<'a> {
    /// Those `profile` links or shares.
    Of(&'a Profile),
    /// Those a connected worker shares with the owner.
    Shared(&'a [String]),
}

impl Folders<'_> {
    /// Ok if worker `on` has no folder `folder` among these.
    fn free(&self, on: &str, folder: &str) -> Result<()> {
        match self {
            Self::Of(target) => {
                let repos = crate::github::RepoStore::load(&target.repos_path())?;
                if repos.repos.iter().any(|r| r.name == folder) {
                    bail!(
                        "a repository named '{folder}' is already linked: pick another folder name"
                    );
                }
                if target.shares()?.get(folder).is_some() {
                    bail!(
                        "'{}' already shares a folder named '{folder}': pick another folder name",
                        target.name
                    );
                }
            }
            Self::Shared(folders) => {
                if folders.iter().any(|f| f == folder) {
                    bail!(
                        "{on} already shares a folder named '{folder}': pick another folder name"
                    );
                }
            }
        }
        Ok(())
    }
}

/// [`plan`], made with `account`'s GitHub account and linked on `on` as a folder none of
/// `taken` is.
async fn plan_on(
    account: &Profile,
    on: &str,
    new: &NewRepo,
    taken: Folders<'_>,
) -> Result<Planned> {
    let name = new.name.trim().to_owned();
    check_name(&name)?;
    let creds = account.github()?;
    let owner = given(new.owner.as_deref()).unwrap_or_else(|| creds.user.clone());
    check_owner(&owner)?;
    let slug = format!("{owner}/{name}");
    if !crate::github::valid_repo_slug(&slug) {
        bail!("{slug} isn't a valid repository");
    }
    let folder = match given(new.folder.as_deref()) {
        Some(folder) => {
            check_folder(&folder)?;
            folder
        }
        None => crate::github::default_name(&slug)?,
    };
    taken.free(on, &folder)?;
    let license = given(new.license.as_deref()).map(|l| l.to_ascii_lowercase());
    if let Some(key) = &license {
        check_license(key)?;
    }
    let host = creds.host.clone();
    let login = creds.user.clone();
    let api = GhApi::new(creds);
    match api.rest("GET", &format!("repos/{slug}"), None).await {
        Ok(_) => bail!("{slug} already exists on {host}: pick another name"),
        Err(e) if not_found(&e) => {}
        Err(e) => return Err(e.context(format!("checking whether {slug} exists"))),
    }
    let license_text = match &license {
        None => None,
        Some(key) => {
            let answer = api
                .rest("GET", &format!("licenses/{key}"), None)
                .await
                .map_err(|e| {
                    if not_found(&e) {
                        anyhow!("GitHub has no license '{key}'")
                    } else {
                        e.context(format!("fetching the {key} license"))
                    }
                })?;
            let body = answer["body"]
                .as_str()
                .with_context(|| format!("GitHub sent no text for the {key} license"))?;
            Some(fill_license(body, &owner))
        }
    };
    let checks = new.starter.checks();
    let mut files: Vec<String> = vec!["README.md".to_owned()];
    files.extend(
        new.starter
            .files(&host, &owner, &name)
            .into_iter()
            .map(|(path, _)| path),
    );
    if license.is_some() {
        files.push("LICENSE".to_owned());
    }
    if new.spec {
        files.extend(
            crate::spec::starter(&name)
                .into_iter()
                .map(|(path, _)| path.to_owned()),
        );
        files.push("evidence/claims.json".to_owned());
        files.push("design/, review/ and ready/ (the design starter)".to_owned());
    }
    let visibility = if new.private { "private" } else { "public" };
    let mut planned = Planned {
        slug,
        owner,
        name,
        host,
        private: new.private,
        visibility,
        starter: new.starter,
        starter_label: new.starter.label(),
        license,
        spec: new.spec,
        profile: on.to_owned(),
        folder,
        checks,
        files,
        summary: String::new(),
        license_text,
        login,
    };
    planned.summary = planned.summary_on(on);
    Ok(planned)
}

impl Planned {
    /// All of it in a sentence, linked on `on` (a worker's name, or several).
    pub fn summary_on(&self, on: &str) -> String {
        let mut summary = format!(
            "Create the {} repository {} on {}, owned by {}, from the {} starter",
            self.visibility, self.slug, self.host, self.owner, self.starter_label
        );
        if let Some(key) = &self.license {
            summary.push_str(&format!(" with the {key} license"));
        }
        if self.spec {
            summary.push_str(", with the spec and design starters");
        }
        summary.push_str(&format!(", and link it as folder {} on {on}", self.folder));
        if self.checks.is_empty() {
            summary.push_str(" (no checks).");
        } else {
            summary.push_str(&format!(
                " with checks {}.",
                self.checks
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" and ")
            ));
        }
        summary
    }
}

/// GitHub's license text with its year and holder filled in.
fn fill_license(body: &str, holder: &str) -> String {
    use chrono::Datelike;
    let year = chrono::Utc::now().year().to_string();
    body.replace("[year]", &year)
        .replace("[yyyy]", &year)
        .replace("[fullname]", holder)
        .replace("[name of copyright owner]", holder)
}

/// A folder that goes away with it.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes the first commit's files into `dir`.
fn seed(dir: &Path, planned: &Planned) -> Result<()> {
    let mut files = planned
        .starter
        .files(&planned.host, &planned.owner, &planned.name);
    files.push((
        "README.md".to_owned(),
        readme(
            &planned.name,
            planned.starter,
            &planned.checks,
            planned.spec,
        ),
    ));
    if let Some(text) = &planned.license_text {
        files.push(("LICENSE".to_owned(), text.clone()));
    }
    for (path, text) in &files {
        let full = dir.join(path);
        std::fs::create_dir_all(full.parent().context("a file has no folder")?)?;
        std::fs::write(&full, text).with_context(|| format!("writing {path}"))?;
    }
    if planned.spec {
        crate::spec::init(dir, &planned.name, false)?;
        crate::design::init(dir, &planned.name, false)?;
    }
    Ok(())
}

/// Makes the repository [`plan`] describes (checked again first): creates it on GitHub,
/// pushes its first commit from the starter to `main`, and links it on `target` as its
/// folder with the starter's checks and `access`. With `owner` (for a digital worker's
/// folder), the folder takes pull request steps and `owner` gets full access to it.
pub async fn create(
    target: &Profile,
    new: &NewRepo,
    access: Access,
    owner: Option<EndpointId>,
) -> Result<Made> {
    let planned = plan(target, new).await?;
    let creds = target.github()?;
    let (slug, url) = make_on_github(&creds, &planned).await?;
    let (repo, _) = crate::github::link_url(
        target,
        &creds,
        &creds.url(&slug),
        &planned.host,
        &slug,
        Some(&planned.folder),
        access,
        planned.checks.clone(),
    )
    .await
    .with_context(|| {
        format!(
            "{slug} was created and seeded ({url}), but linking it failed: link it with \
             `proofkin repo link {slug}`"
        )
    })?;
    if let Some(owner) = owner {
        hand_to_owner(target, &repo.name, owner)?;
    }
    Ok(Made {
        slug,
        url,
        private: planned.private,
        starter: planned.starter,
        folder: repo.name,
        branch: repo.branch,
        path: repo.path,
        checks: planned.checks,
        files: planned.files,
    })
}

/// Creates `planned` on GitHub with `creds` and pushes its first commit from the starter to
/// `main`: its `owner/name` and its page.
async fn make_on_github(creds: &GithubCredentials, planned: &Planned) -> Result<(String, String)> {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("proofkin-new-repo-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&scratch.0)?;
    seed(&scratch.0, planned).context("writing the starter's files")?;
    let api = GhApi::new(creds.clone());
    let endpoint = if planned.owner.eq_ignore_ascii_case(&planned.login) {
        "user/repos".to_owned()
    } else {
        format!("orgs/{}/repos", planned.owner)
    };
    let body = json!({
        "name": planned.name,
        "private": planned.private,
        "auto_init": false,
    });
    let answer: Value = api
        .rest("POST", &endpoint, Some(&body))
        .await
        .with_context(|| format!("creating {} on GitHub", planned.slug))?;
    let slug = answer["full_name"]
        .as_str()
        .unwrap_or(&planned.slug)
        .to_owned();
    let url = answer["html_url"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://{}/{slug}", planned.host));
    let message = format!(
        "Start {} from the {} starter",
        planned.name,
        planned.starter.label()
    );
    creds
        .push_first_commit(&scratch.0, &creds.url(&slug), &message)
        .await
        .with_context(|| {
            format!("{slug} was created on GitHub ({url}), but its first commit wasn't pushed")
        })?;
    Ok((slug, url))
}

/// Readies folder `folder`, a repository just linked on digital worker `worker`, for its
/// owner `owner`: it takes pull request steps, and the owner gets full access to it, so a
/// flow from an idea or a plan can do its work there.
pub(crate) fn hand_to_owner(worker: &Profile, folder: &str, owner: EndpointId) -> Result<()> {
    worker.update_shares(|shares| shares.set_pull_requests(folder, true, false))?;
    worker.update_trust(|trust| {
        if let Some(entry) = trust.peers.iter_mut().find(|p| p.id == owner) {
            if !entry.shares.iter().any(|s| s == folder) {
                entry.shares.push(folder.to_owned());
            }
            entry.access = Access::Full;
        }
        Ok(())
    })?;
    Ok(())
}

/// Makes `new` for `owner`'s digital worker `worker` (as [`create`]): the worker's folder
/// takes pull request steps and the owner, `owner_id`, gets full access to it, so a flow
/// from an idea (#1047) can do its work there. Returns the worker too.
pub async fn create_for_worker(
    owner: &Profile,
    owner_id: EndpointId,
    worker: &str,
    new: &NewRepo,
) -> Result<(Profile, Made)> {
    let profile = crate::workers::worker_of(owner, worker).map_err(|_| {
        anyhow!(
            "a new repository is made for a digital worker of yours, and '{worker}' isn't one: \
             link the repository on its agent and pick its folder"
        )
    })?;
    let folder = given(new.folder.as_deref()).unwrap_or_else(|| new.name.trim().to_owned());
    if crate::workers::folders(&profile).contains(&folder) {
        bail!("{worker} already shares a folder '{folder}': pick it, or name another repository");
    }
    let made = create(&profile, new, Access::Full, Some(owner_id)).await?;
    Ok((profile, made))
}

/// Links `made`, a repository already made on GitHub on `host` for another worker, on
/// `owner_id`'s digital worker `worker` too, as [`create_for_worker`] links one: as folder
/// `made.folder` with its starter's checks, taking pull request steps, with full access for
/// the owner.
pub async fn link_for_worker(
    worker: &Profile,
    owner_id: EndpointId,
    host: &str,
    made: &Made,
) -> Result<()> {
    if crate::workers::folders(worker).contains(&made.folder) {
        bail!(
            "{} already shares a folder '{}': pick another name",
            worker.name,
            made.folder
        );
    }
    let creds = worker.github()?;
    let (repo, _) = crate::github::link_url(
        worker,
        &creds,
        &creds.url(&made.slug),
        host,
        &made.slug,
        Some(&made.folder),
        Access::Full,
        made.starter.checks(),
    )
    .await
    .with_context(|| format!("{} couldn't clone {}", worker.name, made.slug))?;
    hand_to_owner(worker, &repo.name, owner_id)
}

/// What the owner's agent asks a connected worker that isn't a digital worker of theirs to
/// link (see [`link_for_peer`]): a repository just made on GitHub, as folder `folder` with
/// `starter`'s checks, as the worker runs them (the requester sends no commands). With
/// `check`, the worker only says whether it could, and changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkAsk {
    pub host: String,
    /// `owner/name`.
    pub slug: String,
    pub folder: String,
    #[serde(default)]
    pub starter: Starter,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub check: bool,
}

/// What a connected worker linked for a [`LinkAsk`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linked {
    pub folder: String,
    pub branch: String,
    /// The checks its folder runs, with the worker's commands.
    #[serde(default)]
    pub checks: BTreeMap<String, String>,
    /// The access the requester gets to the folder.
    pub access: Access,
}

/// A connected worker's answer to a [`LinkAsk`]: what it linked (nothing for a check), or why
/// it didn't.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked: Option<Linked>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl LinkAnswer {
    pub fn refused(why: impl Into<String>) -> Self {
        Self {
            linked: None,
            error: Some(why.into()),
        }
    }

    pub fn into_result(self) -> Result<Option<Linked>> {
        match self.error {
            Some(why) => Err(anyhow!(why)),
            None => Ok(self.linked),
        }
    }
}

/// Whether `worker`, a connected worker's own profile, can link `ask` for its allowlisted
/// peer `requester`: it is signed in to GitHub on the repository's host, `requester` may
/// delegate tasks to it, the folder name is free, and a work repository (see
/// [`crate::work_guard`]) only where its machine is company-managed (#2311). When
/// `repo_access` checks other people's peers' GitHub access (#1207) and `requester` isn't the
/// owner's own, `requester` must also have proven a GitHub account on the repository's host,
/// and, to link (not for `ask.check`, which [`create_on_peer`] asks before the repository is
/// made), that account must read the repository as GitHub says: that check is recorded, and Ok
/// says whether the account can only read it (then `requester` gets the folder read-only,
/// without pull request steps). Changes nothing else.
pub async fn check_link(
    worker: &Profile,
    repo_access: Option<&RepoAccess>,
    requester: &EndpointId,
    ask: &LinkAsk,
) -> Result<(GithubCredentials, bool)> {
    if !crate::github::valid_repo_slug(&ask.slug) {
        bail!("'{}' isn't a GitHub repository", ask.slug);
    }
    check_folder(&ask.folder)?;
    let repo = crate::repo_account::RepoRef {
        host: ask.host.clone(),
        slug: ask.slug.clone(),
    };
    crate::work_guard::check_clone(worker, &repo, false)?;
    let account = match worker.github() {
        Ok(creds) => creds.with_token().await,
        Err(e) => Err(e),
    };
    let creds = account.map_err(|e| {
        anyhow!(
            "{} isn't signed in to GitHub, so it can't clone {}: {e:#}",
            worker.name,
            ask.slug
        )
    })?;
    if !creds.host.eq_ignore_ascii_case(&ask.host) {
        bail!(
            "{} is signed in to GitHub on {}, not on {}",
            worker.name,
            creds.host,
            ask.host
        );
    }
    let trust = worker.trust()?;
    let peer = trust
        .get(requester)
        .with_context(|| format!("you aren't on {}'s allowlist", worker.name))?;
    if !peer.can_delegate {
        bail!(
            "{} doesn't let you delegate tasks to it, so a folder there would be of no use",
            worker.name
        );
    }
    let folder = &ask.folder;
    let linked = crate::github::RepoStore::load(&worker.repos_path())?
        .repos
        .iter()
        .any(|r| &r.name == folder);
    if linked || worker.shares()?.get(folder).is_some() {
        bail!(
            "{} already has a folder '{folder}': pick another folder name",
            worker.name
        );
    }
    let Some(repo_access) = repo_access.filter(|a| !a.owns(&trust, requester)) else {
        return Ok((creds, false));
    };
    let repo = crate::github::Repo {
        name: folder.clone(),
        slug: ask.slug.clone(),
        host: ask.host.clone(),
        path: PathBuf::new(),
        branch: String::new(),
    };
    if ask.check {
        repo_access
            .check_account(&trust, &peer.id, &peer.name, folder, &repo)
            .map_err(anyhow::Error::msg)?;
        return Ok((creds, false));
    }
    let read_only = repo_access
        .check_folder(&trust, &peer.id, &peer.name, folder, &repo)
        .await
        .map_err(anyhow::Error::msg)?;
    Ok((creds, read_only.is_some()))
}

/// Links `ask` on `worker`, a connected worker's own profile, for its allowlisted peer
/// `requester` (whom its agent lets control it), once [`check_link`] passes for it as a
/// link: clones the repository with the worker's GitHub account as folder `ask.folder` with
/// full access, the starter's checks and pull request steps, and grants the folder to
/// `requester` at the access its allowlist gives it, at most read-only when its GitHub
/// account can only read the repository (unlike [`hand_to_owner`], which gives a digital
/// worker's owner full access). Returns what it linked, and the worker's shared folders now.
pub async fn link_for_peer(
    worker: &Profile,
    repo_access: Option<&RepoAccess>,
    requester: &EndpointId,
    ask: &LinkAsk,
) -> Result<(Linked, crate::shares::ShareStore)> {
    // Checked as a link whatever `ask.check` says, so nothing is cloned unchecked.
    let ask = &LinkAsk {
        check: false,
        ..ask.clone()
    };
    let (creds, read_only) = check_link(worker, repo_access, requester, ask).await?;
    let checks = ask.starter.checks();
    let (repo, _) = crate::github::link_url(
        worker,
        &creds,
        &creds.url(&ask.slug),
        &creds.host,
        &ask.slug,
        Some(&ask.folder),
        Access::Full,
        checks.clone(),
    )
    .await
    .with_context(|| format!("{} couldn't clone {}", worker.name, ask.slug))?;
    let (_, shares) =
        worker.update_shares(|shares| shares.set_pull_requests(&repo.name, true, false))?;
    let (access, _) = worker.update_trust(|trust| {
        let entry = trust
            .peers
            .iter_mut()
            .find(|p| &p.id == requester)
            .context("you left its allowlist")?;
        if !entry.shares.iter().any(|s| s == &repo.name) {
            entry.shares.push(repo.name.clone());
        }
        Ok(entry.access)
    })?;
    // An account that can only read gets the folder read-only: the recorded check keeps it so.
    let access = if read_only {
        access.min(Access::ReadOnly)
    } else {
        access
    };
    let linked = Linked {
        folder: repo.name,
        branch: repo.branch,
        checks,
        access,
    };
    Ok((linked, shares))
}

/// Sends a connected worker a [`LinkAsk`] (see [`create_on_peer`]): what it linked (none
/// for a check), or why it didn't.
#[async_trait::async_trait]
pub trait LinkOnPeer: Send + Sync {
    async fn link(&self, ask: LinkAsk) -> Result<Option<Linked>>;
}

/// [`plan`] for `peer`, a connected worker that links a new repository for the owner (see
/// [`create_on_peer`]): made with `owner`'s GitHub account, and linked on `peer` by a folder
/// name none of `folders` (those it shares with the owner) has. Makes nothing.
pub async fn plan_on_peer(
    owner: &Profile,
    peer: &str,
    folders: &[String],
    new: &NewRepo,
) -> Result<Planned> {
    plan_on(owner, peer, new, Folders::Shared(folders)).await
}

/// Makes `new` with `owner`'s GitHub account (as [`create`]) for `peer`, a connected worker
/// that isn't a digital worker of theirs, which links it as its folder: `link` sends `peer`
/// a [`LinkAsk`] and gives what it linked. `peer` is asked first whether it could, so a
/// refusal makes nothing.
pub async fn create_on_peer(
    owner: &Profile,
    peer: &str,
    folders: &[String],
    new: &NewRepo,
    link: &dyn LinkOnPeer,
) -> Result<Made> {
    let planned = plan_on_peer(owner, peer, folders, new).await?;
    let mut ask = LinkAsk {
        host: planned.host.clone(),
        slug: planned.slug.clone(),
        folder: planned.folder.clone(),
        starter: planned.starter,
        check: true,
    };
    link.link(ask.clone()).await?;
    let creds = owner.github()?;
    let (slug, url) = make_on_github(&creds, &planned).await?;
    ask.slug = slug.clone();
    ask.check = false;
    let linked = link
        .link(ask)
        .await
        .and_then(|linked| linked.with_context(|| format!("{peer} said it linked nothing")));
    let linked = linked.with_context(|| {
        format!(
            "{slug} was created and seeded ({url}), but {peer} didn't link it: link it on its \
             agent with `proofkin repo link {slug} --as {}`",
            planned.folder
        )
    })?;
    Ok(Made {
        slug,
        url,
        private: planned.private,
        starter: planned.starter,
        folder: linked.folder,
        branch: linked.branch,
        // The clone is on the peer's machine.
        path: PathBuf::new(),
        checks: linked.checks,
        files: planned.files,
    })
}

/// What to tell the owner about `made`, linked on `on`.
pub fn made_text(made: &Made, on: &str) -> String {
    let visibility = if made.private { "private" } else { "public" };
    let checks = if made.checks.is_empty() {
        "no checks".to_owned()
    } else {
        format!(
            "checks {}",
            made.checks
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(" and ")
        )
    };
    format!(
        "Created the {visibility} repository {} ({}) from the {} starter, linked as folder {} \
         on {on} with {checks}.",
        made.slug,
        made.url,
        made.starter.label(),
        made.folder
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each stack starter has the checks `test` and `lint`, and its CI workflow runs both
    /// as they run on Linux; every placeholder is filled in.
    #[test]
    fn each_stack_starter_runs_its_checks_in_ci() {
        for starter in STARTERS {
            let files = starter.files("github.com", "octo", "Shop.App");
            assert!(files.iter().any(|(p, _)| p == ".gitignore"), "{starter:?}");
            for (path, text) in &files {
                assert!(
                    !text.contains("{{"),
                    "{starter:?} {path} keeps a placeholder"
                );
                assert!(!text.contains('\r'), "{starter:?} {path} has CRLF");
            }
            let ci = files.iter().find(|(p, _)| p == CI_WORKFLOW);
            if starter == Starter::Empty {
                assert!(starter.checks().is_empty());
                assert!(ci.is_none(), "the empty starter has no CI");
                continue;
            }
            let (_, ci) = ci.unwrap_or_else(|| panic!("{starter:?} has no CI workflow"));
            let checks = starter.checks_for(false);
            assert_eq!(
                checks.keys().map(String::as_str).collect::<Vec<_>>(),
                ["lint", "test"],
                "{starter:?}"
            );
            for command in checks.values() {
                assert!(
                    ci.contains(&format!("run: {command}\n")),
                    "{starter:?}'s CI doesn't run {command}"
                );
            }
            assert!(ci.contains("pull_request"), "{starter:?}");
            let readme = readme("Shop.App", starter, &starter.checks(), false);
            assert!(readme.contains(starter.label()) && readme.contains("`test`"));
        }
        let go = Starter::Go.files("github.com", "Octo", "Shop");
        assert!(
            go.iter()
                .any(|(p, t)| p == "go.mod" && t.starts_with("module github.com/octo/shop\n"))
        );
        let node = Starter::Node.files("github.com", "octo", "Shop.App");
        assert!(
            node.iter()
                .any(|(p, t)| p == "package.json" && t.contains("\"name\": \"shop-app\""))
        );
        assert_eq!(Starter::parse(" DotNet ").unwrap(), Starter::Dotnet);
        let unknown = Starter::parse("rust").unwrap_err().to_string();
        assert!(
            unknown.contains("empty, node, python, go, dotnet, static"),
            "{unknown}"
        );
    }

    /// Names GitHub wouldn't take, owners that aren't account names and license keys that
    /// aren't GitHub's are refused before GitHub is asked anything.
    #[test]
    fn a_new_repository_needs_a_valid_name_owner_and_license() {
        for ok in ["shop", "shop.app", "Shop_App-2"] {
            check_name(ok).unwrap();
        }
        for bad in ["", ".", "..", "my shop", "shop/app", &"x".repeat(101)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        check_owner("octo-org").unwrap();
        for bad in ["", "-octo", "octo_org", "octo/org"] {
            assert!(check_owner(bad).is_err(), "{bad:?}");
        }
        check_license("apache-2.0").unwrap();
        for bad in ["", "MIT", "../etc", "mit license"] {
            assert!(check_license(bad).is_err(), "{bad:?}");
        }
        let text = fill_license("Copyright (c) [year] [fullname]", "octo");
        assert!(
            text.starts_with("Copyright (c) 20") && text.ends_with(" octo"),
            "{text}"
        );
    }
}
