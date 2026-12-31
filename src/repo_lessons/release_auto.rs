//! Automatic releases (#3615), kept with each linked repository's merge settings.

use std::num::NonZeroU32;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Deserializer, Serialize};

use super::{By, Store, audit_repo, try_audit_repo};
use crate::Profile;
use crate::audit::AuditLog;
use crate::evidence::sha256_hex;
use crate::github::Repo;
use crate::profile::MODEL_SHELL_VAR;
use crate::release_publish::{Gate, Role, is_known, is_protected, remember, role_for};
use crate::schedule::When;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    After(NonZeroU32),
    #[default]
    AfterSet,
    /// As soon as a P0 or P1 item merges.
    Urgent,
    /// A plan schedule in the boss's local time.
    Schedule(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub enabled: bool,
    pub trigger: Trigger,
    /// The workflows whose latest attempt has to pass on a release's merge commit. Empty means
    /// follow the default branch's protection rules, not skip checks.
    pub workflows: Vec<String>,
}

impl Settings {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn read(profile: &Profile, repo: &Repo) -> Result<Self> {
        Ok(Store::read(&profile.dir, repo)?.release_auto)
    }
}

/// The owner's permission to release one protected repository (#4742). Only [`Change`] writes
/// it, in this profile's own state: nothing restored, shared or read from a repository does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permission {
    /// GitHub's id of the repository on `host`: the two say what the permission is for.
    pub id: u64,
    pub host: String,
    /// The name GitHub gave it then: under another one, its owner has to allow it again.
    pub repo: String,
    pub by: String,
    pub by_id: String,
    pub at_ms: u64,
}

impl Permission {
    pub fn read(profile: &Profile, repo: &Repo) -> Result<Option<Self>> {
        Ok(Store::read(&profile.dir, repo)?.release_permission)
    }

    /// Whether it is for repository `id` on `host`, as GitHub answers now.
    pub fn covers(&self, host: &str, id: u64) -> bool {
        self.id == id && self.host.eq_ignore_ascii_case(host)
    }

    fn new(repo: &Repo, role: &Role, by: &By) -> Self {
        Self {
            id: role.id,
            host: repo.host.clone(),
            repo: role.repo.clone(),
            by: by.name.clone(),
            by_id: by.id.clone(),
            at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        }
    }
}

/// What the audit log says when a permission is taken back.
const REFUSED: &str = "refused again";

/// How each audit entry about a permission begins.
fn audited(p: &Permission, did: &str) -> String {
    format!(
        "releases of the protected repository {} ({} repository {}) {did}",
        p.repo, p.host, p.id
    )
}

/// Says in the audit log that `permission` is in use when no entry there says who gave it: it
/// was written into the profile's file, not allowed as [`Change`] does. Fails, so that it isn't
/// used, while the log can't be read or written.
pub(crate) fn audit_use(profile: &Profile, repo: &Repo, permission: &Permission) -> Result<()> {
    let about = serde_json::to_string(permission)?;
    let last = AuditLog::last_about(&profile.audit_path(), &sha256_hex(about.as_bytes()))
        .context("reading the audit log for who allowed these releases")?;
    let taken_back = audited(permission, REFUSED);
    if last.is_some_and(|entry| !entry.origin.unwrap_or_default().starts_with(&taken_back)) {
        return Ok(());
    }
    let by = By {
        name: profile.name.clone(),
        id: profile.identity()?.public().to_string(),
    };
    let did = format!(
        "are in use, although this log doesn't say that anyone allowed them: the profile's file \
         names {}",
        permission.by
    );
    try_audit_repo(profile, repo, &by, &about, audited(permission, &did))
}

/// Refuses what only this boss's owner may do, in a shell or a check of a model.
pub(crate) fn owners_own(what: &str) -> Result<()> {
    ensure!(
        std::env::var_os(MODEL_SHELL_VAR).is_none(),
        "only this boss's owner may {what}, not a model's shell or a check: run this command \
         yourself in a terminal"
    );
    Ok(())
}

