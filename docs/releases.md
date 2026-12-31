# Releases: the boss cuts, checks, publishes and deploys a release

Automatic releases are **off by default** for each linked github.com repository. With the
flow on, the owner's boss running the web UI checks for work in the background. It
starts a version bump plan, follows its pull request, checks the merge commit, publishes
the release and verifies it before upgrading. A hold appears in **Needs you**.

The flow expects an existing `vX.Y.Z` release, a Rust package with `Cargo.toml` and
`Cargo.lock`, and [Proofkin's release workflow and assets](#publish). Only a release
build of the boss can [deploy](#deploy) itself. **`mcbelton/proofkin` is protected**:
neither automatic releases nor `proofkin release publish` can publish to it.

- [Turning it on](#turning-it-on)
- [When a release starts](#when-a-release-starts)
- [The bump and its sign-off policy](#the-bump-and-its-sign-off-policy)
- [The checks on the merge commit](#the-checks-on-the-merge-commit)
- [Publish](#publish)
- [Deploy](#deploy)
- [The release card](#the-release-card)
- [After a restart](#after-a-restart)

## Turning it on

Each linked repository keeps its own release flow settings in the profile, next to its other
per-repository settings, so they survive a restart of the agent. There are three:

- whether the flow is **on** (it is off until you turn it on);
- **when a release starts** (below);
- the **required workflows** the boss waits for on the default branch. Without any, they are
  the workflows the branch's protection requires.

`proofkin release auto` shows and changes them:

```text
proofkin release auto [on|off|show] --repo <REPO> --profile <PROFILE>
    [--after <N> | --after-set | --urgent | --schedule <WHEN>]
    [--workflow <NAME> ... | --branch-protection]
    [--json]
```

| Option | What it does |
| --- | --- |
| `on`, `off`, `show` | Turn the flow on or off, or only show its settings. With none of them and no other option, it shows the settings. |
| `--repo REPO` | The repository: its linked folder's name, or `owner/repo`. |
| `--after N` | Start a release after N merged items. |
| `--after-set` | Start a release after a completed set of items. This is the default trigger. |
| `--urgent` | Start a release at the next look, within about five minutes, when a P0 or P1 item has merged. |
| `--schedule WHEN` | Start a release on a schedule, in the syntax of [scheduled plans](plans.md#scheduled-plans), such as `"weekdays 08:30"`. |
| `--workflow NAME` | A workflow to wait for on the default branch. Repeat it for several. |
| `--branch-protection` | Wait for the workflows the branch's protection requires again (the default). |
| `--json` | Print the settings as JSON. |

Changing the trigger or the workflows alone keeps the switch as it was. Turning the
flow off stops polling and automatic sign-off, not a plan already running. While a release
it tagged is unfinished, the boss's ordinary upgrade check doesn't install that version,
even with the flow off.

The flow needs a repository on github.com: it refuses GitHub Enterprise Server.

```powershell
proofkin release auto show --repo acme/shop --profile boss
proofkin release auto on --repo acme/shop --after 5 --profile boss
proofkin release auto --repo acme/shop --workflow ci --workflow windows --workflow ux --profile boss
proofkin release auto on --repo shop --schedule "weekdays 08:30" --profile boss
proofkin release auto off --repo acme/shop --profile boss
```

In **Settings → GitHub and the tracker → Automatic releases**, choose **Edit releases**
for the repository. Choose a trigger, check **Enable automatic releases**, then
**Save release settings** and confirm. The form leaves the workflow list unchanged.
Use the command or the signed-in web API to change it:

- `GET /api/repos/{name}/release-auto`
- `PUT /api/repos/{name}/release-auto`

`{name}` is the linked folder's name. Both answer the settings:

```json
{
  "enabled": false,
  "trigger": "after-set",
  "workflows": []
}
```

`trigger` is `"after-set"`, `"urgent"`, `{"after": 5}` or `{"schedule": "daily 09:00"}`. An
empty `workflows` means the branch's protection. `PUT` takes a partial update, so it can send
only the fields to change, and it refuses an invalid one, saying why, and saves nothing.

## When a release starts

The boss looks about every five minutes at pull requests merged into the default branch
since the latest published release. If GitHub can't list them all, it holds rather than
decide from part of them. Choose one trigger:

- **After N merged items** (`--after N`): at least N distinct pull requests have merged.
- **After a set** (`--after-set`): a merged pull request or an issue it closed belongs
  to a closed GitHub milestone, or the repository's active
  [backlog run](board-items.md#the-backlog-run-3616) (#3616) has finished a set and is
  waiting for a release, with at least one pull request merged since the last release.
- **As soon as it sees a P0 or P1 item** (`--urgent`): a merged pull request or an issue
  it closed has the `P0` or `P1` label.
- **On a schedule** (`--schedule WHEN`): at the next scheduled time in the boss's
  local time, if at least one pull request has merged.

The flow never changes what goes into a release; that is the backlog's sets.

## The bump and its sign-off policy

The boss increments the patch number (`v1.2.3` becomes `v1.2.4`). It redrafts the
repository's last merged bump plan, or drafts a new one if there is none. It submits
three steps: the version edit, `approve @me` for that edit, then the
[pull request](pull-request-steps.md).

Only this run's designated sign-off uses the **bump sign-off policy**, without a model (see
[Trust, privacy and compliance](trust.md#the-boss-approving-a-sign-off-by-itself)):

- It approves **only** a verified, signed patch for that repository changing exactly
  the root package's `version` in `Cargo.toml` and the same local package's `version`
  in `Cargo.lock`, both from the expected old version to the new one. It reads that
  package's whole entry in `Cargo.lock` at the signed base commit, to see that it is local.
- It **refuses** any other diff: another file, another line in those two files, a deleted or
  renamed file. A refusal leaves the decision to you, even with model delegation on.
- It **audits each decision**: the approval and each refusal go in the audit log
  ([commands](commands.md#audit-log)), with its reason. An approval says that the policy
  gave it, and no person.

In a repository that
[keeps sign-offs with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner), or with
`delegate: off` in the bump's plan, the policy doesn't answer: the sign-off waits for you. One
that keeps merges leaves the bump's pull request for you to merge.

If the plan is stopped and resumed, the release follows the run that resumed it, and its
sign-off is yours. To **give up a bump** before it is tagged, stop its plan or close its pull
request, wait for the hold, then turn automatic releases off and back on. The audit log
records it, and the flow waits for its trigger again.

## The checks on the merge commit

In Proofkin's own repository, the bump's pull request skips CI's long jobs (#4838): the tests
on Linux and Windows, the image and the latency check. `scripts/ci_version_bump.py` tells both
workflows that its whole diff is the package's own version line in `Cargo.toml` and in
`Cargo.lock`. `fmt-clippy` still runs, and the required checks pass on its result, saying that
main runs the skipped jobs. Main runs everything on the merge commit, and the tag waits for it.
[How long CI takes](troubleshooting.md#how-long-ci-takes) has the rule. Another repository's
CI runs what its own workflows say.

When the bump's pull request has merged, the boss waits for the default branch's required
workflows (the ones `--workflow` names, else those the branch's protection requires) to
finish on the **merge commit**.

- Unfinished runs wait. So does a missing one, for up to 90 minutes; then the release is
  held until it runs on that commit or you correct the required workflows. Unreadable or
  empty branch requirements hold the release; fix access or name the GitHub Actions
  workflows with `--workflow`.
- A skipped or neutral check passes branch protection, as on GitHub. A workflow you named
  with `--workflow` must succeed.
- A failed check **holds** the release in **Needs you** with the workflow, commit and
  conclusion. The release flow checks again but **never requests a rerun**, even for
  a known flake. You or another service can rerun the check on that commit.
- When all pass, the release becomes ready. The boss checks again before tagging,
  including after a restart.

## Publish

When the checks pass, the boss runs the repository's publish as
[`proofkin release publish`](lifecycle.md#when-a-task-branch-is-done-with) does, with the
notes `proofkin release notes` writes for the pull requests whose merge commits the tag has
and the last release doesn't, including those merged while the plan ran:

1. It checks the commit's combined CI status and, if present, its UX workflow. It tags
   the merge commit, never moves or adopts an existing tag, and waits up to 90 minutes
   for the tag's workflows, including `.github/workflows/release.yml`.
2. It requires `SHA256SUMS`, `ATTESTATIONS.jsonl`, both install scripts, x64 and Arm64
   builds for Windows and Linux, both Windows symbols archives and the Arm64 macOS build.
   It checks every other asset against `SHA256SUMS`.
3. It sets the release's title and notes and makes it the latest release.

The boss checks that Latest and the version-specific `--upgrade` lookup both show the
published release, notes and assets. It downloads the manifest, attestations and archives
from their public GitHub URLs without a token, checks their hashes and verifies the
archives' build provenance. It does not run the install scripts. A failure holds the
release in **Needs you**. A tag already made stays.

## Deploy

The boss upgrades only from the GitHub repository that built it. When idle, it checks
its upgrade pin and that its configured release source, which can be a mirror, offers the
expected version with the verified `SHA256SUMS` and an attested build for its machine. It
then installs that version and restarts. Deployment is complete when the running boss reports
the new version. A source build cannot upgrade itself.

[Automatic peer upgrades](plans.md) are separate and off by default. With
`proofkin plans upgrade-peers on --profile boss`, older peers that allow the boss to
upgrade them follow it when idle. The release does not wait for each peer.

## The release card

**Tasks → Releases** shows each enabled repository, the version once chosen, the current
stage and how long it has been there. A **Needs you** item opens the card and shows the
hold reason, including when the boss can't sign in to GitHub. **Bump plan** opens the plan or its saved run. After deployment, the card
returns to waiting for the next trigger once Latest catches up.

## After a restart

The boss saves the stage with the profile (`GET /api/repos/{name}/release`). It follows
the saved plan, pull request, merge commit or tag after a restart. A failed check stays
in **Needs you** until it passes. If drafting was interrupted before the plan was saved,
turn automatic releases off and back on to retry. For a hold during publication,
verification or before installation, check what happened and correct the problem first,
then turn the flow off and back on. The boss checkpoints before creating the tag
reference, editing the release or installing. When you resume, it makes the tag or the
release edit again only if GitHub shows that it never happened, and never over someone
else's change. It never repeats an installation: if that or the restart failed, finish it
manually.

[Releasing](develop.md#releasing) shows how Proofkin's own releases are made, and
[the lifecycle](lifecycle.md#when-a-task-branch-is-done-with) has the `release notes` and
`release publish` commands this flow runs.
