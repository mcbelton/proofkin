//! Checkpoint the intended tag, release edit and installation before each visible write.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::evidence::sha256_hex;
use crate::release_publish::{self, Prepared, Publish, SUMS};
use crate::upgrade::{self, ATTESTATIONS};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Publication {
    prepared: Prepared,
    notes: String,
    /// GitHub took the tag.
    #[serde(default)]
    tagged: bool,
    checked: Option<Checked>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) back: Option<Back>,
}

/// What was done once the boss went back to the version before this one.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(super) struct Back {
    /// The audit log says so.
    pub told: bool,
    /// It was about to open an issue. A look after a crash finds that issue.
    pub files: bool,
    pub issue: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Checked {
    id: u64,
    assets: BTreeMap<String, u64>,
    manifest: String,
    /// What the release said before our edit, to tell a lost edit from someone else's.
    #[serde(default)]
    before: Option<Value>,
    #[serde(default)]
    edited: bool,
}

/// The release fields our edit sets.
fn edits(release: &Value) -> Value {
    json!({"name":release["name"], "body":release["body"], "draft":release["draft"],
        "prerelease":release["prerelease"]})
}

fn shows(release: &Value, title: &str, notes: &str) -> bool {
    release["draft"] == false
        && release["prerelease"] == false
        && release["name"] == title
        // GitHub may answer with other line endings.
        && release["body"]
            .as_str()
            .is_some_and(|text| text.lines().eq(notes.lines()))
}