/// Refuses to `what` (pause or resume) a protected repository's release in a model's shell or a
/// check: a resume can start one, or pass one whose fix isn't in.
pub fn check_pause(profile: &Profile, repo: &Repo, what: &str) -> Result<()> {
    if Shown::read(profile, repo)?.protected {
        owners_own(&format!("{what} a release of a protected repository"))?;
    }
    Ok(())
}

/// Where the automatic release of `repo` is and what it waits for, as the command shows it:
/// nothing while its releases are off, unless one stopped midway.
pub fn status(profile: &Profile, repo: &Repo) -> Result<Option<String>> {
    super::release_flow::status(profile, repo)
}

/// The settings as the command and the web UI show them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Shown {
    #[serde(flatten)]
    pub settings: Settings,
    /// By its linked name, or by a permission kept for it: this doesn't ask GitHub.
    pub protected: bool,
    pub protected_allowed: bool,
    pub protected_by: Option<String>,
    /// Unix time in milliseconds.
    pub protected_at: Option<u64>,
}

impl Shown {
    pub fn read(profile: &Profile, repo: &Repo) -> Result<Self> {
        let store = Store::read(&profile.dir, repo)?;
        let permission = store.release_permission;
        Ok(Self {
            settings: store.release_auto,
            protected: is_protected(&repo.slug) || permission.is_some(),
            protected_allowed: permission.is_some(),
            protected_at: permission.as_ref().map(|p| p.at_ms),
            protected_by: permission.map(|p| p.by),
        })
    }
}

/// Only the fields the owner supplied change, under the repository store's lock.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(default, deserialize_with = "supplied")]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "supplied")]
    pub trigger: Option<Trigger>,
    #[serde(default, deserialize_with = "supplied")]
    pub workflows: Option<Vec<String>>,
    /// Lifts the refusal of a protected repository, or puts it back and turns its flow off.
    /// Lifting needs `enabled` in the same change and what [`Change::role`] answers.
    #[serde(default, deserialize_with = "supplied")]
    pub allow_protected: Option<bool>,
}

// An omitted field keeps its old value; an explicit null is not a valid setting.
fn supplied<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// Whether the automatic flow may go on in `repo` now, and the gate for its writes.
pub(crate) fn check_repo<'a>(profile: &'a Profile, repo: &Repo) -> Result<Gate<'a>> {
    check_host(repo)?;
    let gate = Gate::of(profile, repo)?;
    gate.check(&repo.slug)?;
    Ok(gate)
}

/// Checking the assets and deploying read github.com itself: a release on another host
/// would stop after it was published.
fn check_host(repo: &Repo) -> Result<()> {
    ensure!(
        repo.host.eq_ignore_ascii_case("github.com"),
        "automatic releases need a repository on github.com, not {}",
        repo.host
    );
    Ok(())
}

/// Whether `role` lets its owner lift the refusal of `repo`, by the name and id GitHub returned.
/// Its flow reads and writes by the linked name, so an old name or an alias isn't enough.
fn check_role(profile: &Profile, repo: &Repo, role: &Role) -> Result<()> {
    ensure!(
        is_protected(&repo.slug)
            || is_protected(&role.repo)
            || is_known(profile, &repo.host, role.id)?,
        "{} isn't a protected repository: turn its automatic releases on without allowing that",
        role.repo
    );
    ensure!(
        role.allowed,
        "the GitHub account this profile uses for {} has neither the admin nor the maintain \
         role there",
        role.repo
    );
    ensure!(
        role.repo.eq_ignore_ascii_case(&repo.slug),
        "GitHub's name for {} is {} now, and the automatic releases need the repository linked \
         under it: link {1} (proofkin repo link), then allow its releases there",
        repo.slug,
        role.repo
    );
    Ok(())
}

impl Change {
    fn check_lift(&self) -> Result<()> {
        ensure!(
            self.enabled == Some(true),
            "a protected repository is allowed only while turning its automatic releases on"
        );
        Ok(())
    }

