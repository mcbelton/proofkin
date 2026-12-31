# Releases: the boss cuts, checks, publishes and deploys a release

Automatic releases are **off by default** for each linked github.com repository. With the
flow on, the owner's boss running the web UI checks for work in the background. It
starts a version bump plan, follows its pull request, checks the merge commit, publishes
the release and verifies it before upgrading. When a check fails, the release
[pauses to be fixed](#when-a-check-fails-paused-being-fixed) and goes on by itself. What the
boss can't or mustn't repair appears in **Needs you**.

The flow expects an existing `vX.Y.Z` release, a Rust package with `Cargo.toml` and
`Cargo.lock`, and [Proofkin's release workflow and assets](#publish). Only a release
build of the boss can [deploy](#deploy) itself. **`mcbelton/proofkin` is protected**:
neither automatic releases nor `proofkin release publish` can publish to it, unless its
owner [allows it](#releasing-a-protected-repository) on one boss.

- [Turning it on](#turning-it-on)
- [Releasing a protected repository](#releasing-a-protected-repository)
- [The stages of a protected repository's release](#the-stages-of-a-protected-repositorys-release)
- [When a release starts](#when-a-release-starts)
- [The bump and its sign-off policy](#the-bump-and-its-sign-off-policy)
- [When the bump's checks fail](#when-the-bumps-checks-fail)
- [Preparing the notes](#preparing-the-notes)
- [The checks on the merge commit](#the-checks-on-the-merge-commit)
- [Pausing a release](#pausing-a-release)
- [Publish](#publish)
- [When the tag's workflow fails](#when-the-tags-workflow-fails)
- [Deploy](#deploy)
- [When a check fails: Paused, being fixed](#when-a-check-fails-paused-being-fixed)
- [When the release becomes yours](#when-the-release-becomes-yours)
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
    [--allow-protected]
    [--after <N> | --after-set | --urgent | --schedule <WHEN>]
    [--workflow <NAME> ... | --branch-protection]
    [--json]
```

| Option | What it does |
| --- | --- |
| `on`, `off`, `show` | Turn the flow on or off, or only show its settings. With none of them and no other option, it shows the settings. |
| `--repo REPO` | The repository: its linked folder's name, or `owner/repo`. |
| `--allow-protected` | With `on`: allow releases of a [protected repository](#releasing-a-protected-repository) such as `mcbelton/proofkin`, for this repository on this boss. Needs the `admin` or `maintain` role. `off` removes it. |
| `--after N` | Start a release after N merged items. |
| `--after-set` | Start a release after a completed set of items. This is the default trigger. |
| `--urgent` | Start a release at the next look, within about five minutes, when a P0 or P1 item has merged. |
| `--schedule WHEN` | Start a release on a schedule, in the syntax of [scheduled plans](plans.md#scheduled-plans), such as `"weekdays 08:30"`. |
| `--workflow NAME` | A workflow that has to pass on the bump's merge commit itself, by its name or its file's (`ci` or `ci.yml`). Repeat it for several. They replace the ones the branch's protection requires. |
| `--branch-protection` | Wait for the workflows the branch's protection requires again (the default). |
| `--json` | Print the settings as JSON. |

While releases are on, the command's `release:` line shows the version, the stage and what the
release waits for or why it is on hold, such as
`release: v1.2.4, stage checks, waits for windows (in progress), ux (no run yet)`. Once the boss
runs the release, the line also gives the upgrade of each
[other agent on its machine](#the-other-agents-on-the-machine), such as
`agents on this machine, to v1.2.4: ada upgraded; bob busy (it upgrades once it is idle)`.
While the release is [paused](#pausing-a-release), the line says who paused it, or what is being
fixed and what the release waits for, instead of the workflows, such as `paused by hand by ann
from the web UI`. `--json` prints the settings only.

Changing the trigger or the workflows alone keeps the switch as it was. Turning the
flow off stops polling and automatic sign-off, not a plan already running. While a release
it tagged is unfinished, the boss's ordinary upgrade check doesn't install that version, or
one [it takes the place of](#when-the-tags-workflow-fails), even with the flow off.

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
  "workflows": [],
  "protected": false,
  "protected_allowed": false,
  "protected_by": null,
  "protected_at": null
}
```

`trigger` is `"after-set"`, `"urgent"`, `{"after": 5}` or `{"schedule": "daily 09:00"}`. An
empty `workflows` means the branch's protection. `PUT` takes a partial update, so it can send
only the fields to change, and it refuses an invalid one, saying why, and saves nothing. The
`protected` fields are answers only: `PUT` takes `allow_protected` instead
([below](#releasing-a-protected-repository)).

## Releasing a protected repository

([#4742](https://github.com/mcbelton/proofkin/issues/4742).) The boss refuses to release a
protected repository, such as `mcbelton/proofkin`, unless its owner allowed it. Automatic
releases, `proofkin release publish` and a develop session's lead all go through the same
check, and refuse with `releases of mcbelton/proofkin are protected`. You can lift the refusal
for **one linked repository on one boss**. That boss then **tags** the merge commit of each
version bump, **publishes** the release and **deploys** it by upgrading itself.

**At a terminal:**

```powershell
proofkin release auto on --repo mcbelton/proofkin --allow-protected --profile boss
```

The command checks that the repository is linked, then asks GitHub whether the account the
profile uses there has the **admin** or **maintain** role. A failed or unclear answer
refuses. Then you type the repository's name to confirm. Without a terminal the command
refuses, and no option skips the question. `on` without `--allow-protected` refuses a
protected repository.

**In the web UI:** in **Settings → GitHub and the tracker → Automatic releases**, choose
**Edit releases** for the repository and check **Let the boss release this protected
repository**, which checks **Enable automatic releases** too. **Save release settings** asks
you to confirm, then the boss checks the account's role as the command does. Clearing either
box turns both off.

**In the web API:** send `{"enabled": true, "allow_protected": true}` to the `PUT` route
[above](#turning-it-on).

**Only you can allow it through Proofkin:** at a terminal, or from your own signed-in web
session, on this computer or with your own GitHub account. The same goes for any other change to
a protected repository's release settings, such as its trigger or workflows, except turning its
releases off. The agent's bare link and another person's session get a 403. The command,
`release publish` of a protected repository, `runs resume` or `pr retry` of its stopped bump, and
`release notes set` or `clear` of [any repository](#preparing-the-notes) refuse in the shell of a
model or of a check that Proofkin runs. Code that runs unsandboxed as your
user, such as a step's checks, a local MCP server or another agent, isn't kept out:
[Trust](trust.md#releasing-a-protected-repository) says why, and what to do about it.

- **What is kept.** The permission is kept in the profile for the id GitHub gives the
  repository, its host and its name. Another repository never gets it by taking the name. An
  old name or alias of a protected repository can't be allowed: link the repository by the name
  GitHub gives it. After it is renamed, link it by its new name (`proofkin repo link`) and allow
  it there. Every boss knows `mcbelton/proofkin` by its GitHub id, so it stays protected under
  any name. The boss also keeps the id of each repository it allowed once, which stays protected
  in the same way, also after you turn its releases off. The settings don't show an alias or a
  new name as `protected`, because showing them doesn't ask GitHub: its release holds before the
  bump starts instead.
- **Who allowed it.** The form, `proofkin release auto` and the web API's `protected_allowed`,
  `protected_by` and `protected_at` (Unix time in milliseconds) show whether it is allowed,
  who allowed it and when. Allowing it and removing it go in the
  [audit log](commands.md#audit-log), with who did, and so does the first use of a permission
  that the log has no entry for. If the log can't be written, nothing can be allowed and a
  permission without an entry isn't used; removing one still works. It isn't in the settings
  history, so restoring earlier
  settings never brings it back.
- **Checked before each write.** The boss reads the permission again before each write of a
  release: opening the bump, bringing its branch up to date, merging it, alone or in a batch,
  tagging, publishing, deploying and asking
  [each other agent on its machine](#the-other-agents-on-the-machine) to upgrade. The bump never joins GitHub's own merge queue, which would
  merge it even after you took the permission back: where the branch needs that queue, merge the
  bump yourself. A resumed bump plan is checked too, and its sign-offs are always yours. Each time
  the boss looks at a bump under way, also one of a paused release, and right before each tag
  and each publication, it also
  asks GitHub again for the repository's id and name, and for the account's role, and checks that
  the profile still uses the account the release began with. If the account
  lost its role before the tag, the release waits and looks again by itself. If a check refuses
  at a later stage, fix the cause, then turn the releases off and allow them again.
- **Turning it off.** `proofkin release auto off`, the form, or `"allow_protected": false`
  removes the permission and turns the flow off at once. Turning it on again needs a new
  confirmation. A running release stops before its next write, and
  [its card](#the-release-card) says what was already done. A pull request step that a worker
  already runs isn't cancelled, but the boss doesn't merge its pull request. If you allow it
  again, the release goes on from its stage.
- **The other gates stay.** The flow's checks, holds and sign-off policy are the same as for
  any repository.

## The stages of a protected repository's release

Once the owner has allowed a protected repository, its release goes through these stages, in
this order. The [release card](#the-release-card) shows the current one.

1. **Start.** The [trigger](#when-a-release-starts) fires, and the boss chooses the next
   version.
2. **Bump.** The boss's plan edits the version in `Cargo.toml` and `Cargo.lock`. The
   [bump sign-off policy](#the-bump-and-its-sign-off-policy) approves that diff and no other,
   and the pull request merges.
3. **Checks.** The workflows you named, such as with `--workflow ci --workflow windows
   --workflow ux`, must pass on the **merge commit**. The release waits for
   unfinished or missing runs, and re-runs a failed one once before it pauses for the fix, as
   [the checks](#the-checks-on-the-merge-commit) say.
4. **Notes.** The boss takes the [notes prepared for the version](#preparing-the-notes)
   if there are some. It adds every merged pull request that they don't name, which includes the
   ones merged while the plan ran.
5. **Publish.** It tags the merge commit, or the newer one chosen after a fix, waits for the tag's workflows, checks the assets and
   makes the release the latest one ([Publish](#publish)).
6. **Verify.** It checks that GitHub offers the release with its notes and assets, from the
   public URLs.
7. **Upgrade.** It upgrades the boss and checks the new version. If that doesn't work, the boss
   [goes back](#when-the-new-version-doesnt-work) to the last one that ran.
8. **Released.** Once the new version passed its check, the set counts as released, so that the
   [backlog](board-items.md#the-backlog-run-3616) goes on with the next set
   ([Deploy](#deploy)), and the boss asks the
   [other agents on its machine](#the-other-agents-on-the-machine) to follow.

Allowing a repository doesn't skip any stage: each one follows the gates and the checks of
[the section above](#releasing-a-protected-repository), including the ones before each write.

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

## When the bump's checks fail

If a GitHub Actions workflow fails on the bump's pull request, the boss repairs it (#4743). It
asks no model to change the bump's branch.

1. It **re-runs the failed jobs once**. If they pass, the release goes on.
2. If they fail again, it **pauses the release** while [Fix main first](fix-main-first.md) fixes
   the default branch. It uses the open `P0` issue of the same failure (the same run, or the same
   failed job of the same workflow) if Fix main first plans it, else it opens one that names the
   failed runs and jobs. The card says **Paused: being fixed** and links the issue.
3. Once that issue is closed as completed, the bump's branch **takes the default branch**, its
   checks run again and the release goes on. If the branch already had the fix, the boss re-runs
   the failed jobs, and only a pass counts.

The release is in **Needs you**, with what was tried, when:

- a check fails again after **two repairs** of the same release;
- the fix fails: its plan ended with the issue open, or the issue was closed as not planned. If
  the issue is fixed later, the release goes on by itself;
- [Fix main first is off](fix-main-first.md#the-setting), so nothing plans the fix;
- the bump's branch can't take the default branch, for example because of a conflict;
- a workflow was cancelled or waits for an approval, and no other still runs. Approve it, or run
  it again on GitHub;
- the bump's plan ended with its pull request still open. Resume the plan, or merge or close the
  pull request.

If you [resume](#pausing-a-release) before the fix is in, the failed jobs run again on the bump
as it is. If they fail, the release goes back to waiting for the same fix. If you merge or close
the bump's pull request yourself meanwhile, the release waits for no fix: merged, it goes on at
the checks of the merge commit; closed, it is in **Needs you**.

**Other merges wait.** While the bump is about to merge, the boss merges no other pull request
of that repository: a ready one says *held: release v1.2.4 is merging its version bump (#17)*.
The fix of an issue Fix main first took, or the release waits for, still merges. The others go
on once the bump merged, and while the release is paused or in **Needs you**. To let them go
first, pause the release.

## Preparing the notes

([#4742](https://github.com/mcbelton/proofkin/issues/4742).) By default the flow writes a
release's notes itself. To publish your own, write them in a file outside the repository and
give them to the boss for the version they are for:

```powershell
proofkin release notes set --repo acme/shop --version v1.2.4 --file notes.md --profile boss
proofkin release notes show --repo acme/shop --version v1.2.4 --profile boss
proofkin release notes clear --repo acme/shop --version v1.2.4 --profile boss
```

- **`set` reads the file once** and keeps its text in the profile. Later changes to the file
  don't count: set it again, which replaces the text. The repository must be linked, and the file
  must be UTF-8 text that isn't empty, of at most 100,000 characters.
- **Only that version uses them.** The flow raises the patch number, so after `v1.2.3` prepare
  `v1.2.4`. A release of any other version gets the notes the flow writes. The one exception is a
  version that [takes the place](#when-the-tags-workflow-fails) of an unfinished one: nobody got
  that one's notes, so they go out with the new version, unless you prepared notes for it.
- **They are published as written**, with their blank space. If they don't name every pull request
  of the release, **Other merged pull requests** follows and lists each other one, with its title,
  number and link. `#12`, `acme/shop#12` and
  a link to the pull request each name it; `#123` doesn't name #12. The version bump's own pull
  request is listed too, unless you name it.
- **Nothing incomplete is published.** If the boss can't read all the merged pull requests or your
  notes, or if the notes and the list together are over 125,000 characters, it makes no tag and the
  release card says why.
- **Set them before the tag.** The boss saves the text with the tag it makes, so notes set or
  cleared after that don't change the release. The flow never changes or clears notes you kept. It
  only keeps a copy for the version that takes an unfinished one's place.
- **Pull request titles are untrusted text**, written by whoever opened them. The list shows
  them as code.
- **Only you can set or clear them**, at this machine. A peer's message, a plan, a lead session and
  a pull request can't, and both commands refuse in the shell of a model or of a check that
  Proofkin runs. [Trust](trust.md#releasing-a-protected-repository) says what that doesn't keep out.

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
- For a workflow you named, only a run on that commit and the default branch counts, started by
  the push, by hand or by another workflow. A pass on the bump's pull request or on another
  commit doesn't. Its **latest attempt** decides, also when that is a rerun of an older run. If
  several workflow files have the name, each of them that ran there has to pass.
- While named workflows are missing or running, `proofkin release auto` and `waiting` in
  `GET /api/repos/{name}/release` name each of them and how far it is. While the release is
  paused or looks for the commit to go on with, they say what it waits for then instead.
- A cancelled check, or a named one that was skipped or neutral, **holds** the release in
  **Needs you** with the workflow, commit and conclusion. Re-run it on that commit.
- A failed check re-runs once, then pauses the release to be fixed if it fails again
  ([below](#when-a-check-fails-paused-being-fixed)).
- When all pass, the release becomes ready. The boss checks again before tagging,
  including after a restart.

A check that **fails** is repaired as [the bump's checks](#when-the-bumps-checks-fail) are
(#4743): the boss re-runs its failed jobs once, then pauses the release for the fix of a `P0`
issue. The same cases need you, and the two repairs are counted together. Once the issue is
closed as completed, the release goes on with the default branch's **newest commit** that still
has the release's version in `Cargo.toml` and passes every required check:

- It passes over a commit with another version, or with a required check that failed, is missing,
  or was skipped or neutral: on a commit of documentation only, a skipped test says nothing about
  the code.
- It waits for a commit whose checks still run, even if the branch gets newer ones meanwhile.
- If no commit would do for 90 minutes, or the one it waits for still runs then, the release is
  in **Needs you**. It still goes on by itself once one does.
- If the branch has no newer commit, the boss re-runs the failed jobs, and only a pass counts.

A release that needs you after its two repairs, or because Fix main first is off, looks for such
a commit too, so a fix you put on the default branch lets it go on. If you turn Fix main first
on, it is repaired as any other, unless it already had its two repairs.

The boss saves the commit it chose before using it, and the audit log names it. If you
[resume](#pausing-a-release) before the fix is in, the failed jobs run again on the commit the
release has, and every other required check must pass too.

## Pausing a release

A release can be paused in two ways, and both can be true at once:

- **By hand.** You pause it, at any stage before its tag, and only you resume it. The boss
  reads and starts nothing more for it. A bump plan or workflow already running goes on.
- **Paused: being fixed.** Something failed and is being fixed. The card says what failed,
  what fixes it (an issue, a plan or a pull request) and what the release waits for. It
  isn't in **Needs you**, unless the boss can't sign in to GitHub to see the fix. Once the fix
  is in, this pause ends by itself; a pause by hand stays.

```powershell
proofkin release pause --repo acme/shop --profile boss
proofkin release resume --repo acme/shop --profile boss
```

`--repo` is the linked folder's name or `owner/repo`. `resume` ends both. If the fix isn't in
yet, it first says what isn't fixed and asks; `--yes` answers for you. **Pause** and **Resume**
on [the release card](#the-release-card) do the same. Until you confirm, nothing changes. After
that, the failed check must run again and pass before the release goes on: GitHub's answer about
its earlier run doesn't count, and no check is skipped. If it fails, the release waits for the
same fix again, which doesn't count as another repair. Only its owner, from their own terminal
or signed-in web UI, pauses or resumes the release of a
[protected repository](#releasing-a-protected-repository).

Once the tag is made, pausing and resuming by hand are refused, with the reason, also while the
release is paused for a fix of its tag's workflow. A pause stays after a restart, and when you
turn automatic releases off and on. The audit log has each pause, each resume, and each change
of the release's stage or status.

### Pausing from the web API

- `POST /api/repos/{name}/release/pause`, without a body
- `POST /api/repos/{name}/release/resume`, without a body, or with `{"confirm": "<token>"}` to
  confirm

For a protected repository, both answer 403 unless the owner's web UI session asks. Each answers
`{"message", "release"}`, where `release` is the card. If nothing changed, it answers 409 with `{"error"}`. When a resume needs confirming, that answer also has
`"confirm": {"text", "token"}`: show the text, and send the token back once the owner agrees.
A token is for one failure, so an old one is asked about again.

Each card in `releases` of `GET /api/state` always has these fields:

| Field | Value |
| --- | --- |
| `status` | `running`, `needs_you`, `paused_by_hand`, `paused_for_fix` or `check_again` (its failed check must run again). A pause by hand comes before one for a fix. |
| `paused_by_hand` | `null`, or `by` (the signed-in GitHub account, else the profile), `from` and `since_ms`. |
| `paused_for_fix` | `null`, or `stage`, `what`, `fixed_by`, `waits_for` and `since_ms`. `fixed_by` is `null`, or `kind` (`issue`, `plan` or `pull_request`), `number` and `url`. |
| `failed_jobs_rerun` | Whether the failed jobs were already run again. |
| `repairs` | How many repairs it had. |
| `tried` | What was tried, oldest first. |
| `check_again` | `null`, or the `stage` and `what` of the check that must run again, and `since_ms`. `after_fix` is `true` when its fix is in but changed no commit; without it, you resumed the release before the fix. |
| `succeeded_by`, `replaces` | `null`, or the version that takes this one's place, and the one it takes the place of. |
| `pause_refused`, `resume_refused` | `null`, or why you can't pause or resume it now. |
| `resume_confirm` | `null`, or the `text` and `token` a resume needs confirmed. |

## Publish

When the checks pass, the boss runs the repository's publish as
[`proofkin release publish`](lifecycle.md#when-a-task-branch-is-done-with) does, with the
[notes prepared for the version](#preparing-the-notes) if there are some, and otherwise with
the notes `proofkin release notes` writes. Either way they have each pull request whose merge
commit the tag has and the last release doesn't, including those merged while the plan ran:

1. It checks the commit's combined CI status and, if present, its UX workflow. It tags
   the merge commit, or the newer one chosen after a fix, never moves or adopts an existing
   tag, and waits up to 90 minutes for the tag's workflows, including
   `.github/workflows/release.yml`.
2. It requires `SHA256SUMS`, `ATTESTATIONS.jsonl`, both install scripts, x64 and Arm64
   builds for Windows and Linux, both Windows symbols archives and the Arm64 macOS build.
   It checks every other asset against `SHA256SUMS`.
3. It sets the release's title and notes and makes it the latest release.

The boss checks that Latest and the version-specific `--upgrade` lookup both show the
published release, notes and assets. It downloads the manifest, attestations and archives
from their public GitHub URLs without a token, checks their hashes and verifies the
archives' build provenance. It does not run the install scripts.

A missing or wrong asset, checksum or provenance holds the release in **Needs you** with what
is wrong. The boss never repairs or re-runs anything for it. A tag already made stays, and
never moves.

## When the tag's workflow fails

If a workflow the tag started fails, the boss repairs it as [the bump's
checks](#when-the-bumps-checks-fail) are (#4743): it re-runs the failed jobs once, then pauses
the release for the fix of a `P0` issue. The tag never moves and is never made twice, so the fix
goes out as the **next patch version**. Once the issue is closed as completed:

1. The unfinished release, say v1.2.4, stays an unpublished draft with a note that v1.2.5 takes
   its place. If GitHub has no release for the tag, the boss makes that draft. If the workflow
   had already published it before a later job failed, the boss makes it a draft again as soon as
   the failed jobs fail their re-run, so nobody installs it as Latest while the fix is made.
2. The boss starts v1.2.5 at its version bump, without waiting for the trigger. Its two repairs
   are counted from zero, and its notes also have what was new in v1.2.4. If you
   [prepared notes](#preparing-the-notes) for v1.2.4 and none for v1.2.5, v1.2.5 goes out with
   those, and the audit log says so. If the boss can't read them, the release holds and says why.
   Its card (`replaces`) and the audit log name v1.2.4.

If the workflow passed meanwhile, for example because you re-ran it, v1.2.4 goes on instead.

The release is in **Needs you** when it already had two repairs, its fix fails or Fix main first is
off, as for [the bump's checks](#when-the-bumps-checks-fail), and when:

- **v1.2.5 fails at its tag's workflow too**, after its one re-run. The card says what was tried
  in both versions. The boss starts no further fix or version: get the workflow of v1.2.5's tag
  to pass on GitHub, and the release goes on;
- the workflow was cancelled or didn't finish within 90 minutes, or the boss can't read it.
  Re-run it on GitHub. The release goes on by itself once it passes.

If you turn automatic releases off and back on after the workflow failed, the next patch version
takes this one's place in the same way: the boss first leaves the unfinished release a draft with
its note, then starts that version without waiting for the trigger. After a cancelled one, it
still waits for that workflow.

## Deploy

The boss upgrades only from the GitHub repository that built it. When idle, it checks
its upgrade pin and that its configured release source, which can be a mirror, offers the
expected version with the verified `SHA256SUMS` and an attested build for its machine. It
then installs that version and restarts. Deployment is complete when the running boss reports
the new version, or a newer one that you installed, and that passes its check: it reads the
profile's saved files, and its web UI answers within about a minute. Until then the release
doesn't count as released, and the boss asks no other agent to follow it. With `--ui-listen` on an address other than this computer's,
the web UI isn't asked. A source build cannot upgrade itself.

### When the new version doesn't work

The boss goes back to the last version that ran when the new one:

- **doesn't start**: three starts fail in a row, or it isn't up after 10 minutes. One that can't
  read the profile's saved files, with those of its release, doesn't count as up. The
  [sign-in service](internet-p2p.md#running-an-agent-unattended) that starts the boss puts the
  last version back. Without the service, the process that installed the release stays until
  the new version is up, and does the same; a crash after that isn't watched. A binary that
  doesn't run on this machine at all is never put in place. A service that an older Proofkin
  started keeps running through upgrades and can't do this, so the boss deploys nothing under it:
  the release is in **Needs you** until you run the `proofkin service install` command it names,
  then turn automatic releases off and on.
- **fails its check**: the boss goes back once it is idle, also if a later check passes.

Going back installs the last version from the same release source, with the same checks as any
installation. If another version was installed meanwhile, that one stays. If going back fails,
for example because a mirror no longer has that version, the release says so in **Needs you** or
the service's log does: install that version yourself. Without the service, the process that
installed the release tries again until it works. If the failed version starts after all
meanwhile, the boss itself goes back once it is idle.

The failed version isn't installed again on this machine, also after a restart: not by the
release, **Install new releases when idle**, another agent's request or `proofkin --upgrade`.
Each says why it passes over the version. A later version installs normally. The record is
`.deploys.json` in the profiles folder, for every agent there. The install script doesn't read
it, so it can still install that version.

The boss then opens a `P0` issue with the failure, or uses the open one of the same failure,
and [Fix main first](fix-main-first.md) plans its fix. The release stays in **Needs you** with
the reason and the issue. The tag and the GitHub release stay as they are, so agents on other
machines that install new releases by themselves can still take it. The fix ships as the next
version: once the issue is closed, the next release can start. To go on without waiting for
it, turn automatic releases off and back on. The audit log has each step: the failure, going
back, and the issue opened, used again or closed.

Once the running boss reports the new version, or a newer one, and passes its check, and not
before, the [backlog's set](board-items.md#sets-and-the-wait-for-the-release) counts as released, once and
with the version it was released in, and the backlog goes on. That is also so when you upgraded
the boss by hand after a hold.

### The other agents on the machine

([#4742](https://github.com/mcbelton/proofkin/issues/4742).) The boss then asks each other
agent on its own machine, also in WSL, to upgrade to the version it released, or to the newer
one it runs if you upgraded it past that. It asks as
[automatic peer upgrades](plans.md) do, but doesn't need them on. The release doesn't wait
for these agents: they hold up neither the backlog's set nor the next release.

- **Each agent's own settings decide.** The boss asks only an agent that lets it, with
  `proofkin peers upgrades <boss> on` on that agent. The agent finishes its running tasks
  first and keeps to its own upgrade pin.
- **Only agents on this machine are asked.** The boss reads where an agent runs again right
  before it asks, and asks it only on that connection. One that hasn't said which machine it
  runs on isn't asked. A boss in WSL finds the agents on its Windows while one of them is
  connected and confirms it.
- **An agent that can't upgrade yet follows later.** A busy one upgrades once it is idle. The
  boss asks an away one when it is back. It asks one that missed the request or didn't answer
  it again after about a minute, but after three such requests in a row only once an hour. It asks
  one that refused after six hours. It keeps both over a restart. One whose install
  another process is upgrading is also asked again after about a minute, and one that holds a
  branch that a plan's step is about to take once the step has it.
- **It asks once.** The boss saves each request before it sends it, so a restart doesn't
  repeat it.
- **It asks only for a version it has checked.** While the next release is still being checked
  on the boss, no agent is asked to follow it, whichever release its upgrade is for. Neither do
  [automatic peer upgrades](plans.md) ask one until then, or for an hour if you turned automatic
  releases off meanwhile.
- **Turning releases off stops it.** The boss reads its permission to release again before each
  request, also when it asks an agent again. Once that is gone, it asks no further agent. A request that an agent already took isn't
  withdrawn.

`proofkin release auto` and [the release card](#the-release-card) show each agent's upgrade.
An agent that never comes back stays there as away until you remove it from the boss's peers
or the next release replaces the list.

Agents on other machines aren't part of the release. With
`proofkin plans upgrade-peers on --profile boss` (off by default), those that allow the boss to
upgrade them follow it when idle.

## When a check fails: Paused, being fixed

A release has a state of its own, **Paused: being fixed**, apart from **Needs you**. Its card
says what failed, what fixes it (the issue, the plan or the pull request) and what the release
waits for, and the release goes on by itself once that is done.

What the boss does depends on where the release fails:

| Where it fails | What the boss does |
| --- | --- |
| The bump's pull request | The bump gets no model round: the boss never asks a model to fix a two-line version change. It re-runs the failed jobs once. If they fail again, the release pauses and a `P0` issue is opened (or the open one for the same failure is used), and [Fix main first](fix-main-first.md#how-a-release-uses-it) plans it. That fix may merge while the bump waits. The bump's branch then takes the new main, and the release goes on. |
| Main's checks on the merge commit | Re-run once. If it is a real break, the release pauses until the `P0` issue is closed. Then it goes on with main's newest commit that still has this version and passes all required checks. A commit whose version differs, or that lacks a required check, isn't used. |
| The tag's release workflow | Re-run its failed jobs once. If it fails again, the release pauses and the failure is fixed. **The tag never moves.** The fix goes out as the next patch version, and the unfinished release stays unpublished, with a note that names its successor. |
| Assets, checksums, provenance | Never repaired by itself. Held in **Needs you**. |
| Deploy: the new version doesn't start or fails its check | Goes back to the last version that ran, keeps the new one from being installed again, and opens a `P0` issue. The release is in **Needs you** until that issue closes ([more](#when-the-new-version-doesnt-work)). |

- [Fix main first](fix-main-first.md#how-a-release-uses-it) and the release never wait for each
  other: while a release is paused for a fix, that fix isn't held by the release.
- Merges of other items into main wait only while the bump's pull request is open or being
  brought up to date, not during the whole fix.
- **A tag is never moved or made twice**, also when the agent restarts between the failure and
  the fix. The next patch version gets its own tag.
- **A next patch version's repairs count from zero.** Its card and the audit log name the
  release it replaces.
- It all survives a restart, and each step (the re-run, the pause, the fix taken in, the
  resume) is in the audit log ([commands](commands.md#audit-log)).

## When the release becomes yours

The boss repairs a release only so many times. The release is in **Needs you**, with what was
tried, when:

- a check fails again after two repairs of the same release;
- a fix fails, or Fix main first is off, so nothing plans one;
- a version fails at its tag's workflow and the next patch version, which takes its place, fails
  at its tag's workflow too.

It isn't paused then, so there is nothing to **Resume**: it goes on by itself once what holds it
is settled. Get the failed check to pass on GitHub, or, before the tag, put a fix on the default
branch: a release at its bump goes on once the bump's branch has the fix and passes, and one at
the merge commit's checks goes on with the newer commit. See
[troubleshooting](troubleshooting.md#a-release-that-is-paused-or-needs-you) for each case.

## The release card

**Tasks → Releases** shows each enabled repository, the version once chosen, the current
stage and how long it has been there. **Bump plan** opens the plan or its saved run. After
deployment, the card returns to waiting for the next trigger once Latest catches up.

A release that doesn't go on says why:

| Card | What it says |
| --- | --- |
| **Paused**, with **Paused: being fixed** | What failed, the issue, plan or pull request that fixes it, with a link, what the release waits for and what was tried. It isn't in **Needs you**, unless the boss can't sign in to GitHub or a [protected repository](#releasing-a-protected-repository)'s check refuses: the card then says **Needs you** instead of **Paused**. |
| **Paused**, with **Paused by hand** | Who paused it, from where and when. A release can be paused both ways: the card then says both. |
| **Needs you** | The hold reason, including when the boss can't sign in to GitHub, and what was tried. Its **Needs you** item opens the card. |
| **Waiting** | Its failed check must run again: you resumed it without its fix, or the fix is in but changed no commit. |

An unfinished release names the version that takes its place, and that version's card names
the one it replaces.

**Pause** and **Resume** show only before the tag, where they work. **Resume** ends both
pauses. If the fix isn't in, it first says what isn't fixed yet and that the failed check must
run again; **Cancel** changes nothing. If a request fails, the card says why.

The card also names the [other agents on the boss's machine](#the-other-agents-on-the-machine)
that still run an older version, and why each waits: **Busy**, **Away**, **On hold**,
**Upgrading** or **Not asked yet**. An agent stays listed until it has upgraded, also after the
backlog's set counts as released and while automatic releases are off. They wait for nothing
from the release, so they aren't in **Needs you**.

A [protected release](#releasing-a-protected-repository) that you turned off midway keeps its
card, which says that you took the permission back and what was already done, such as the tag
it made. It waits for nothing from you, so it isn't in **Needs you**, and Settings doesn't
list its repository as on.

## After a restart

The boss saves the stage with the profile (`GET /api/repos/{name}/release`). It follows
the saved plan, pull request, commit or tag after a restart, and repeats no re-run or issue
of a failed check, and no tag or note on an unfinished release. A release paused for a fix
stays paused, with its repairs counted, until the fix is in. If drafting was interrupted
before the plan was saved, turn automatic releases off and back on to retry. For a hold
during publication, verification or before installation, check what happened and correct the
problem first, then turn the flow off and back on. The boss checkpoints before creating the tag
reference, editing the release or installing. When you resume, it makes the tag or the
release edit again only if GitHub shows that it never happened, and never over someone
else's change. It never repeats an installation. If the installed version doesn't start or
fails its check, it [goes back to the last one that ran](#when-the-new-version-doesnt-work).
If the installation itself failed, finish it manually.

[Releasing](develop.md#releasing) shows how Proofkin's own releases are made, and
[the lifecycle](lifecycle.md#when-a-task-branch-is-done-with) has the `release notes` and
`release publish` commands this flow runs.