/// Every commit `sha` has that `since` doesn't.
async fn commits(api: &dyn GitHub, repo: &str, since: &str, sha: &str) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for page in 1..=100 {
        let path = format!("repos/{repo}/compare/{since}...{sha}?per_page=100&page={page}");
        let answer = api.rest("GET", &path, None).await?;
        let rows = answer["commits"]
            .as_array()
            .context("missing release commits")?;
        found.extend(
            rows.iter()
                .filter_map(|c| c["sha"].as_str())
                .map(str::to_owned),
        );
        if answer["total_commits"].as_u64() == Some(found.len() as u64) {
            return Ok(found);
        }
        if rows.is_empty() {
            break;
        }
    }
    bail!("GitHub listed only some of the commits between {since} and {sha}")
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
    /// What of the release was already done, for a release that stops.
    pub(super) fn done(&self) -> String {
        let mut done = Vec::new();
        if let Some(plan) = self.plan_id {
            done.push(format!("Plan {plan} was started for the version bump"));
        }
        if let Some(pull) = &self.pull_request {
            done.push(format!("pull request #{} was opened", pull.number));
        }
        if let Some(commit) = &self.commit {
            done.push(format!(
                "it merged as commit {}",
                release_publish::short(commit)
            ));
        }
        if let Some(publication) = &self.publication {
            let tag = &publication.prepared.tag;
            done.push(if publication.tagged {
                format!("tag {tag} was made")
            } else {
                format!("tag {tag} isn't confirmed on GitHub")
            });
            if publication.checked.as_ref().is_some_and(|c| c.edited) {
                done.push("the release was published".into());
            }
        }
        if self.stage == Stage::Restart {
            done.push("its upgrade was started".into());
        }
        if done.is_empty() {
            return "Nothing was done yet".into();
        }
        format!("Already done: {}", done.join("; "))
    }

    pub(super) fn wanted(&self) -> Result<Version> {
        self.version
            .as_deref()
            .context("missing release version")?
            .parse()
    }

    /// The SHA-256 of the SHA256SUMS that was verified.
    pub(super) fn manifest(&self) -> Result<&str> {
        let checked = self.publication.as_ref().and_then(|p| p.checked.as_ref());
        Ok(&checked.context("missing checked assets")?.manifest)
    }

    pub(super) async fn tag(
        &mut self,
        api: &impl GitHub,
        gate: &Gate<'_>,
        repo: &Repo,
        reserve: impl FnOnce(&State) -> Result<()>,
    ) -> Result<()> {
        // What was done about the checks before the tag says nothing about its workflow.
        self.pauses.failed_jobs_rerun = false;
        self.pauses.repair.over();
        // GitHub may have been slow to show a tag that an earlier try made.
        if let Some(saved) = &mut self.publication {
            match saved.prepared.confirmed(api, gate).await {
                Ok(_) => {
                    saved.tagged = true;
                    self.enter(Stage::Publish);
                    return Ok(());
                }
                // GitHub took it once, so it isn't made again.
                Err(error) if saved.tagged => return Err(error),
                Err(_) => {}
            }
        }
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
        let released = commits(api, &repo.slug, &notes.since_commit, sha).await?;
        let mut listed = BTreeSet::new();
        for pr in notes.groups.iter().flat_map(|g| &g.pull_requests) {
            let merge = pr
                .merge_commit
                .as_ref()
                .with_context(|| format!("GitHub didn't say which commit merged #{}", pr.number))?;
            if released.contains(merge) {
                listed.insert(pr.number);
            }
        }
        ensure!(
            listed.contains(&bump),
            "release notes are missing bump #{bump}"
        );
        let quote = |title: &str| crate::outbound::code_span(&title.replace(['\r', '\n'], " "), 0);
        for group in &mut notes.groups {
            group.pull_requests.retain(|pr| listed.contains(&pr.number));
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
        let prepared =
            release_publish::prepare(api, gate, &repo.slug, &request, Some(branch)).await?;
        self.publication = Some(Publication {
            prepared: prepared.clone(),
            notes: request.notes,
            tagged: false,
            checked: None,
            back: None,
        });
        self.enter(Stage::Publish);
        reserve(self)?;
        prepared.push(api, gate).await?;
        if let Some(publication) = &mut self.publication {
            publication.tagged = true;
        }
        Ok(())
    }

    /// The saved tag, which GitHub shows: none when it was never made, and the release then checks
    /// its commit again before another try.
    pub(super) async fn saved_tag(
        &mut self,
        api: &dyn GitHub,
        gate: &Gate<'_>,
    ) -> Result<Option<Prepared>> {
        let publication = self.publication.as_mut().context("missing saved tag")?;
        if !publication.tagged && publication.prepared.absent(api, gate).await? {
            self.enter(Stage::Checks);
            return Ok(None);
        }
        publication.prepared.confirmed(api, gate).await?;
        publication.tagged = true;
        Ok(Some(publication.prepared.clone()))
    }

    /// Checks the release that the tag's workflow made, once it passed ([`super::repairs`]), and
    /// publishes it. A missing or wrong asset or checksum is never repaired: it needs the owner.
    pub(super) async fn publish(
        &mut self,
        api: &dyn GitHub,
        gate: &Gate<'_>,
        reserve: impl FnOnce(&State) -> Result<()>,
    ) -> Result<()> {
        let publication = self.publication.as_mut().context("missing saved tag")?;
        let tagged = publication.prepared.tagged(api, gate);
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
            before: Some(edits(&release)),
            edited: false,
        });
        let prepared = publication.prepared.clone();
        let tagged = prepared.confirmed(api, gate).await?;
        self.enter(Stage::Verify);
        reserve(self)?;
        let publication = self.publication.as_ref().context("missing saved tag")?;
        tagged
            .set_notes(id, &publication.prepared.title, &publication.notes)
            .await?;
        if let Some(checked) = self.publication.as_mut().and_then(|p| p.checked.as_mut()) {
            checked.edited = true;
        }
        Ok(())
    }

    pub(super) async fn verify(
        &mut self,
        api: &dyn GitHub,
        gate: &Gate<'_>,
        boss: &dyn Boss,
    ) -> Result<()> {
        let wanted = self.wanted()?;
        let publication = self.publication.as_mut().context("missing saved tag")?;
        let (prepared, notes) = (&publication.prepared, &publication.notes);
        let checked = publication
            .checked
            .as_mut()
            .context("missing checked assets")?;
        let tagged = prepared.confirmed(api, gate).await?;
        let repo = &prepared.repo;
        let tag = &prepared.tag;
        if !checked.edited
            && let Some(before) = &checked.before
        {
            let release = api
                .rest(
                    "GET",
                    &format!("repos/{repo}/releases/{}", checked.id),
                    None,
                )
                .await?;
            if !shows(&release, &prepared.title, notes) {
                ensure!(
                    release["tag_name"] == *tag
                        && edits(&release) == *before
                        && assets(&release)? == checked.assets,
                    "release {tag} changed on GitHub before its notes were published"
                );
                tagged.set_notes(checked.id, &prepared.title, notes).await?;
            }
            checked.edited = true;
        }
        // Both `--upgrade` and `--upgrade X.Y.Z` must find exactly the release we edited.
        let mut urls = BTreeMap::new();
        for path in ["latest".to_owned(), format!("tags/{tag}")] {
            let release = api
                .rest("GET", &format!("repos/{repo}/releases/{path}"), None)
                .await?;
            ensure!(
                release["tag_name"] == *tag
                    && release["id"] == checked.id
                    && shows(&release, &prepared.title, notes),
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
        ensure!(attested.version == wanted, "attestation is not for {tag}");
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
}