    /// Whether only the boss's owner may make it: any change to a protected repository but
    /// turning its releases off, since a trigger or a workflow can start or pass a release too.
    pub fn needs_owner(&self, profile: &Profile, repo: &Repo) -> Result<bool> {
        let shown = Shown::read(profile, repo)?;
        let now = shown.settings;
        let only_off = self.enabled == Some(false)
            && self.trigger.as_ref().is_none_or(|t| *t == now.trigger)
            && self.workflows.as_ref().is_none_or(|w| *w == now.workflows);
        Ok(self.allow_protected.is_some() || (shown.protected && !only_off))
    }

    /// The role on GitHub that a change lifting the refusal needs, checked. `None` for any
    /// other change, which asks GitHub nothing. One that [`Self::needs_owner`] is refused in a
    /// model's shell or a check.
    pub async fn role(&self, profile: &Profile, repo: &Repo) -> Result<Option<Role>> {
        if self.needs_owner(profile, repo)? {
            owners_own("change the releases of a protected repository")?;
        }
        if self.allow_protected != Some(true) {
            return Ok(None);
        }
        self.check_lift()?;
        check_host(repo)?;
        let role = role_for(profile, repo).await?;
        check_role(profile, repo, &role)?;
        Ok(Some(role))
    }

    pub fn save(self, profile: &Profile, repo: &Repo, by: &By, from: &str) -> Result<Settings> {
        self.save_with(None, profile, repo, by, from)
    }

