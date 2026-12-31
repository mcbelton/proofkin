//! The last step of an automatic release (#4743): the boss installs the version, starts it again
//! and checks it. When that version doesn't start or fails its check, the boss goes back to the
//! last version that ran, doesn't install the failed one again ([`deploys`]), and leaves the fix
//! to the open `P0` issue of the same failure or one it opens. The fix ships as the next version.

use super::publish::Back;
use super::repairs::{Repairs, Reserve};
use super::*;
use crate::fix_main::github as fixes;
use crate::fix_main::{self, P0};
use crate::outbound::code_span;
use crate::tracker::comments::scrub;
use crate::upgrade::DoesntRun;
use crate::upgrade::deploys::{self, Failed, Kind};

/// Marks the issue of a failure, so that a later version that fails the same way uses it again.
fn marker(failed: &Failed) -> String {
    format!("<!-- proofkin release-deploy {} -->", failed.signature())
}

impl State {
    pub(super) async fn deploy(&mut self, ctx: &Repairs<'_>, reserve: Reserve<'_>) -> Result<()> {
        let wanted = self.wanted()?;
        let running = ctx.boss.running(ctx.repo)?;
        if running >= wanted {
            return self.check(ctx, running).await;
        }
        if let Some(failed) = deploys::failed(ctx.profile, wanted)? {
            return self.gone_back(ctx, &failed, running, reserve).await;
        }
        if self.stage == Stage::Restart
            && let Some(why) = &self.hold
        {
            bail!("{why}");
        }
        ensure!(
            self.stage != Stage::Restart,
            "expected the boss to be running v{wanted}, but it runs v{running}; check the upgrade and restart"
        );
        let manifest = self.manifest()?.to_owned();
        let installed = ctx
            .boss
            .upgrade(wanted, &manifest, &mut || {
                deploys::try_version(ctx.profile, wanted, running)?;
                self.advance();
                reserve(self)
            })
            .await;
        let Err(error) = installed else {
            return Ok(());
        };
        let Some(DoesntRun(why)) = error.downcast_ref() else {
            return Err(error);
        };
        deploys::fail(ctx.profile, wanted, Kind::Start, why)?;
        let failed = deploys::failed(ctx.profile, wanted)?.context("missing failed version")?;
        self.gone_back(ctx, &failed, running, reserve).await
    }

    /// The boss runs the release, or a newer version that its owner installed. Only once that
    /// passes its check does the release count as deployed. A release that doesn't goes back. Once
    /// it failed that, or to start, a later pass doesn't keep it: the boss only couldn't go back
    /// yet.
    async fn check(&mut self, ctx: &Repairs<'_>, running: Version) -> Result<()> {
        let trying = deploys::trying(ctx.profile)?.filter(|trying| trying.version == running);
        let known = deploys::failed(ctx.profile, running)?.filter(|_| trying.is_some());
        let (kind, why) = if let Some(failed) = known {
            (failed.kind, failed.why)
        } else if let Err(error) = ctx.boss.check(ctx.repo).await {
            (Kind::Check, format!("{error:#}"))
        } else {
            if deploys::confirmed(ctx.profile, running)? {
                ctx.audit(self, &format!("v{running} passed its check after all"));
            }
            self.enter(Stage::Deployed);
            return Ok(());
        };
        let Some(before) = trying.map(|trying| trying.before) else {
            bail!("v{running} runs, but failed its check: {why}");
        };
        let what = format!("v{running} {}: {why}", kind.how());
        if deploys::fail(ctx.profile, running, kind, &why)? {
            ctx.audit(self, &format!("{what}. The boss goes back to v{before}"));
        }
        ctx.boss
            .go_back(running, before)
            .await
            .with_context(|| format!("{what}. The boss couldn't go back to v{before}"))?;
        bail!("{what}. The boss goes back to v{before}, the last version that ran, once it is idle")
    }

    fn back(&mut self) -> Result<&mut Back> {
        let publication = self.publication.as_mut().context("missing saved tag")?;
        Ok(publication.back.get_or_insert_default())
    }

