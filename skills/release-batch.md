---
name: release-batch
description: "Releasing a batch of merged changes: version gates, the version bump, the tag, the release's assets verified, the boss deployed and the workers upgraded"
---
# Release a batch

**When it applies**: every item of a batch has merged, the default branch's CI is green, and
the batch goes out as one release. The `release-notes` skill writes its notes and chooses
its version. **What it checks**: before each step, the gate that step names. Stop at the
first gate that fails, and say why.

1. **The batch.** The changes merged since the last release (`proofkin release notes`) are
   the batch's, with nothing half done. The default branch's CI is green on its head.
2. **Version gates.** Code that works only with peers on a newer release checks the peer's
   version first. Each gate the batch added names the version this release gets. Fix a gate
   that names a later or unreleased version before you go on, and check that older peers
   still get what they had.
3. **Bump.** Change only the project's version lines (its manifests and the lockfile's own
   entry) to the version the owner accepted. Its pull request merges once CI is green.
4. **Tag.** `proofkin release publish vX.Y.Z --notes FILE` tags the bump's merge commit on
   the default branch. It does so only when the tag doesn't exist, that commit's CI is
   green, and, when the commit has the UX check (`.github/workflows/ux.yml`), its latest
   run on that commit passed: a commit with no ux run isn't tagged. Never move or reuse a
   tag.
5. **Verify the assets.** The tag's release workflow builds the assets. Every asset matches
   `SHA256SUMS`, every platform's archive is there, and the release shows as Latest. If
   something fails after the tag, stop: the tag stays, and a person finishes the release.
6. **Deploy the boss.** Upgrade the agent that runs the plans first (`proofkin --upgrade`,
   or its container image's new version). Check that it runs the release and that its
   plans and pull requests go on.
7. **Upgrade the workers.** Upgrade them through the peer upgrade, a few at a time. Never
   upgrade a worker in the middle of a step: let the step finish first. Paused workers are
   unavailable; upgrade them when their owners bring them back. Check that each one runs
   the release, then run the batch's live checks on them. Their run's evidence is the
   release's proof.

## Report

The version and the gates you checked, the bump's pull request, the tag and its commit, the
assets you checked, the release the boss and each worker run, the live checks' run, and what
is left for a person.
