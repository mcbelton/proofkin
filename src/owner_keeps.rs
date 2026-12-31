//! Who merges and who signs off (#4620): the owner, or the boss for them. A project and a
//! repository can keep either with their owner ([`OwnerKeeps`]), as the boss's own setting, a
//! plan and a step can. [`who_merges`] and [`who_signs_off`] are the one place that decides,
//! from all of them:
//!
//! - the stricter setting always wins: each can keep merges or sign-offs with the owner, and
//!   none can give the boss what another keeps;
//! - a setting that can't be read, such as a damaged file or a project that is no longer there,
//!   keeps both with the owner;
//! - each [`Decision`] says who, which setting decided and why, in a sentence. When several
//!   keep it, it names one that can't be read, else the closest to the work: the step, the plan,
//!   the project, the repository, then the boss's.
//!
//! [`Settings::read`] reads them as saved now, so a change reaches a running boss without a
//! restart: read them again for each decision, and don't keep them.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::agent::PeerInfo;
use crate::plan::{Plan, SquadStore, Step, StepState};
use crate::profile::{PlanMerge, Profile};
use crate::project::{ProjectStore, StepRepo, step_repos, work_repos};
use crate::repo_settings::RepoKeeps;

/// What a project or a repository keeps with its owner. Unset, as in data saved before #4620,
/// the boss's setting holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerKeeps {
    /// The owner merges its pull requests (`--merge owner`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_owner: bool,
    /// The owner answers its sign-offs (`--delegate off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegate_off: bool,
}

impl OwnerKeeps {
    /// Whether it keeps nothing, so the boss's setting holds for both.
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// The setting in words, as the commands that show a project or a repository print it.
    pub fn describe(&self) -> String {
        if self.is_unset() {
            return "merges and sign-offs: the boss's setting".to_owned();
        }
        let who = |kept| if kept { "owner" } else { "the boss's setting" };
        format!(
            "merges: {}; sign-offs: {}",
            who(self.merge_owner),
            who(self.delegate_off)
        )
    }

    /// The setting as JSON, `{"merge", "delegate"}` with the options' values: the form a
    /// [`KeepsChange`] is read from.
    pub fn shown(&self) -> serde_json::Value {
        serde_json::json!({
            "merge": if self.merge_owner { "owner" } else { "default" },
            "delegate": if self.delegate_off { "off" } else { "default" },
        })
    }
}

/// `--merge` of a project or a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum MergeKept {
    /// The owner merges, whatever the boss's setting.
    Owner,
    /// The boss's setting (proofkin plans merge).
    Default,
}

/// `--delegate` of a project or a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum DelegateKept {
    /// The owner signs off, whatever the boss's setting.
    Off,
    /// The boss's setting (proofkin plans delegate).
    Default,
}

/// A change of an [`OwnerKeeps`], in the options that a project's and a repository's commands
/// share, and in the web UI's project form. What is left out stays as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, clap::Args)]
#[serde(default, deny_unknown_fields)]
pub struct KeepsChange {
    /// Keep merging its pull requests with its owner, or go back to the boss's setting
    /// (left out: as it is).
    #[arg(long, value_enum)]
    pub merge: Option<MergeKept>,
    /// Keep its plans' sign-offs with its owner, or go back to the boss's setting (left out:
    /// as it is).
    #[arg(long, value_enum)]
    pub delegate: Option<DelegateKept>,
}

impl KeepsChange {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `keeps` with the change made.
    pub fn apply(&self, keeps: OwnerKeeps) -> OwnerKeeps {
        OwnerKeeps {
            merge_owner: self
                .merge
                .map_or(keeps.merge_owner, |merge| merge == MergeKept::Owner),
            delegate_off: self
                .delegate
                .map_or(keeps.delegate_off, |delegate| delegate == DelegateKept::Off),
        }
    }
}

/// Who does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Who {
    Owner,
    Boss,
}