    /// The boss runs an earlier version again. The release needs its owner until the issue of the
    /// failure closes; then the next release can start.
    async fn gone_back(
        &mut self,
        ctx: &Repairs<'_>,
        failed: &Failed,
        running: Version,
        reserve: Reserve<'_>,
    ) -> Result<()> {
        deploys::went_back(ctx.profile)?;
        if self.stage != Stage::Restart {
            self.enter(Stage::Restart);
        }
        // The owner can also give it up by turning automatic releases off and on.
        self.abandoned = true;
        let told = format!(
            "{}. The boss goes on with v{running}, the last version that ran, and doesn't install \
             v{} again",
            failed.what(),
            failed.version
        );
        if !std::mem::replace(&mut self.back()?.told, true) {
            ctx.audit(self, &told);
        }
        let known = self.back()?.issue;
        let slug = &ctx.repo.slug;
        let issue = match known {
            Some(number) => fixes::issue(ctx.api, slug, number)
                .await
                .with_context(|| told.clone())?,
            None => {
                let issue = self
                    .issue(ctx, failed, running, reserve)
                    .await
                    .with_context(|| told.clone())?;
                self.back()?.issue = Some(issue.number);
                deploys::filed(ctx.profile, failed.version, issue.number)?;
                issue
            }
        };
        let number = issue.number;
        if !issue.open {
            let words = format!("issue #{number} is closed, so the next release can start");
            ctx.audit(self, &words);
            *self = Self::replacing(Some(self));
            return Ok(());
        }
        let plans = if fix_main::on(&ctx.profile.reload()?) {
            "which Fix main first plans"
        } else {
            "which nothing plans while Fix main first is off"
        };
        bail!("{told}. Issue #{number}, {plans}, is to fix it. The fix ships as the next version")
    }

    /// The open `P0` issue of the same failure; else a new one.
    async fn issue(
        &mut self,
        ctx: &Repairs<'_>,
        failed: &Failed,
        running: Version,
        reserve: Reserve<'_>,
    ) -> Result<fixes::OpenIssue> {
        let slug = &ctx.repo.slug;
        let marker = marker(failed);
        let before = deploys::issues_like(ctx.profile, failed)?;
        let taken = fix_main::State::load(ctx.profile)?;
        let files = self.back()?.files;
        for issue in fixes::open_with(ctx.api, slug, P0).await? {
            // Anyone can copy the marker.
            let same = before.contains(&issue.number)
                || (issue.body.contains(&marker)
                    && (issue.bot
                        || taken.took(slug, issue.number)
                        || (files && fixes::is_mine(ctx.api, &issue).await?)));
            if same {
                let words = format!("uses open issue #{} for the same failure", issue.number);
                ctx.audit(self, &words);
                return Ok(issue);
            }
        }
        let version = failed.version;
        let how = failed.kind.how();
        let why = code_span(&scrub(&crate::runs::one_line(&failed.why)), 0);
        let title = format!("Release v{version} {how} after its deploy");
        let body = format!(
            "The automatic release of v{version} was deployed to the boss, where it {how}:\n\n\
             {why}\n\n\
             The boss went back to v{running}, the last version that ran, and doesn't install \
             v{version} again. More is in `service.log` in the boss's profile folder, when it runs \
             as a sign-in service.\n\n\
             Fix it on the default branch. The fix ships as the next version, so leave the tag and \
             the release v{version} as they are.\n\n{marker}\n"
        );
        ctx.gate.confirm(ctx.api, slug).await?;
        self.back()?.files = true;
        self.about_to_write(reserve)?;
        let issue = fixes::open_p0(ctx.api, slug, &title, &body).await?;
        ctx.audit(self, &format!("opened issue #{} to fix it", issue.number));
        Ok(issue)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Fake, audited, card, fixture, hold, looks, reach, ready, switch};
    use super::*;

    const OPENS: &str = "POST issues";

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    /// The boss installed 1.2.4 over 1.2.3 and restarts.
    async fn installed() -> (tempfile::TempDir, Profile, Repo, Fake) {
        let (root, p, repo) = fixture(false);
        let fake = ready();
        reach(&p, &repo, &fake, Stage::Publish).await;
        reach(&p, &repo, &fake, Stage::Restart).await;
        let trying = deploys::trying(&p).unwrap().unwrap();
        assert_eq!((trying.version, trying.before), (v("1.2.4"), v("1.2.3")));
        (root, p, repo, fake)
    }

