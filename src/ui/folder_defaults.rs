//! What the web UI needs to fill in a folder's defaults, as New from an idea does (#2551): the
//! `squad:`, `verify:` and `checks:` of the plan conventions of its repository, read as the plan
//! check reads them ([`Linked::of`]), and the built-in checks every folder's Test and Lint
//! fields accept ([`crate::spec::is_built_in`]). A folder's own checks are its shared folder's
//! `checks`, which the page already has.

use serde_json::{Value, json};

use crate::plan::conventions::{Conventions, Linked};
use crate::shares::ShareInfo;

/// The conventions a peer's folder `share` follows, as the planner finds a step's: those of
/// the linked repository its folder is a clone of, else of the linked repository of its name.
fn of_share<'a>(linked: &'a Linked, share: &ShareInfo) -> Option<&'a Conventions> {
    let found = match share.repo_parts() {
        Some((_, slug)) => linked
            .repos
            .iter()
            .find(|r| r.repo.eq_ignore_ascii_case(slug)),
        None => linked.repos.iter().find(|r| r.folder == share.name),
    };
    found.map(|r| &r.conventions)
}

/// What a folder's steps get from `conventions`: the squad they run on (`squad`, none: the one
/// picked), the checks each model step runs (`verify`) and where checks run (`checks`: local,
/// ci or auto; none: the profile's setting).
pub(super) fn conventions_json(conventions: &Conventions) -> Value {
    json!({
        "squad": conventions.squad,
        "verify": conventions.verify,
        "checks": conventions.checks.map(|c| c.as_str()),
    })
}

/// A peer's shared folders as the page shows them, each with `conventions` (see
/// [`conventions_json`]) when its repository keeps plan conventions.
pub(super) fn peer_shares_json(shares: &[ShareInfo], linked: &Linked) -> Value {
    shares
        .iter()
        .map(|share| {
            let mut v = json!(share);
            if let Some(conventions) = of_share(linked, share) {
                v["conventions"] = conventions_json(conventions);
            }
            v
        })
        .collect()
}

/// The built-in checks, each with what it does: every one is a check a folder's Test and Lint
/// fields accept, as the idea check takes them (see [`crate::spec::is_built_in`]).
pub(super) fn builtin_checks_json() -> Value {
    crate::spec::BUILT_IN_CHECKS
        .iter()
        .map(|name| json!({ "name": name, "about": crate::spec::about(name) }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::{Repo, RepoStore};

    fn linked_repo(dir: &std::path::Path, folder: &str, slug: &str) -> Repo {
        Repo {
            name: folder.into(),
            slug: slug.into(),
            host: "github.com".into(),
            path: dir.to_path_buf(),
            branch: "main".into(),
        }
    }

    fn share(name: &str, repo: Option<&str>) -> ShareInfo {
        ShareInfo {
            name: name.into(),
            repo: repo.map(Into::into),
            checks: vec!["test".into(), "lint".into()],
            ..ShareInfo::default()
        }
    }

    fn write_conventions(dir: &std::path::Path, text: &str) {
        let file = dir.join(crate::plan::conventions::FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    #[test]
    fn a_folder_whose_repository_keeps_conventions_gets_their_squad_verify_and_checks() {
        let app = tempfile::tempdir().unwrap();
        write_conventions(
            app.path(),
            "---\nsquad: devboxes\nchecks: ci\nverify: fmt, clippy\nwait: overlapping\n---\n\
             - One area a step.\n",
        );
        let only_squad = tempfile::tempdir().unwrap();
        write_conventions(only_squad.path(), "---\nsquad: builders\n---\n");
        let linked = Linked::load(&RepoStore {
            repos: vec![
                linked_repo(app.path(), "app", "acme/app"),
                linked_repo(only_squad.path(), "tools", "acme/tools"),
            ],
        });
        // A peer's clone of acme/app under another folder name, one of acme/tools with no
        // repository of its own said, matched by its name, and one of acme/app in other case.
        let shares = [
            share("work", Some("acme/app")),
            share("tools", None),
            share("upper", Some("github.com/Acme/App")),
        ];
        let json = peer_shares_json(&shares, &linked);

        let app_defaults = json!({
            "squad": "devboxes",
            "verify": ["fmt", "clippy"],
            "checks": "ci",
        });
        assert_eq!(json[0]["conventions"], app_defaults, "{json}");
        assert_eq!(
            json[1]["conventions"],
            json!({ "squad": "builders", "verify": [], "checks": null }),
            "{json}"
        );
        assert_eq!(json[2]["conventions"], app_defaults, "{json}");
        // The shared folder's own fields are kept as they are, its own checks among them.
        assert_eq!(json[0]["name"], "work");
        assert_eq!(json[0]["repo"], "acme/app");
        assert_eq!(json[0]["checks"], json!(["test", "lint"]));
    }

    #[test]
    fn a_folder_without_conventions_gets_none_and_keeps_its_own_fields() {
        let bare = tempfile::tempdir().unwrap();
        let broken = tempfile::tempdir().unwrap();
        write_conventions(broken.path(), "---\nchecks: sometimes\n---\n");
        let linked = Linked::load(&RepoStore {
            repos: vec![
                linked_repo(bare.path(), "bare", "acme/bare"),
                linked_repo(broken.path(), "broken", "acme/broken"),
            ],
        });
        // A linked repository with no conventions file, one whose file the planner leaves out,
        // a repository not linked here, and a folder of no repository.
        let shares = [
            share("bare", Some("acme/bare")),
            share("broken", Some("acme/broken")),
            share("elsewhere", Some("acme/elsewhere")),
            share("notes", None),
        ];
        let json = peer_shares_json(&shares, &linked);

        for (n, folder) in shares.iter().enumerate() {
            assert!(
                json[n].get("conventions").is_none(),
                "{}: {json}",
                folder.name
            );
            assert_eq!(json[n], json!(folder), "{}", folder.name);
        }
    }

    #[test]
    fn the_built_in_checks_listed_are_those_the_test_and_lint_fields_accept() {
        let listed = builtin_checks_json();
        let names: Vec<&str> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&crate::spec::CHANGED), "{names:?}");
        assert!(names.contains(&crate::spec::DEPS), "{names:?}");
        assert!(
            names.iter().all(|n| crate::spec::is_built_in(n)),
            "{names:?}"
        );
        assert_eq!(names.len(), crate::spec::BUILT_IN_CHECKS.len());
        for check in listed.as_array().unwrap() {
            assert!(
                check["about"].as_str().is_some_and(|a| !a.is_empty()),
                "{check}"
            );
        }
    }
}