/// The setting that decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SetBy {
    Boss,
    Project,
    Repository,
    Plan,
    Step,
}

/// Who merges or signs off, which setting decided, and why, in a plain sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub who: Who,
    pub from: SetBy,
    pub why: String,
}

/// What a project's or a repository's setting keeps with the owner, or one that can't be read,
/// whatever the plan and its steps say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    /// Why, as the [`Decision`] says it.
    pub why: String,
    /// A setting couldn't be read.
    pub unread: bool,
}

/// One setting, or why it couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Setting {
    by: SetBy,
    /// Whose it is, in words.
    name: String,
    keeps: Result<OwnerKeeps, String>,
}

/// The settings that hold for a piece of work, but for its plan's and its step's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings(Vec<Setting>);

impl Settings {
    /// Reads, as saved now, the setting of boss `profile`, of `project` (what the plan's
    /// `project:` names) and of each of `repos`, the repositories the work is in: a pull
    /// request's own, or for a sign-off those its plan's steps work in. None in `repos` is a
    /// repository that isn't known now, such as that of a peer that isn't connected: once any
    /// repository has a setting, it may be that one's, so it counts as one that can't be read.
    pub fn read(profile: &Profile, project: Option<&str>, repos: &[Option<StepRepo>]) -> Self {
        let mut found = vec![Setting {
            by: SetBy::Boss,
            name: "the boss's setting".to_owned(),
            keeps: match profile.reload() {
                Ok(boss) => Ok(OwnerKeeps {
                    merge_owner: boss.config.plan_merge == PlanMerge::Owner,
                    delegate_off: !boss.config.delegate_signoffs,
                }),
                Err(_) => Err("the boss's setting couldn't be read".to_owned()),
            },
        }];
        let mut repository = |name: String, keeps| {
            found.push(Setting {
                by: SetBy::Repository,
                name,
                keeps,
            });
        };
        let unnamed = || "the repository".to_owned();
        match profile
            .account_profile()
            .and_then(|owner| RepoKeeps::load(&owner.dir))
        {
            Ok(kept) => {
                for (repo, keeps) in kept.of(repos.iter().flatten()) {
                    repository(format!("repository {repo}"), Ok(keeps));
                }
                if repos.contains(&None) && !kept.is_empty() {
                    let why = "the repository's setting couldn't be read, as it isn't known which \
                               repository this is";
                    repository(unnamed(), Err(why.to_owned()));
                }
            }
            Err(_) => repository(
                unnamed(),
                Err("the repositories' settings couldn't be read".to_owned()),
            ),
        }
        if let Some(name) = project {
            let keeps = match ProjectStore::load(&profile.projects_path()) {
                Ok(store) => store.get(name).map(|project| project.keeps).ok_or_else(|| {
                    format!(
                        "project {name}'s setting couldn't be read, as there is no such project"
                    )
                }),
                Err(_) => Err(format!("project {name}'s setting couldn't be read")),
            };
            found.push(Setting {
                by: SetBy::Project,
                name: format!("project {name}"),
                keeps,
            });
        }
        Self(found)
    }