    /// 1.2.4 didn't start, so what started it put 1.2.3 back.
    async fn didnt_start(why: &str) -> (tempfile::TempDir, Profile, Repo, Fake) {
        let (root, p, repo, fake) = installed().await;
        deploys::fail(&p, v("1.2.4"), Kind::Start, why).unwrap();
        (root, p, repo, fake)
    }

    #[tokio::test]
    async fn a_version_that_doesnt_start_goes_back_and_gets_one_p0_issue() {
        let (_root, p, repo, fake) = didnt_start("exit code: 101").await;
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(fake.called(OPENS), 1);
        let why = hold(&p, &repo);
        for said in [
            "v1.2.4 didn't start: exit code: 101",
            "goes on with v1.2.3",
            "Issue #90",
        ] {
            assert!(why.contains(said), "{why}");
        }
        assert_eq!(card(&p)["stage"], "restart");
        assert_eq!(fake.called("upgrade 1.2.4"), 1, "not installed again");
        let issue = fake.issue(90);
        assert_eq!(
            issue["title"],
            "Release v1.2.4 didn't start after its deploy"
        );
        let body = issue["body"].as_str().unwrap();
        assert!(body.contains("`exit code: 101`") && body.contains("went back to v1.2.3"));
        assert_eq!(
            audited(&p, "v1.2.4 didn't start"),
            2,
            "the step and the hold"
        );
        assert_eq!(audited(&p, "opened issue #90"), 1);
    }

    #[tokio::test]
    async fn a_version_that_doesnt_run_on_this_machine_is_never_swapped_in_and_gets_an_issue() {
        let (_root, p, repo) = fixture(false);
        let mut fake = ready();
        reach(&p, &repo, &fake, Stage::Publish).await;
        reach(&p, &repo, &fake, Stage::Deploy).await;
        fake.doesnt_run = Some("no such library");
        looks(&p, &repo, &fake, 2).await;
        let why = hold(&p, &repo);
        assert!(
            why.contains("v1.2.4 didn't start: no such library"),
            "{why}"
        );
        assert_eq!(fake.called(OPENS), 1);
        assert_eq!(deploys::trying(&p).unwrap(), None);
        assert!(deploys::refuse(&p, v("1.2.4")).is_err());
    }

    #[tokio::test]
    async fn a_version_that_fails_its_check_goes_back_and_gets_one_p0_issue() {
        let (_root, p, repo, mut fake) = installed().await;
        fake.running = Some("1.2.4");
        fake.fails_check = Some("the web UI doesn't answer");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(fake.called("go back 1.2.4 to 1.2.3"), 1);
        assert_eq!(fake.called(OPENS), 0, "first it goes back");
        let failed = "v1.2.4 failed its check: the web UI doesn't answer";
        assert!(hold(&p, &repo).contains(failed));

        fake.running = None;
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(fake.called(OPENS), 1);
        assert_eq!(fake.called("go back 1.2.4 to 1.2.3"), 1);
        let why = hold(&p, &repo);
        assert!(why.contains(failed) && why.contains("Issue #90"), "{why}");
        assert_eq!(
            audited(&p, "The boss goes back to v1.2.3"),
            2,
            "the step and the hold"
        );
        assert_eq!(audited(&p, "The boss goes on with v1.2.3"), 1);
    }

    #[tokio::test]
    async fn a_version_that_failed_its_check_goes_back_even_if_a_later_check_passes() {
        let (_root, p, repo, mut fake) = installed().await;
        fake.running = Some("1.2.4");
        fake.fails_check = Some("the web UI doesn't answer");
        looks(&p, &repo, &fake, 1).await;
        fake.fails_check = None;
        looks(&p, &repo, &fake, 2).await;
        assert_eq!(card(&p)["stage"], "restart");
        assert!(hold(&p, &repo).contains("v1.2.4 failed its check: the web UI doesn't answer"));
        fake.running = None;
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(fake.called(OPENS), 1);
        assert_eq!(audited(&p, "The boss goes on with v1.2.3"), 1);
    }