    /// Saves the change. One that lifts the refusal needs what [`Self::role`] answered.
    pub fn save_with(
        self,
        role: Option<&Role>,
        profile: &Profile,
        repo: &Repo,
        by: &By,
        from: &str,
    ) -> Result<Settings> {
        ensure!(
            self != Self::default(),
            "say enabled, trigger, workflows or allow_protected"
        );
        let role = if self.allow_protected == Some(true) {
            self.check_lift()?;
            Some(role.context("the GitHub account's role wasn't checked")?)
        } else {
            None
        };
        if self.enabled == Some(true) {
            check_host(repo)?;
        }
        if let Some(Trigger::Schedule(when)) = &self.trigger {
            When::parse(when)?;
        }
        if let Some(names) = &self.workflows {
            for name in names {
                ensure!(
                    !name.is_empty() && name == name.trim() && !name.contains(char::is_control),
                    "workflow names can't be empty or contain outer spaces or control characters"
                );
            }
        }
        let (settings, changed, abandoned, taken_back) = Store::update(
            &profile.dir,
            repo,
            |store| {
                let had = store.release_permission.clone();
                let revoked = self.enabled == Some(false) || self.allow_protected == Some(false);
                let protected = is_protected(&repo.slug) || had.is_some();
                if let Some(role) = role {
                    check_role(profile, repo, role)?;
                    remember(profile, &repo.host, role)?;
                } else if self.enabled == Some(true)
                    && protected
                    && (revoked || had.is_none() || !store.release_auto.enabled)
                {
                    bail!(
                        "releases of {0} are protected: to allow them, use proofkin release auto on \
                     --repo {0} --allow-protected",
                        repo.slug
                    );
                }
                let permission = match role {
                    Some(role) => had
                        .clone()
                        .filter(|p| {
                            p.covers(&repo.host, role.id) && p.repo.eq_ignore_ascii_case(&role.repo)
                        })
                        .or_else(|| Some(Permission::new(repo, role, by))),
                    None => had.clone().filter(|_| !revoked),
                };
                // Allowed only once the audit log says by whom. Nothing in the store changed yet.
                if let Some(now) = permission.as_ref().filter(|now| had.as_ref() != Some(*now)) {
                    let did = format!("allowed by {} from {from}", by.name);
                    let about = serde_json::to_string(now)?;
                    try_audit_repo(profile, repo, by, &about, audited(now, &did))?;
                }
                let old = &mut store.release_auto;
                let settings = Settings {
                    enabled: self
                        .enabled
                        .unwrap_or(old.enabled && !(protected && revoked)),
                    trigger: self.trigger.unwrap_or_else(|| old.trigger.clone()),
                    workflows: self.workflows.unwrap_or_else(|| old.workflows.clone()),
                };
                let changed = *old != settings;
                let mut abandoned = None;
                if settings.enabled
                    && !old.enabled
                    && let Some(flow) = &mut store.release_flow
                    && flow.gives_way()
                {
                    // The next look finishes its draft, then starts the version after it.
                } else if settings.enabled
                    && (!old.enabled || old.trigger != settings.trigger)
                    && store.release_flow.as_ref().is_none_or(|s| {
                        // Only its fix, or a confirmed resume, ends that pause.
                        !s.waits_for_fix()
                            && (s.stage == super::release_flow::Stage::Trigger
                                || (!old.enabled && s.starts_over()))
                    })
                {
                    let next = super::release_flow::State::replacing(store.release_flow.as_ref());
                    abandoned = store
                        .release_flow
                        .replace(next)
                        // One the boss went back from has its tag and stays published.
                        .filter(|s| s.abandoned && !s.published())
                        .and_then(|s| s.version);
                } else if settings.enabled
                    && !old.enabled
                    && let Some(flow) = &mut store.release_flow
                {
                    flow.resume_publication();
                }
                *old = settings.clone();
                if had.is_some()
                    && permission.is_none()
                    && let Some(flow) = &mut store.release_flow
                {
                    flow.stop(&repo.slug);
                }
                let taken_back = had.filter(|_| permission.is_none());
                store.release_permission = permission;
                Ok((settings, changed, abandoned, taken_back))
            },
        )??;
        // Taking it back never waits for the log.
        if let Some(p) = taken_back {
            let did = format!("{REFUSED} by {} from {from}", by.name);
            let about = serde_json::to_string(&p)?;
            audit_repo(profile, repo, by, &about, audited(&p, &did));
        }
        if changed {
            let state = if settings.enabled { "on" } else { "off" };
            let gave_up = abandoned.map_or_else(String::new, |version| {
                format!(", giving up the untagged release v{version}")
            });
            audit_repo(
                profile,
                repo,
                by,
                &serde_json::to_string(&settings)?,
                format!(
                    "automatic releases of {} set to {state} by {} from {from}{gave_up}",
                    repo.slug, by.name
                ),
            );
        }
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked(slug: &str) -> Repo {
        Repo {
            name: "app".into(),
            slug: slug.into(),
            host: "github.com".into(),
            branch: "main".into(),
            path: "app".into(),
        }
    }

    fn owner(name: &str) -> By {
        By {
            name: name.into(),
            id: "id".into(),
        }
    }

    fn role(id: u64, repo: &str) -> Role {
        Role {
            id,
            repo: repo.into(),
            allowed: true,
        }
    }

    fn change(enabled: Option<bool>, allow_protected: Option<bool>) -> Change {
        Change {
            enabled,
            allow_protected,
            ..Default::default()
        }
    }

    fn origins(profile: &Profile) -> Vec<String> {
        AuditLog::read(&profile.audit_path(), 20)
            .unwrap()
            .into_iter()
            .filter_map(|entry| entry.origin)
            .collect()
    }

    /// Whether what is kept lets the boss release `repo`, with who allowed it.
    fn allowed(profile: &Profile, repo: &Repo) -> (bool, Option<String>) {
        let shown = Shown::read(profile, repo).unwrap();
        assert_eq!(shown.protected_allowed, shown.protected_at.is_some());
        assert_eq!(shown.protected_allowed, shown.settings.enabled);
        (shown.protected_allowed, shown.protected_by)
    }

    #[test]
    fn a_protected_repository_is_allowed_once_and_turning_it_off_takes_that_back() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "boss").unwrap();
        let repo = linked("McBelton/Proofkin");
        let github = role(42, "mcbelton/proofkin");
        let refused = |change: Change, role: Option<&Role>| {
            let error = change
                .save_with(role, &p, &repo, &owner("ada"), "test")
                .unwrap_err()
                .to_string();
            assert!(Shown::read(&p, &repo).unwrap().protected);
            error
        };
        let on = || change(Some(true), None);
        let lift = || change(Some(true), Some(true));
        let save = |change: Change, role: Option<&Role>, by: &str| {
            change
                .save_with(role, &p, &repo, &owner(by), "test")
                .unwrap()
        };
        assert!(refused(on(), None).contains("--allow-protected"));
        assert!(refused(on(), Some(&github)).contains("--allow-protected"));
        assert!(refused(lift(), None).contains("wasn't checked"));
        assert!(refused(change(None, Some(true)), Some(&github)).contains("turning"));
        let reader = Role {
            allowed: false,
            ..github.clone()
        };
        assert!(refused(lift(), Some(&reader)).contains("neither the admin nor the maintain"));
        assert_eq!(allowed(&p, &repo), (false, None));
        assert!(origins(&p).is_empty());