    /// The settings that hold for the pull request of `step` in `plan`, by the folders that
    /// connected `peers` share.
    pub(crate) fn of_merge(
        profile: &Profile,
        plan: &Plan,
        step: &Step,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Self {
        let repos = step_repos(step, peers, Some(squads));
        Self::read(profile, plan.project.as_deref(), &repos)
    }

    /// The settings that hold for `plan`'s sign-offs: those of each repository its steps work
    /// in, by the folders that `peers`, the connected ones, share (see
    /// [`crate::project::work_repos`]). `done` has the steps finished so far, and `squads` is
    /// none when they can't be read.
    pub(crate) fn of_sign_offs(
        profile: &Profile,
        plan: &Plan,
        done: &[(String, StepState)],
        peers: &[PeerInfo],
        squads: Option<&SquadStore>,
    ) -> Self {
        let allowed: Option<Vec<String>> = (profile.trust().ok())
            .map(|trust| trust.peers.iter().map(|peer| peer.name.clone()).collect());
        let repos = work_repos(plan, done, peers, squads, allowed.as_deref());
        Self::read(profile, plan.project.as_deref(), &repos)
    }

    /// What keeps merges with the owner, leaving out the step's own word and the boss's own
    /// setting.
    pub(crate) fn merges_kept(&self) -> Option<Kept> {
        let keeper = self.keeper("merges", |keeps| keeps.merge_owner, None);
        self.kept(keeper, owner_merges)
    }

    /// What keeps sign-offs with the owner, leaving out the plan's and the step's own word and
    /// the boss's own setting.
    pub(crate) fn sign_offs_kept(&self) -> Option<Kept> {
        let keeper = self.keeper("sign-offs", |keeps| keeps.delegate_off, None);
        self.kept(keeper, owner_signs_off)
    }

    fn kept(&self, keeper: Option<(SetBy, String)>, says: fn(&str) -> String) -> Option<Kept> {
        let (from, why) = keeper?;
        let unread = self.0.iter().any(|setting| setting.keeps.is_err());
        (unread || from != SetBy::Boss).then(|| Kept {
            why: says(&why),
            unread,
        })
    }

    /// The setting that keeps `what` with the owner, and why; none when none does. `said` is the
    /// plan's or the step's own.
    fn keeper(
        &self,
        what: &str,
        keeps: impl Fn(&OwnerKeeps) -> bool,
        said: Option<(SetBy, &str)>,
    ) -> Option<(SetBy, String)> {
        let unread = self
            .0
            .iter()
            .find_map(|setting| Some((setting.by, setting.keeps.as_ref().err()?.clone())));
        let said = said.map(|(by, says)| (by, says.to_owned()));
        // The closest to the work is last.
        let kept = self.0.iter().rev().find_map(|setting| {
            setting.keeps.as_ref().is_ok_and(&keeps).then(|| {
                (
                    setting.by,
                    format!("{} keeps {what} with the owner", setting.name),
                )
            })
        });
        unread.or(said).or(kept)
    }
}

fn owner_merges(why: &str) -> String {
    format!("The owner merges: {why}.")
}

fn owner_signs_off(why: &str) -> String {
    format!("The owner signs off: {why}.")
}

/// Who merges `step`'s pull request.
pub fn who_merges(settings: &Settings, step: &Step) -> Decision {
    who_merges_with(settings, step.merge_owner)
}

/// [`who_merges`], for a step known only by whether it says `merge=owner` (`step_keeps`).
pub(crate) fn who_merges_with(settings: &Settings, step_keeps: bool) -> Decision {
    let said = step_keeps.then_some((SetBy::Step, "the step says merge=owner"));
    match settings.keeper("merges", |keeps| keeps.merge_owner, said) {
        Some((from, why)) => Decision {
            who: Who::Owner,
            from,
            why: owner_merges(&why),
        },
        None => Decision {
            who: Who::Boss,
            from: SetBy::Boss,
            why: "The boss merges: its setting lets it, and nothing else keeps this merge with \
                  the owner."
                .to_owned(),
        },
    }
}

/// Why the boss may not merge a pull request of `repo` that no plan opened, such as a dependency
/// bot's or a lesson's; none when it may. The boss's own setting is about its plans' pull
/// requests, and these merge only by a setting of their own that the owner turned on, so it
/// doesn't count here. The repository's does, as does any setting that can't be read.
pub(crate) fn keeps_merge_outside_plans(profile: &Profile, repo: StepRepo) -> Option<String> {
    let mut settings = Settings::read(profile, None, &[Some(repo)]);
    settings
        .0
        .retain(|setting| setting.by != SetBy::Boss || setting.keeps.is_err());
    settings
        .keeper("merges", |keeps| keeps.merge_owner, None)
        .map(|(_, why)| why)
}

/// Who answers the sign-off of `step` in `plan`. The boss leaves some sign-offs to the owner
/// whatever the settings, such as those that name another approver (see
/// [`crate::plan::delegable`]).
pub fn who_signs_off(settings: &Settings, plan: &Plan, step: &Step) -> Decision {
    let said = if step.delegate_off {
        Some((SetBy::Step, "the step says delegate=off"))
    } else {
        plan.delegate_off
            .then_some((SetBy::Plan, "the plan says delegate: off"))
    };
    match settings.keeper("sign-offs", |keeps| keeps.delegate_off, said) {
        Some((from, why)) => Decision {
            who: Who::Owner,
            from,
            why: owner_signs_off(&why),
        },
        None => Decision {
            who: Who::Boss,
            from: SetBy::Boss,
            why: "The boss signs off: its setting lets it, and nothing else keeps this sign-off \
                  with the owner."
                .to_owned(),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use clap::Parser;
    use serde_json::json;

    use super::*;
    use crate::project::Project;

    const WEB: &str = "github.com/acme/web";

    fn boss(dir: &std::path::Path, merge: PlanMerge, delegate: bool) -> Profile {
        let profile = Profile::open_in(dir, "boss").unwrap();
        profile.set_plan_merge(merge).unwrap();
        profile.set_delegate_signoffs(delegate).unwrap();
        profile
    }

    /// A boss that merges and signs off by its own setting.
    pub(crate) fn free_boss(dir: &std::path::Path) -> Profile {
        boss(dir, PlanMerge::Auto, true)
    }

    pub(crate) fn change(merge: MergeKept, delegate: DelegateKept) -> KeepsChange {
        KeepsChange {
            merge: Some(merge),
            delegate: Some(delegate),
        }
    }

    /// The change that sets what `keeps` says.
    pub(crate) fn setting(keeps: bool) -> KeepsChange {
        if keeps {
            change(MergeKept::Owner, DelegateKept::Off)
        } else {
            change(MergeKept::Default, DelegateKept::Default)
        }
    }

    /// Saves project shop, of repository acme/web, with `change` to what it keeps.
    pub(crate) fn set_project(profile: &Profile, change: KeepsChange) {
        let shop = Project::new("shop", &["acme/web".to_owned()], &[], None).unwrap();
        ProjectStore::update(&profile.projects_path(), |store| {
            Ok(store.replace(shop, change))
        })
        .unwrap();
    }

    /// Makes `change` to what repository acme/web keeps.
    pub(crate) fn set_repo(profile: &Profile, change: KeepsChange) {
        crate::repo_settings::change_keeps(profile, WEB, change).unwrap();
    }

    fn web() -> [Option<StepRepo>; 1] {
        [Some(StepRepo {
            host: Some("github.com".into()),
            slug: "acme/web".into(),
        })]
    }

    fn read(profile: &Profile) -> Settings {
        Settings::read(profile, Some("shop"), &web())
    }

    /// A plan with a pull request step and a sign-off.
    fn plan(plan_off: bool, step_keeps: bool) -> Plan {
        let mut plan = Plan::parse(
            "work @dev:web Add it\nok after work approve @me Fine?\nship after ok pr @dev:web\n",
        )
        .unwrap();
        plan.delegate_off = plan_off;
        for step in &mut plan.steps {
            step.merge_owner = step_keeps;
            step.delegate_off = step_keeps;
        }
        plan
    }

    fn merges(settings: &Settings, plan: &Plan) -> Decision {
        who_merges(
            settings,
            plan.steps.iter().find(|s| s.id == "ship").unwrap(),
        )
    }

    fn signs_off(settings: &Settings, plan: &Plan) -> Decision {
        who_signs_off(
            settings,
            plan,
            plan.steps.iter().find(|s| s.id == "ok").unwrap(),
        )
    }

    fn found(who: Who, from: SetBy, why: &str) -> Decision {
        Decision {
            who,
            from,
            why: why.to_owned(),
        }
    }

    #[test]
    fn the_strictest_setting_decides_who_merges_in_every_combination() {
        for bits in 0..16u8 {
            let [boss_keeps, project, repository, step] = [1, 2, 4, 8].map(|bit| bits & bit != 0);
            let dir = tempfile::tempdir().unwrap();
            let merge = if boss_keeps {
                PlanMerge::Owner
            } else {
                PlanMerge::Auto
            };
            // The sign-off setting is the other way round: it doesn't change who merges.
            let profile = boss(dir.path(), merge, boss_keeps);
            let only_merges = |keeps| KeepsChange {
                delegate: Some(if keeps {
                    DelegateKept::Default
                } else {
                    DelegateKept::Off
                }),
                ..setting(keeps)
            };
            set_project(&profile, only_merges(project));
            set_repo(&profile, only_merges(repository));
            let expected = if step {
                found(
                    Who::Owner,
                    SetBy::Step,
                    "The owner merges: the step says merge=owner.",
                )
            } else if project {
                found(
                    Who::Owner,
                    SetBy::Project,
                    "The owner merges: project shop keeps merges with the owner.",
                )
            } else if repository {
                found(
                    Who::Owner,
                    SetBy::Repository,
                    "The owner merges: repository github.com/acme/web keeps merges with the \
                     owner.",
                )
            } else if boss_keeps {
                found(
                    Who::Owner,
                    SetBy::Boss,
                    "The owner merges: the boss's setting keeps merges with the owner.",
                )
            } else {
                found(
                    Who::Boss,
                    SetBy::Boss,
                    "The boss merges: its setting lets it, and nothing else keeps this merge \
                     with the owner.",
                )
            };
            assert_eq!(
                merges(&read(&profile), &plan(true, step)),
                expected,
                "boss {boss_keeps}, project {project}, repository {repository}, step {step}"
            );
        }
    }

    #[test]
    fn the_strictest_setting_decides_who_signs_off_in_every_combination() {
        for bits in 0..32u8 {
            let [boss_keeps, project, repository, plan_off, step] =
                [1, 2, 4, 8, 16].map(|bit| bits & bit != 0);
            let dir = tempfile::tempdir().unwrap();
            // The merge setting is the other way round: it doesn't change who signs off.
            let merge = if boss_keeps {
                PlanMerge::Auto
            } else {
                PlanMerge::Owner
            };
            let profile = boss(dir.path(), merge, !boss_keeps);
            let only_signoffs = |keeps| KeepsChange {
                merge: Some(if keeps {
                    MergeKept::Default
                } else {
                    MergeKept::Owner
                }),
                ..setting(keeps)
            };
            set_project(&profile, only_signoffs(project));
            set_repo(&profile, only_signoffs(repository));
            let mut plan = plan(plan_off, step);
            for step in &mut plan.steps {
                step.merge_owner = !step.delegate_off;
            }
            let expected = if step {
                found(
                    Who::Owner,
                    SetBy::Step,
                    "The owner signs off: the step says delegate=off.",
                )
            } else if plan_off {
                found(
                    Who::Owner,
                    SetBy::Plan,
                    "The owner signs off: the plan says delegate: off.",
                )
            } else if project {
                found(
                    Who::Owner,
                    SetBy::Project,
                    "The owner signs off: project shop keeps sign-offs with the owner.",
                )
            } else if repository {
                found(
                    Who::Owner,
                    SetBy::Repository,
                    "The owner signs off: repository github.com/acme/web keeps sign-offs with \
                     the owner.",
                )
            } else if boss_keeps {
                found(
                    Who::Owner,
                    SetBy::Boss,
                    "The owner signs off: the boss's setting keeps sign-offs with the owner.",
                )
            } else {
                found(
                    Who::Boss,
                    SetBy::Boss,
                    "The boss signs off: its setting lets it, and nothing else keeps this \
                     sign-off with the owner.",
                )
            };
            assert_eq!(
                signs_off(&read(&profile), &plan),
                expected,
                "boss {boss_keeps}, project {project}, repository {repository}, plan {plan_off}, \
                 step {step}"
            );
        }
    }

    #[test]
    fn a_repositorys_setting_holds_in_no_project_and_only_for_work_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = free_boss(dir.path());
        set_repo(&profile, setting(true));
        let plan = plan(false, false);
        let from = |repos: &[Option<StepRepo>]| {
            let settings = Settings::read(&profile, None, repos);
            let (merge, signoff) = (merges(&settings, &plan), signs_off(&settings, &plan));
            assert_eq!((merge.who, merge.from), (signoff.who, signoff.from));
            (merge.who, merge.from)
        };
        let repo = |host: Option<&str>, slug: &str| {
            Some(StepRepo {
                host: host.map(str::to_owned),
                slug: slug.to_owned(),
            })
        };
        let kept = (Who::Owner, SetBy::Repository);
        let free = (Who::Boss, SetBy::Boss);
        assert_eq!(from(&web()), kept);
        assert_eq!(from(&[repo(Some("GitHub.com"), "Acme/Web")]), kept);
        assert_eq!(from(&[repo(None, "acme/web")]), kept, "on several hosts");
        assert_eq!(from(&[repo(Some("acme.ghe.com"), "acme/web")]), free);
        assert_eq!(from(&[repo(Some("github.com"), "acme/api")]), free);
        assert_eq!(from(&[]), free);
        let both = [repo(Some("github.com"), "acme/api"), web()[0].clone()];
        assert_eq!(from(&both), kept, "the strictest of a sign-off's");
        // Which repository it is isn't known: it may be the one that keeps them.
        assert_eq!(from(&[None]), kept);
        set_repo(&profile, setting(false));
        assert_eq!(from(&[None]), free, "no repository keeps anything");
    }

    #[test]
    fn going_back_to_the_bosss_setting_reaches_the_next_decision() {
        let dir = tempfile::tempdir().unwrap();
        // The running boss opened its profile before each change.
        let running = free_boss(dir.path());
        let plan = plan(false, false);
        let who = || {
            let settings = read(&running);
            (merges(&settings, &plan), signs_off(&settings, &plan))
        };
        let expect = |who_: Who, from: SetBy| {
            let (merge, signoff) = who();
            assert_eq!((merge.who, merge.from), (who_, from), "{}", merge.why);
            assert_eq!((signoff.who, signoff.from), (who_, from), "{}", signoff.why);
        };
        set_project(&running, setting(false));
        expect(Who::Boss, SetBy::Boss);
        set_repo(&running, setting(true));
        expect(Who::Owner, SetBy::Repository);
        set_project(&running, setting(true));
        expect(Who::Owner, SetBy::Project);
        set_project(&running, setting(false));
        expect(Who::Owner, SetBy::Repository);
        set_repo(&running, setting(false));
        expect(Who::Boss, SetBy::Boss);

        // Back to the boss's setting is what that setting says, not the boss.
        let elsewhere = Profile::open_in(dir.path(), "boss").unwrap();
        elsewhere.set_plan_merge(PlanMerge::Owner).unwrap();
        elsewhere.set_delegate_signoffs(false).unwrap();
        expect(Who::Owner, SetBy::Boss);
    }

    #[test]
    fn settings_saved_before_this_change_keep_todays_behavior() {
        let dir = tempfile::tempdir().unwrap();
        let profile = free_boss(dir.path());
        std::fs::write(
            profile.projects_path(),
            r#"{"projects": [{"name": "shop", "repos": ["acme/web"], "tracker": "acme/web"}]}"#,
        )
        .unwrap();
        assert!(!RepoKeeps::path(&profile.dir).exists());
        let plan = plan(false, false);
        assert_eq!(merges(&read(&profile), &plan).who, Who::Boss);
        assert_eq!(signs_off(&read(&profile), &plan).who, Who::Boss);

        // A profile that never chose leaves both to its owner.
        let new = Profile::open_in(dir.path(), "new").unwrap();
        let settings = Settings::read(&new, None, &web());
        let owner = (Who::Owner, SetBy::Boss);
        let merge = merges(&settings, &plan);
        assert_eq!((merge.who, merge.from), owner);
        let signoff = signs_off(&settings, &plan);
        assert_eq!((signoff.who, signoff.from), owner);
    }

    #[test]
    fn a_setting_that_cant_be_read_keeps_merges_and_sign_offs_with_the_owner() {
        let refused = |spoil: &dyn Fn(&Profile), from: SetBy, why: &str| {
            let dir = tempfile::tempdir().unwrap();
            let profile = free_boss(dir.path());
            set_project(&profile, setting(false));
            spoil(&profile);
            // Also when a step or a plan keeps them: the problem still shows.
            for keeps in [false, true] {
                let plan = plan(keeps, keeps);
                let settings = read(&profile);
                assert_eq!(
                    merges(&settings, &plan),
                    found(Who::Owner, from, &format!("The owner merges: {why}."))
                );
                assert_eq!(
                    signs_off(&settings, &plan),
                    found(Who::Owner, from, &format!("The owner signs off: {why}."))
                );
            }
        };
        refused(
            &|profile| std::fs::write(profile.dir.join("profile.json"), "{").unwrap(),
            SetBy::Boss,
            "the boss's setting couldn't be read",
        );
        refused(
            &|profile| std::fs::write(profile.projects_path(), "{").unwrap(),
            SetBy::Project,
            "project shop's setting couldn't be read",
        );
        refused(
            &|profile| std::fs::remove_file(profile.projects_path()).unwrap(),
            SetBy::Project,
            "project shop's setting couldn't be read, as there is no such project",
        );
        refused(
            &|profile| std::fs::write(RepoKeeps::path(&profile.dir), "{").unwrap(),
            SetBy::Repository,
            "the repositories' settings couldn't be read",
        );
    }

    #[test]
    fn a_decision_serializes_as_who_from_and_why() {
        let dir = tempfile::tempdir().unwrap();
        let profile = free_boss(dir.path());
        set_project(&profile, setting(true));
        let decision = merges(&read(&profile), &plan(false, false));
        let saved = json!({
            "who": "owner",
            "from": "project",
            "why": "The owner merges: project shop keeps merges with the owner.",
        });
        assert_eq!(serde_json::to_value(&decision).unwrap(), saved);
        assert_eq!(serde_json::from_value::<Decision>(saved).unwrap(), decision);
    }

    #[test]
    fn the_options_change_only_what_they_name_and_default_goes_back() {
        #[derive(Parser)]
        struct Options {
            #[command(flatten)]
            change: KeepsChange,
        }
        let mut keeps = OwnerKeeps::default();
        for (args, merge_owner, delegate_off) in [
            (&["--merge", "owner"][..], true, false),
            (&["--delegate", "off"], true, true),
            (&[], true, true),
            (&["--merge", "default"], false, true),
            (&["--delegate", "default"], false, false),
        ] {
            let options = Options::try_parse_from([&["x"], args].concat()).unwrap();
            keeps = options.change.apply(keeps);
            let expected = OwnerKeeps {
                merge_owner,
                delegate_off,
            };
            assert_eq!(keeps, expected, "{args:?}");
        }
        // Neither can loosen the boss's setting.
        assert!(Options::try_parse_from(["x", "--merge", "auto"]).is_err());
        assert!(Options::try_parse_from(["x", "--delegate", "on"]).is_err());
    }
}
