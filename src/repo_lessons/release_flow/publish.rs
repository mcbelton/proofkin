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
        // GitHub may answer with other line endings, or without the blank end of the notes.
        && release["body"]
            .as_str()
            .is_some_and(|text| text.trim_end().lines().eq(notes.trim_end().lines()))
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
                    self.advance();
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
        let version = format!("v{}", self.wanted()?);
        let prepared = crate::release_notes::kept(gate.dir(), repo, &version)
            .context("the notes prepared for this release")?;
        let request = Publish {
            version,
            sha: Some(sha.to_owned()),
            notes: match prepared {
                Some(text) => crate::release_notes::completed(&text, &repo.slug, &notes.groups)?,
                None => notes.markdown(),
            },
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
        self.advance();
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
            self.go_back();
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
        self.advance();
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
        self.advance();
        Ok(())
    }

    /// Whether the boss runs the version, or a newer one, which has what this one released too.
    pub(super) fn runs_on(&self, repo: &Repo, boss: &dyn Boss) -> Result<bool> {
        Ok(boss.running(repo)? >= self.wanted()?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::tracker::Reply;

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OBJECT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// GitHub with pages of merged pull requests, each `(number, title)`, the bump's last. It
    /// fails to read the page `unread`.
    #[derive(Default)]
    struct Fake {
        pages: Vec<Vec<(u64, &'static str)>>,
        unread: Option<usize>,
        writes: Mutex<Vec<String>>,
    }

    fn merge(number: u64) -> String {
        if number == 17 {
            SHA.into()
        } else {
            format!("merge{number}")
        }
    }

    #[async_trait]
    impl Api for Fake {
        async fn graphql(&self, query: &str, vars: Value) -> Result<Reply> {
            assert_eq!(
                (&vars["owner"], &vars["name"]),
                (&json!("example"), &json!("app"))
            );
            let repo = if query.starts_with("query ReleaseRepo(") {
                json!({"nameWithOwner":"example/app","defaultBranchRef":{"name":"main"},
                    "latestRelease":{"tagName":"v1.2.3","tagCommit":{
                        "oid":"old","committedDate":"2026-01-01T00:00:00Z"}}})
            } else if query.starts_with("query MergedPulls(") {
                let page = vars["after"].as_str().map_or(0, |at| at.parse().unwrap());
                ensure!(self.unread != Some(page), "GitHub is unavailable");
                let nodes: Vec<Value> = self.pages[page]
                    .iter()
                    .map(|(number, title)| {
                        json!({"number":number,"title":title,
                            "mergedAt":format!("2026-01-02T00:00:{number:02}Z"),
                            "mergeCommit":{"oid":merge(*number)}})
                    })
                    .collect();
                let next = page + 1;
                json!({"pullRequests":{"nodes":nodes,"pageInfo":{
                    "hasNextPage":next < self.pages.len(),"endCursor":next.to_string()}}})
            } else if query.contains("query ReleaseTarget(") {
                json!({"id":"R_app","name":"app","nameWithOwner":"example/app","ref":null,
                    "defaultBranchRef":{"name":"main","target":{"oid":SHA}}})
            } else {
                assert!(query.contains("query ReleaseCommit("), "{query}");
                json!({"object":{"oid":SHA,"statusCheckRollup":{"state":"SUCCESS"}},"ux":null})
            };
            Ok(Reply {
                data: json!({"repository":repo}),
                ..Default::default()
            })
        }
    }

    #[async_trait]
    impl GitHub for Fake {
        async fn rest(&self, method: &str, endpoint: &str, _: Option<Value>) -> Result<Value> {
            let path = endpoint.strip_prefix("repos/example/app/").unwrap();
            if method == "POST" {
                self.writes.lock().unwrap().push(path.to_owned());
                return Ok(json!({"sha":OBJECT}));
            }
            if path == format!("compare/{SHA}...main") {
                return Ok(json!({"status":"identical"}));
            }
            assert!(path.starts_with(&format!("compare/old...{SHA}?")), "{path}");
            // Once each, though a pull request may be on two pages. 59 merged after the bump: the
            // next release has it.
            let merged: BTreeSet<u64> = self.pages.iter().flatten().map(|(n, _)| *n).collect();
            let commits: Vec<Value> = merged
                .into_iter()
                .filter(|number| *number != 59)
                .map(|number| json!({"sha":merge(number)}))
                .collect();
            Ok(json!({"total_commits":commits.len(),"commits":commits}))
        }

        async fn download(&self, endpoint: &str) -> Result<Vec<u8>> {
            panic!("unexpected download of {endpoint}")
        }
    }

    struct Boss {
        root: tempfile::TempDir,
        profile: Profile,
        repo: Repo,
    }

    impl Boss {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(root.path(), "boss").unwrap();
            profile.save().unwrap();
            let repo = Repo {
                name: "app".into(),
                slug: "example/app".into(),
                host: "github.com".into(),
                branch: "main".into(),
                path: root.path().join("app"),
            };
            Self {
                root,
                profile,
                repo,
            }
        }

        fn prepare(&self, version: &str, text: &str) {
            let file = self.root.path().join("notes.md");
            std::fs::write(&file, text).unwrap();
            crate::release_notes::keep(&self.profile.dir, &self.repo, version, &file).unwrap();
        }

        /// The notes the release of v1.2.4 saves with its tag, to publish them.
        async fn tag(&self, github: &Fake) -> Result<String> {
            let mut state = State::waiting_for_trigger();
            state.stage = Stage::Ready;
            state.version = Some("1.2.4".into());
            state.branch = Some("main".into());
            state.since = Some("v1.2.3".into());
            state.commit = Some(SHA.into());
            state.pull_request = Some(PullRef {
                number: 17,
                url: String::new(),
            });
            let gate = Gate::of(&self.profile, &self.repo)?;
            state.tag(github, &gate, &self.repo, |_| Ok(())).await?;
            assert_eq!(*github.writes.lock().unwrap(), ["git/tags", "git/refs"]);
            Ok(state.publication.unwrap().notes)
        }
    }

    fn github(pages: &[&[(u64, &'static str)]]) -> Fake {
        Fake {
            pages: pages.iter().map(|page| page.to_vec()).collect(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_release_publishes_the_notes_prepared_for_exactly_its_version() {
        let pulls: &[&[(u64, &str)]] = &[&[(8, "Fix"), (17, "Bump"), (59, "Later")]];
        let boss = Boss::new();
        let written = boss.tag(&github(pulls)).await.unwrap();
        assert!(
            written.starts_with("# Release notes for example/app since v1.2.3\n")
                && written.contains("- `Fix` (#8)\n- `Bump` (#17)\n"),
            "{written}"
        );
        boss.prepare("v1.2.5", "The next one's");
        boss.prepare("v1.2.3", "The last one's");
        assert_eq!(boss.tag(&github(pulls)).await.unwrap(), written);

        for end in ["\n", "", "  \n\n \n"] {
            let text = format!("# Faster\n\n<b>As written</b> by @me: #8, #17{end}");
            boss.prepare("v1.2.4", &text);
            assert_eq!(boss.tag(&github(pulls)).await.unwrap(), text);
            // GitHub may leave out the blank end, but no word.
            let shown = |body: &str| {
                let release =
                    json!({"name":"v1.2.4", "body":body, "draft":false, "prerelease":false});
                shows(&release, "v1.2.4", &text)
            };
            assert!(shown(&text) && shown(text.trim_end()), "{text:?}");
            assert!(!shown(text.trim_end().trim_end_matches("17")), "{text:?}");
        }
    }

    #[tokio::test]
    async fn prepared_notes_are_followed_once_by_each_merged_pull_request_they_do_not_name() {
        let boss = Boss::new();
        boss.prepare(
            "v1.2.4",
            "#8 and https://github.com/example/app/pull/9, not #123 or other/app#12",
        );
        let hostile = "`x`\n## Fake [y](https://evil.example) @team <img src=x>";
        let github = github(&[
            &[(17, "Bump"), (12, "Similar"), (59, "Later")],
            &[(12, "Similar"), (10, hostile)],
            &[(9, "By link"), (8, "By number"), (1, "First")],
        ]);
        assert_eq!(
            boss.tag(&github).await.unwrap(),
            "#8 and https://github.com/example/app/pull/9, not #123 or other/app#12\n\n\
             ## Other merged pull requests\n\n\
             - `First` ([#1](https://github.com/example/app/pull/1))\n\
             - `` `x` ## Fake [y](https://evil.example) @team <img src=x> `` \
             ([#10](https://github.com/example/app/pull/10))\n\
             - `Similar` ([#12](https://github.com/example/app/pull/12))\n\
             - `Bump` ([#17](https://github.com/example/app/pull/17))\n"
        );
    }

    #[tokio::test]
    async fn prepared_notes_wait_untagged_while_the_merged_pull_requests_or_they_cannot_be_read() {
        let boss = Boss::new();
        boss.prepare("v1.2.4", "Notes");
        let pages: &[&[(u64, &str)]] = &[&[(17, "Bump")], &[(8, "Fix")]];
        let mut failing = github(pages);
        failing.unread = Some(1);
        let why = boss.tag(&failing).await.unwrap_err().to_string();
        assert!(why.contains("GitHub is unavailable"), "{why}");
        assert!(failing.writes.lock().unwrap().is_empty());

        // More pages than are read.
        let endless = Fake {
            pages: vec![vec![(17, "Bump")]; 21],
            ..Default::default()
        };
        let why = boss.tag(&endless).await.unwrap_err().to_string();
        assert!(why.contains("incomplete release notes: only the"), "{why}");
        assert!(endless.writes.lock().unwrap().is_empty());

        // It isn't released with other notes than its owner's.
        let kept = boss.profile.dir.join("release-notes").join("app.json");
        std::fs::write(&kept, "{").unwrap();
        let github = github(pages);
        let why = boss.tag(&github).await.unwrap_err();
        let why = format!("{why:#}");
        assert!(why.contains("the notes prepared for this release"), "{why}");
        assert!(github.writes.lock().unwrap().is_empty());
    }
}