    #[tokio::test]
    async fn a_version_that_starts_after_its_failed_starts_couldnt_go_back_still_goes_back() {
        let (_root, p, repo, mut fake) = didnt_start("exit code: 101").await;
        // Going back failed, so it is still being tried, and its next start worked.
        fake.running = Some("1.2.4");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(fake.called("go back 1.2.4 to 1.2.3"), 1);
        assert_eq!(card(&p)["stage"], "restart");
        assert!(hold(&p, &repo).contains("v1.2.4 didn't start: exit code: 101"));
        assert!(deploys::refuse(&p, v("1.2.4")).is_err());
        fake.running = None;
        looks(&p, &repo, &fake, 2).await;
        assert_eq!(fake.called(OPENS), 1);
        assert!(hold(&p, &repo).contains("goes on with v1.2.3"));
        assert_eq!(deploys::trying(&p).unwrap(), None);
    }

    #[tokio::test]
    async fn a_failed_version_isnt_installed_again_after_a_restart_or_with_releases_turned_on_again()
     {
        let (root, p, repo, fake) = didnt_start("exit code: 101").await;
        looks(&p, &repo, &fake, 1).await;
        drop(p);
        let p = Profile::open_in(root.path(), "boss").unwrap();
        looks(&p, &repo, &fake, 2).await;
        switch(&p, &repo, false);
        switch(&p, &repo, true);
        assert_eq!(card(&p)["stage"], "trigger");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(fake.called("upgrade 1.2.4"), 1);
        assert_eq!(fake.called(OPENS), 1);
        let why = deploys::refuse(&p, v("1.2.4")).unwrap_err().to_string();
        assert!(why.contains("didn't start: exit code: 101"), "{why}");
        // Another agent of the same install.
        let other = Profile::open_in(root.path(), "other").unwrap();
        assert!(deploys::refuse(&other, v("1.2.4")).is_err());
    }

    #[tokio::test]
    async fn the_next_release_starts_once_the_issue_closes_and_installs_a_later_version() {
        let (_root, p, repo, fake) = didnt_start("exit code: 101").await;
        looks(&p, &repo, &fake, 1).await;
        fake.closes(90, "completed");
        looks(&p, &repo, &fake, 1).await;
        let shown = card(&p);
        assert_eq!(
            (&shown["stage"], &shown["hold"]),
            (&json!("trigger"), &json!(null))
        );
        assert_eq!(audited(&p, "issue #90 is closed"), 1);
        assert!(deploys::refuse(&p, v("1.2.4")).is_err());
        deploys::refuse(&p, v("1.2.5")).unwrap();
    }

    #[tokio::test]
    async fn an_open_issue_of_the_same_failure_is_used_again_but_not_a_copy_of_its_marker() {
        for (author, uses) in [("github-actions[bot]", true), ("someone", false)] {
            let (_root, p, repo, fake) = didnt_start("exit code: 101").await;
            let failed = deploys::failed(&p, v("1.2.4")).unwrap().unwrap();
            let body = json!(format!("It failed.\n{}", marker(&failed)));
            fake.opened(55, &json!("Release v1.2.2 didn't start"), &body, author);
            looks(&p, &repo, &fake, 2).await;
            assert_eq!(fake.called(OPENS), usize::from(!uses), "{author}");
            assert_eq!(audited(&p, "uses open issue #55"), usize::from(uses));
            assert_eq!(hold(&p, &repo).contains("Issue #55"), uses);
        }
        // GitHub made none when it asked, so one with the marker is still someone else's.
        let (_root, p, repo, mut fake) = didnt_start("exit code: 101").await;
        fake.rejected = Some(OPENS);
        looks(&p, &repo, &fake, 1).await;
        fake.rejected = None;
        let failed = deploys::failed(&p, v("1.2.4")).unwrap().unwrap();
        let body = json!(marker(&failed));
        fake.opened(55, &json!("Release v1.2.4 didn't start"), &body, "someone");
        looks(&p, &repo, &fake, 2).await;
        assert!(hold(&p, &repo).contains("Issue #90"));
        // Its own of an earlier version, which failed the same way.
        let (_root, p, repo, fake) = didnt_start("v1.2.4 gave exit code: 101").await;
        deploys::fail(&p, v("1.2.2"), Kind::Start, "v1.2.2 gave exit code: 1").unwrap();
        deploys::filed(&p, v("1.2.2"), 55).unwrap();
        fake.opened(55, &json!("Release"), &json!("Edited"), "boss");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(fake.called(OPENS), 0);
        assert!(hold(&p, &repo).contains("Issue #55"));
    }
}