        save(lift(), Some(&github), "ada");
        let first = Permission::read(&p, &repo).unwrap().unwrap();
        assert_eq!((first.id, first.host.as_str()), (42, "github.com"));
        assert_eq!(allowed(&p, &repo), (true, Some("ada".into())));
        // Saving other settings, or allowing it again, keeps who did it and when.
        save(on(), None, "bo");
        save(lift(), Some(&github), "bo");
        assert_eq!(Permission::read(&p, &repo).unwrap().unwrap(), first);
        assert!(refused(change(Some(true), Some(false)), None).contains("protected"));
        assert_eq!(allowed(&p, &repo), (true, Some("ada".into())));

        for off in [change(Some(false), None), change(None, Some(false))] {
            save(lift(), Some(&github), "ada");
            save(off, None, "bo");
            assert_eq!(allowed(&p, &repo), (false, None));
            assert!(refused(on(), None).contains("--allow-protected"));
        }
        let log = origins(&p);
        let said = |did: &str| {
            let line = format!(
                "releases of the protected repository mcbelton/proofkin (github.com repository \
                 42) {did} from test"
            );
            log.iter().filter(|origin| **origin == line).count()
        };
        assert_eq!(said("allowed by ada"), 2, "{log:?}");
        assert_eq!(said("refused again by bo"), 2, "{log:?}");
    }

    #[test]
    fn a_protected_permission_is_only_for_the_id_and_host_github_returned() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "boss").unwrap();
        let lift = |repo: &Repo, role: &Role, by: &str| {
            change(Some(true), Some(true)).save_with(Some(role), &p, repo, &owner(by), "test")
        };
        // Its flow could never start under an alias, so it has to be linked by its name.
        let alias = linked("acme/alias");
        let error = lift(&alias, &role(42, "mcbelton/proofkin"), "ada").unwrap_err();
        let error = error.to_string();
        assert!(error.contains("link mcbelton/proofkin"), "{error}");
        assert!(!Settings::read(&p, &alias).unwrap().enabled);

        let real = linked("mcbelton/proofkin");
        lift(&real, &role(42, "mcbelton/proofkin"), "ada").unwrap();
        let kept = Permission::read(&p, &real).unwrap().unwrap();
        assert!(kept.covers("GitHub.com", 42));
        assert!(!kept.covers("github.com", 43) && !kept.covers("ghe.example", 42));
        // Renamed and linked again, it is still protected by its id, and allowed anew.
        let renamed = linked("acme/renamed");
        assert_eq!(Permission::read(&p, &renamed).unwrap(), None);
        lift(&renamed, &role(42, "acme/renamed"), "bo").unwrap();
        let new = Permission::read(&p, &renamed).unwrap().unwrap();
        assert_eq!((new.id, new.repo.as_str()), (42, "acme/renamed"));
        assert_eq!(new.by, "bo");
        // Another repository that took the name isn't it.
        let error = lift(&renamed, &role(43, "acme/renamed"), "bo").unwrap_err();
        assert!(error.to_string().contains("isn't a protected"), "{error}");

        let mut other = real.clone();
        other.host = "ghe.example".into();
        assert_eq!(Permission::read(&p, &other).unwrap(), None);
        assert!(lift(&other, &role(42, "mcbelton/proofkin"), "bo").is_err());
    }

    /// One written into the profile's file instead of given is seen in the audit log, once.
    #[test]
    fn using_a_permission_the_audit_log_has_no_entry_for_writes_one() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "boss").unwrap();
        let repo = linked("mcbelton/proofkin");
        let github = role(42, "mcbelton/proofkin");
        change(Some(true), Some(true))
            .save_with(Some(&github), &p, &repo, &owner("ada"), "test")
            .unwrap();
        let given = Permission::read(&p, &repo).unwrap().unwrap();
        let seen = || {
            let log = origins(&p);
            let unknown = "doesn't say that anyone allowed them: the profile's file names ada";
            log.iter().filter(|line| line.contains(unknown)).count()
        };
        audit_use(&p, &repo, &given).unwrap();
        assert_eq!(seen(), 0);

        let written = Permission {
            at_ms: given.at_ms + 1,
            ..given.clone()
        };
        for _ in 0..2 {
            audit_use(&p, &repo, &written).unwrap();
            assert_eq!(seen(), 1);
        }
        // One taken back and then put back into the file is no longer the owner's.
        let off = change(Some(false), None);
        off.save(&p, &repo, &owner("ada"), "test").unwrap();
        audit_use(&p, &repo, &given).unwrap();
        assert_eq!(seen(), 2);
    }

    /// Without an entry in the audit log nobody could tell who allowed them.
    #[test]
    fn a_permission_is_given_and_used_only_while_the_audit_log_can_be_written() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "boss").unwrap();
        let repo = linked("mcbelton/proofkin");
        let github = role(42, "mcbelton/proofkin");
        let log = p.audit_path();
        let lift = || {
            change(Some(true), Some(true)).save_with(
                Some(&github),
                &p,
                &repo,
                &owner("ada"),
                "test",
            )
        };
        // A folder in its place can't be written, for any user.
        std::fs::create_dir_all(&log).unwrap();
        let error = format!("{:#}", lift().unwrap_err());
        assert!(error.contains("writing the audit log"), "{error}");
        assert_eq!(allowed(&p, &repo), (false, None));

        std::fs::remove_dir(&log).unwrap();
        lift().unwrap();
        assert_eq!(allowed(&p, &repo), (true, Some("ada".into())));
        let given = Permission::read(&p, &repo).unwrap().unwrap();
        std::fs::remove_file(&log).unwrap();
        std::fs::create_dir(&log).unwrap();
        assert!(audit_use(&p, &repo, &given).is_err());
        // Taking it back never waits for the log.
        let off = change(Some(false), None);
        off.save(&p, &repo, &owner("ada"), "test").unwrap();
        assert_eq!(allowed(&p, &repo), (false, None));
    }

    #[test]
    fn a_repository_that_is_not_protected_needs_no_permission_and_gets_none() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "boss").unwrap();
        let repo = linked("acme/shop");
        let save = |change: Change, role: Option<&Role>| {
            change.save_with(role, &p, &repo, &owner("ada"), "test")
        };
        let shop = role(7, "acme/shop");
        assert!(save(change(Some(true), Some(true)), Some(&shop)).is_err());
        assert!(!Settings::read(&p, &repo).unwrap().enabled);
        save(change(Some(true), None), None).unwrap();
        assert!(save(change(None, Some(false)), None).unwrap().enabled);
        let shown = Shown::read(&p, &repo).unwrap();
        assert!(!shown.protected && !shown.protected_allowed);
    }
}
