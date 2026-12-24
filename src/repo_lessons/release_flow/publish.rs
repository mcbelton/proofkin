//! Checkpoint the intended tag, release edit and installation before each visible write.

use std::collections::BTreeMap;
use std::time::Duration;

use super::*;
use crate::evidence::sha256_hex;
use crate::release_publish::{self, Prepared, Publish, SUMS};
use crate::upgrade::{self, ATTESTATIONS};

const WAIT: Duration = Duration::from_secs(90 * 60);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Publication {
    prepared: Prepared,
    notes: String,
    checked: Option<Checked>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Checked {
    id: u64,
    assets: BTreeMap<String, u64>,
    manifest: String,
}

// The build matrix in release.yml, including both Windows symbols archives.
fn archives() -> Vec<String> {
    let mut names = Vec::new();
    for target in [
        "x86_64-pc-windows-msvc",
        "aarch64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ] {
        let windows = target.contains("-windows-");
        names.push(upgrade::archive_name(target, windows));
        if windows {
            names.push(format!("proofkin-{target}-symbols.zip"));
        }
    }
    names
}

fn assets(release: &Value) -> Result<BTreeMap<String, u64>> {
    let mut assets = BTreeMap::new();
    for asset in release["assets"]
        .as_array()
        .context("missing release assets")?
    {
        let name = asset["name"].as_str().context("unnamed release asset")?;
        let id = asset["id"]
            .as_u64()
            .with_context(|| format!("missing asset id for {name}"))?;
        ensure!(
            assets.insert(name.to_owned(), id).is_none(),
            "duplicate asset {name}"
        );
    }
    for name in [SUMS, ATTESTATIONS, "install.sh", "install.ps1"]
        .into_iter()
        .chain(archives().iter().map(String::as_str))
    {
        ensure!(assets.contains_key(name), "release is missing {name}");
    }
    Ok(assets)
}

impl State {
    fn wanted(&self) -> Result<Version> {
        self.version
            .as_deref()
            .context("missing release version")?
            .parse()
    }

    pub(super) async fn tag(
        &mut self,
        api: &impl GitHub,
        repo: &Repo,
        reserve: impl FnOnce(&State) -> Result<()>,
    ) -> Result<()> {
        let branch = self.branch.as_deref().context("missing default branch")?;
        let sha = self.commit.as_deref().context("missing merge commit")?;
        ensure!(
            super::super::full_commit(sha),
            "incomplete merge commit {sha}"
        );
        let bump = self
            .pull_request
            .as_ref()
            .context("missing bump pull request")?
            .number;
        // Refresh the entire list, not just the changes that fired the trigger. Later
        // merges on the branch belong to the next tag, not this bump's commit.
        let mut notes = crate::release_notes::notes(api, &repo.slug, None).await?;
        ensure!(
            notes.repo.eq_ignore_ascii_case(&repo.slug)
                && notes.branch == branch
                && Some(&notes.since) == self.since.as_ref(),
            "repository, default branch or latest release changed before tagging"
        );
        ensure!(
            notes.notes.is_empty(),
            "incomplete release notes: {}",
            notes.notes.join("; ")
        );
        let cutoff = notes
            .groups
            .iter()
            .flat_map(|g| &g.pull_requests)
            .find(|pr| pr.number == bump)
            .with_context(|| format!("release notes are missing bump #{bump}"))?
            .merged_at
            .clone();
        let quote = |title: &str| crate::outbound::code_span(&title.replace(['\r', '\n'], " "), 0);
        for group in &mut notes.groups {
            group.pull_requests.retain(|pr| pr.merged_at <= cutoff);
            for pr in &mut group.pull_requests {
                pr.title = quote(&pr.title);
                for issue in &mut pr.issues {
                    issue.title = quote(&issue.title);
                }
            }
        }
        notes.groups.retain(|g| !g.pull_requests.is_empty());
        let request = Publish {
            version: format!("v{}", self.wanted()?),
            sha: Some(sha.to_owned()),
            notes: notes.markdown(),
            wait: WAIT,
            poll: release_publish::POLL,
        };
        let prepared = release_publish::prepare(api, &repo.slug, &request, Some(branch)).await?;
        self.publication = Some(Publication {
            prepared: prepared.clone(),
            notes: request.notes,
            checked: None,
        });
        self.enter(Stage::Publish);
        reserve(self)?;
        prepared.push(api).await
    }

    pub(super) async fn publish(
        &mut self,
        api: &dyn GitHub,
        reserve: impl FnOnce(&State) -> Result<()>,
    ) -> Result<()> {
        let publication = self.publication.as_mut().context("missing saved tag")?;
        let tagged = publication.prepared.confirmed(api).await?;
        let elapsed = || Duration::from_millis(now_ms().saturating_sub(self.entered_ms));
        if !tagged
            .workflows(
                WAIT,
                elapsed,
                Some(upgrade::attestation::WORKFLOW),
                &mut |_| {},
            )
            .await?
        {
            return Ok(());
        }
        let (id, release) = tagged.find_release().await?;
        let assets = assets(&release)?;
        let (_, manifest) = tagged
            .check_assets(&release, &mut |_| {})
            .await?
            .context("could not check SHA256SUMS")?;
        publication.checked = Some(Checked {
            id,
            assets,
            manifest,
        });
        let prepared = publication.prepared.clone();
        let tagged = prepared.confirmed(api).await?;
        self.enter(Stage::Verify);
        reserve(self)?;
        let publication = self.publication.as_ref().context("missing saved tag")?;
        tagged
            .set_notes(id, &publication.prepared.title, &publication.notes)
            .await?;
        Ok(())
    }

    pub(super) async fn verify(&mut self, api: &dyn GitHub, boss: &dyn Boss) -> Result<()> {
        let publication = self.publication.as_ref().context("missing saved tag")?;
        let prepared = &publication.prepared;
        let checked = publication
            .checked
            .as_ref()
            .context("missing checked assets")?;
        prepared.confirmed(api).await?;
        let repo = &prepared.repo;
        let tag = &prepared.tag;
        // Both `--upgrade` and `--upgrade X.Y.Z` must find exactly the release we edited.
        let mut urls = BTreeMap::new();
        for path in ["latest".to_owned(), format!("tags/{tag}")] {
            let release = api
                .rest("GET", &format!("repos/{repo}/releases/{path}"), None)
                .await?;
            ensure!(
                release["tag_name"] == *tag
                    && release["id"] == checked.id
                    && release["draft"] == false
                    && release["prerelease"] == false
                    && release["body"]
                        .as_str()
                        .is_some_and(|text| text.lines().eq(publication.notes.lines()))
                    && release["name"] == prepared.title,
                "--upgrade path {path} does not show the published release {tag} and its notes"
            );
            ensure!(
                assets(&release)? == checked.assets,
                "assets changed on {path} for {tag}"
            );
            for asset in release["assets"].as_array().context("missing assets")? {
                let name = asset["name"].as_str().context("missing asset name")?;
                let url = format!("https://github.com/{repo}/releases/download/{tag}/{name}");
                ensure!(
                    asset["browser_download_url"] == url,
                    "missing or wrong --upgrade URL for {name} on {path}"
                );
                urls.insert(name.to_string(), url);
            }
        }
        let sums = boss.upgrade_file(SUMS, &urls[SUMS]).await?;
        ensure!(
            sha256_hex(&sums) == checked.manifest,
            "--upgrade got different {SUMS}"
        );
        let bundles = boss.upgrade_file(ATTESTATIONS, &urls[ATTESTATIONS]).await?;
        ensure!(
            upgrade::checksum_matches(&sums, ATTESTATIONS, &bundles),
            "bad --upgrade checksum for {ATTESTATIONS}"
        );
        let attested = boss
            .attest(repo, &bundles)
            .context("checking ATTESTATIONS.jsonl")?;
        ensure!(
            attested.version == self.wanted()?,
            "attestation is not for {tag}"
        );
        for name in archives() {
            let bytes = boss.upgrade_file(&name, &urls[&name]).await?;
            ensure!(
                upgrade::checksum_matches(&sums, &name, &bytes),
                "bad --upgrade checksum for {name}"
            );
            ensure!(
                attested.covers(&bytes),
                "{tag}'s attestation does not cover {name}"
            );
        }
        self.enter(Stage::Deploy);
        Ok(())
    }

    pub(super) async fn deploy(
        &mut self,
        repo: &Repo,
        boss: &dyn Boss,
        mut reserve: impl FnMut(&State) -> Result<()> + Send,
    ) -> Result<()> {
        let wanted = self.wanted()?;
        let running = boss.running(repo)?;
        if running == wanted {
            self.enter(Stage::Deployed);
            return Ok(());
        }
        if self.stage == Stage::Restart
            && let Some(why) = &self.hold
        {
            bail!("{why}");
        }
        ensure!(
            self.stage != Stage::Restart && running < wanted,
            "expected the boss to be running v{wanted}, but it runs v{running}; check the upgrade and restart"
        );
        boss.upgrade(wanted, &mut || {
            self.enter(Stage::Restart);
            reserve(self)
        })
        .await
    }
}
