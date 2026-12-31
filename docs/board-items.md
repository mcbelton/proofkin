# Board items

**Settings › GitHub and the tracker › Tracker › Board items** lists the open issues of the
profile's tracker by their status on the board, so you can plan from it: take the items in
order, and start a plan on each with **Plan it** or **Draft with a model…**. This page covers
what each row shows, the order of the rows, the filter, **Close…**, **Suggest next**, the
[backlog run](#the-backlog-run-3616) (#3616), and the API behind them (#2812). How an item's
sub-issues and needs are read, and what **Plan it** makes of them, are in
[The lifecycle](lifecycle.md).

## Labels on every row

Every row, and every sub-issue row in an item's tree, shows the issue's labels as chips. A chip
always has the label's name as text, so color is never the only thing that tells labels apart,
and its accessible name says what kind of label it is (*priority P1*, *severity Sev2*,
*kind bug*). The chips come in this order, then the other labels in the order GitHub gives
them:

1. **Priority**: `P0` to `P4`.
2. **Severity**: `Sev1` to `Sev4`.
3. **Kind**: `bug`, `enhancement` or `documentation`.

On a narrow screen (390 px) the chips wrap onto further lines of their own: nothing is cut or
scrolls sideways.

## The order of the rows

Within each status group (*Ready*, *In progress* and the others), items are ordered by:

1. **priority**: `P0` first, `P4` last, and items with no priority label after all of them;
2. then **severity**: `Sev1` first, and items with none last;
3. then **kind**: bugs before enhancements (other items after them);
4. then **age**: the oldest first, by when each was opened (numbers say which is older only
   within one repository), and by number where GitHub didn't say when.

So a `P1` item comes ahead of every `P3` one and of every unlabeled one, whatever their
numbers, and of two `P1` items, the one labeled `Sev1` comes first. An item's sub-issues
follow the same order, where what they need allows it: an issue still comes after the issues
it needs.

## The filter

**Filter** keeps the items and open sub-issues whose number, title or labels have what you
type (*P1*, *bug*, *Sev2*), as before at once and from the items shown. The groups' counts
follow it. Its hint says that it matches labels too.

## Plan it and the plan conventions

**Plan it** applies the plan conventions of the folder it plans in
([`.proofkin/plan-conventions.md`](plan-conventions.md)) as it writes the plan, as **Draft with
a model…** does, so the plan passes the plan check without a convention warning:

- each step runs on the conventions' `squad:` (`#devboxes:proofkin`), else on
  `#any:<folder>`, as before;
- each model step gets the conventions' `verify:` checks;
- the plan gets the `checks:` line the conventions set;
- the conventions' `pr_labels:` go on the pull request ([Labels for pull
  requests](plan-conventions.md#labels-for-pull-requests));
- when the conventions ship through pull requests (`checks: ci` or `pr_labels:`), the plan
  ends with one `ship after <its last steps> pr <squad:folder> <title>` step, so the work
  reaches a pull request instead of staying on the workers' branches.

With `squad: devboxes`, `checks: ci`, `verify: fmt, clippy` and `pr_labels: windows` in
folder `app`, a bug item's step runs on `#devboxes:app` with `verify=fmt,clippy`, the plan
gets `checks: ci` and a comment that names the conventions it applied, and it ends with one
step after it, `pr #devboxes:app labels=windows`, titled from the issue. It is the plan the
plan check's **Apply the conventions** gives for the plan **Plan it** wrote before (#2890).

In a folder with no plan conventions, the plan is the one **Plan it** wrote before: steps on
`#any:<folder>`, with no `verify=`, `checks:` line or pull request step. While the agent
applies the conventions, the button is busy and ignores another click; if the request fails,
the error shows in the item's row and the dialog stays open. The conventions shape the first
plan only: the toast that opens it still asks you to review who does each step and how it is
checked, followed by any notes, such as a squad the conventions name that the profile doesn't
have, and the plan check
([How the plan check warns](plan-conventions.md#how-the-plan-check-warns)) keeps comparing
what you change with the conventions.

## Close… when nothing is left to plan

An item still open whose sub-issues are all done, as listed under **All sub-issues done (N)**,
has nothing left to plan. Its row offers **Close…** in place of **Plan it** and **Draft with a
model…**. **Close…** asks for your confirmation, then closes the issue on GitHub. A sub-issue
in an item's tree whose own sub-issues are all done offers **Close…** in place of its
**Plan…** menu too.

The same row says why there is nothing to plan, with the number of the plan that covers the
sub-issues: *Plan 2451 covers all its open sub-issues: nothing is left to plan.*

## Suggest next

**Suggest next** asks the profile's model which of the *Ready* items to plan next, and where.
It reads:

- the first 40 eligible *Ready* items' labels, what they need (*blocked by*), ages and titles;
- the plans running now and the files they change, to see which items would overlap them;
- the recent failed runs;
- the repository's [plan conventions](plan-conventions.md).

While the model works, Board items shows the last suggestions, how old they are and
*updating…*. If there's no answer yet, it shows just *updating…*. The button says
*Suggesting…* and can't be pressed again until the new suggestions appear in place or
an error appears beside the last suggestions. Closing Board items stops the page from
checking for an update, not the refresh itself.

The model gives up to 3 suggestions, best first. Each is a few short bullets:

- the item;
- why now;
- a target: the squad or peer the plan conventions name, the effort, and any items to plan
  together with it.

An item already being worked on is not suggested: one that a running plan or step names, or
one that an open pull request closes. A refresh first asks the repository's host whether the
pull requests that finished steps left open have since merged or closed; one it can't read
counts as open. Proofkin checks again before saving and on every read, using the boss's
current work and the latest board data it has, not a new GitHub request.

**Suggest next never drafts or submits anything.** Each suggestion has **Draft with a
model…**, which opens the draft dialog filled in with that item and target, for you to read
and change before anything is sent. What the model wrote came from issue texts that anyone may
have written, so it is untrusted: the dialog shows it as plain text and never acts on it.

## The backlog run (#3616)

A **backlog run** works through a repository's Ready items on its own, so nobody has to keep
a script of their own that starts them. It takes the items in an order, starts them in
**sets**, holds each one back until the issues it builds on have closed, starts it from a plan
drafted and approved ahead, follows it to its end, and flags the ones that fail so the next
can start. It is **off** by default. Each GitHub host and repository has its own backlog run,
with its own settings, set and plans, kept in the profile's `backlogs.json`; the web UI, the
CLI and the API share them. The **owner's boss must be running with the web UI** to draft,
start and follow plans automatically. You don't have to keep a browser open. With the boss
stopped, the CLI can still change settings, prepare plans and read status.

### Turn it on, pause and resume it

- **Web UI:** in **Board items**, **Backlog…** opens the repository's **Backlog run** dialog. **Backlog
  settings…** turns it on or off and changes its settings. **Pause** and **Resume** stop or
  continue new starts, and **Refresh** reads the set, next items and waits again; the countdowns
  don't ask GitHub again. **Plan and blockers…** next to an item adds or removes its GitHub
  blockers (after confirmation) and saves, checks and approves its plan.
- **CLI:** `proofkin tracker backlog on`, `off`, `pause` and `resume`
  ([below](#proofkin-tracker-backlog)).
- **API:** `PUT /api/tracker/backlog` ([below](#apitrackerbacklog)).

Turning it on changes only the settings you give; the others keep their values. **Pause**
stops new starts. The current set keeps running and is followed to its end, and nothing is
cleared. **Resume** lets new items start again. Turning it off keeps its plans, order and
history, and starts nothing.

| Setting | Default | Meaning |
| --- | --- | --- |
| Order | the [order of the rows](#the-order-of-the-rows) (`priority`) | `priority`, `severity`, `kind`, `age` (the oldest first) or `manual`, a list you keep by hand. |
| Next | empty | Issue numbers to start first, in this order, whatever the order says. |
| Set size (N) | **5** | How many items run at once, from **1 to 10**. |
| Gap | 60 seconds | Minimum wait between starts, including across sets. The boss checks about every 10 seconds and starts at most one plan per check. With nothing to start, it reads the whole board again only when its items, plans or settings change, a wait ends, or five minutes pass. |
| Wait for the release | off | Start no new set until the last set has ended and its release is deployed ([Sets](#sets-and-the-wait-for-the-release)). |
| Grace period | **45 minutes**, per repository | How long an item without an approved plan waits for a person to plan it ([Ready plans](#ready-plans-and-their-approval)). |
| Drafting | on | Whether Proofkin drafts a plan once the grace period ends. |

### Status

Status shows what the run is doing, in the web UI, with `proofkin tracker backlog status`, and
with `GET /api/tracker/backlog`:

- whether it is on, paused or off;
- the **current set**: issue numbers and whether the set is waiting for a release;
- the **next items**, in the order they will start, each with what happens to it: *start* (its
  approved plan runs as saved) or *draft* (the grace period is over and a plan is drafted);
- the items that **wait, and why**: each says its reason in words, as [below](#why-an-item-waits).

Reading status checks GitHub and the boss's records and can start an item's grace period.
It never asks a model or starts a plan. When there is nothing to show, the CLI prints
`No backlog items to show.`

### The order and the next list

Only the repository's Ready items count, by the same rules as **Suggest next** (without a
board, its open issues). The run reads at most 5,000 open items; with more, it says so and
starts nothing. Ties, and items missing from a `manual` list, go oldest first. The
**next list** moves the issues you name to the front, in your order and each once, but never
past a prerequisite: an item in it still waits for its blockers, and the items after it start
meanwhile.

### Sets and the wait for the release

The run starts up to N items at once, a **set**, **one new item per gap** (a minute by
default). N is 5 unless you choose from 1 to 10. An item that finishes, even by failing, frees
its place for the next in the order. A combined plan needs a place for each item it names,
also for one that failed before and that it tries again.

With **wait for the release** on, a place isn't freed that way. Finished items keep their
places until the whole set has ended, and the next set starts only once the
[release flow](releases.md) (#3615) has deployed a release for that set. The set counts as
released once, when the boss runs the new version or a newer one, and the status then names the last released
set and its version. The [other agents on the boss's
machine](releases.md#the-other-agents-on-the-machine) may upgrade later. A set that ends
while a release is under way is part of it if all its runs ended before the version bump
merged; otherwise it waits for the next one. This setting doesn't
enable releases. With automatic releases on and **After a set** selected, a finished set
can trigger a release if at least one pull request has merged since the last release. Other
triggers keep their own conditions. If there's nothing to release, or releases are off or
unavailable (as for a protected repository, unless its owner
[allowed its releases](releases.md#releasing-a-protected-repository)), turn off the wait to let
the next set start.
With the wait off, the run keeps its places full and doesn't look at releases.

### Prerequisites: blocked by

An item waits while any issue it is **blocked by** on GitHub is open. These are GitHub's own
*blocked by* relationships, the ones **Suggest next** already reads, so the two agree. A line
such as `Needs #N` in an issue's body is not a relationship. Set them from the Board or with
`proofkin tracker backlog blocked-by 7 8`, which adds the relationship on GitHub; `--remove`
takes it away. A blocker can be in another repository (`owner/repo#8`).

#### Why an item waits

Status gives each waiting item one reason:

| Reason | Says, for example | Ends when |
| --- | --- | --- |
| `blocked_by` | *Waiting for #8, #9* (with the repository, if it isn't this one) | every blocker is closed. |
| `person` | *Waiting for a person to plan* | a plan is saved, or the grace period ends with drafting on. |
| `approval` | *Waiting for approval of the saved plan* | a person approves the checked text. |
| `drafting` | *Drafting a plan now* | the drafter answers or a person saves a plan. |
| `draft_refused` | *Draft refused: …* with the reason | a person approves the draft, if its check allows it, or saves and approves a replacement. |
| `set` | *Waiting for a place in the set* | a place opens for planning or starting. |
| `combined` | *Combined plan needs 3 places in the set* | enough places are free together; increase the set size or split a plan that's too large. |
| `release` | *Waiting for the release of the last set* | the release is deployed. |
| `gap` | *Next start in 40 s* | the gap passes. |
| `paused`, `off` | *Paused*, *Off* | you resume or turn it on. |

An item whose prerequisites are open starts nothing and doesn't use a place in the set.
If a plan names other open issues on this repository's board, their blockers also hold the
combined plan, even if those issues aren't Ready on their own.

### Ready plans and their approval

A **ready plan** is a plan drafted ahead and kept with its item, so it can be read and changed
long before the item starts. Save one from the item's row, with
`proofkin tracker backlog plan 7 ready.plan`, or with the API. Proofkin runs the
[plan check](plan-conventions.md#how-the-plan-check-warns) on it as it saves it, and keeps its
text, the check's findings and whether it is approved.

- **Approve** is a separate action, and approves exactly the text you reviewed
  (`proofkin tracker backlog approve 7 ready.plan`). A plan the check refuses, or one with a
  claim that **will end unverified**, can't be approved.
- **Saving an edit clears the approval.** Read the findings and approve the new text.
  Approving text other than the saved text is refused, so a plan changed after you read it
  isn't approved by mistake.
- When the item starts, it uses its approved plan **as saved**. Nothing rewrites it. A peer's
  shown-as name in a plan you save or approve is taken as its real name, which is what is saved.
- A bare number (`track: #7`) is an issue of the tracker the plan's run uses. If that is another
  repository than the backlog's, the plan isn't started, and **Needs you** says what to write
  instead (`owner/repo#7`).
- A plan that **can't start** is shown in **Needs you** and needs your approval again. While the
  boss only isn't taking new work, the plan stays approved and starts later.

### The grace period and drafting

An item with no saved plan waits for a person to plan it. The **grace period** is **45
minutes** by default and is set **per repository**. Once the gap has passed, the boss starts
the clock for as many eligible items in order as there are places free. A restart doesn't
reset it. A saved plan waits for approval, even past the deadline; automatic drafting won't
replace your edit. Other approved plans can start while you plan or review.

When it is over, and **drafting** is on, Proofkin drafts a plan for the item, as **Draft with
a model…** does, and runs the plan check on it. The item starts only from a draft that
passes. **A draft whose check says a claim will end unverified is refused:** it is kept with
the check's reason for you to read, never started, and shown in **Needs you**. The run is not
asked to draft it again at each look, and goes on with the next item. Edit and approve a plan
to start it.

**A draft starts without you only if you or people who can write to the repository wrote the
whole issue.** Anyone can open or comment on an issue in a public repository, so Proofkin checks
who opened it, who last edited its body, who last renamed it, and who wrote and last edited each
comment. Apps and deleted accounts don't count as people who can write. The rule is the same
with a board, even for an item someone moved to Ready, and without one. Otherwise the draft is
saved **unapproved**, and **Needs you** says *the drafted plan for #7 waits for your approval:
it read text from mallory, who can't write to the repository*. Nothing starts until you approve
it. Comments count although the drafter reads only the title and body.

Right before such a draft starts, Proofkin reads the issue again. If it was edited, renamed or
commented on since, the draft is discarded and a new one is written under the same rule. A plan
you approved yourself starts as you approved it.

With drafting **off**, an item without an approved plan waits for a person for as long as it
takes. The run starts nothing by itself from it and goes on with the others.

### Following an item to its end

Each item is followed until it has ended, not just until it started:

- a plan **resumed** after a stop is the same item: the run follows the resumed run;
- a plan someone **starts outside the run** for the same issue counts as that item, and the run
  doesn't start a second one;
- a **combined plan** that folds several items in is followed for every item it names, and
  each takes its place in the set until it ends.

An item has ended when its plan has passed or failed. Its result is kept, and a passed item
frees its place (or waits for the set's release).

### Failed items: Needs you

**Needs you** shows why an item failed or a draft was refused. Select it to open the failed
run or, for a refused draft, the item's plan and blockers. The CLI also lists these items
in `status`. A failed item frees its place like any other finished item, subject to the
release wait. It isn't started again automatically. Resume the failed run or start a new
plan for the issue to have the backlog follow it and clear the old failure.

### After a restart

The run survives a restart of the boss. The settings, the current set, the start times, the
grace periods already running, the ready plans and their approvals, the refused drafts and each
item's result are saved. A start is saved **before** its plan runs, so a restart neither starts
an item twice nor forgets that it started. The run then follows its plans from where they
were, and a pause stays a pause. An interrupted draft or a reserved start with no run record
is flagged for a person rather than tried again.

## API

The tracker calls answer request errors as JSON `{"error": "…"}` with an error status.
An error **during a background refresh** is part of the next successful read instead.

### `proofkin tracker backlog`

The CLI for the [backlog run](#the-backlog-run-3616). These act on the linked tracker; add
`--repo owner/repo` to any command to select another repository on the profile's GitHub host.

```text
proofkin tracker backlog on --order priority --next 7,8 --set-size 5 --gap-secs 60 --wait-for-release on --grace-secs 2700 --auto-draft on --profile boss
proofkin tracker backlog status --profile boss
proofkin tracker backlog pause --profile boss
proofkin tracker backlog resume --profile boss
proofkin tracker backlog off --profile boss
```

`on` changes only the settings you give. `--order` takes `priority`, `severity`, `kind`, `age`
or `manual`: `--order manual --manual 9,8,7` puts #9 first unless the next list says
otherwise. `--next none` or `--manual none` clears a list.

```text
proofkin tracker backlog blocked-by 7 8 --profile boss
proofkin tracker backlog blocked-by 7 8 --remove --profile boss
proofkin tracker backlog plan 7 ready.plan --profile boss
proofkin tracker backlog plan 7 --profile boss
proofkin tracker backlog approve 7 ready.plan --profile boss
```

The first command makes #7 wait for #8; the second removes that prerequisite. A blocker can
also be `owner/repo#8`. `plan` with a file checks and saves it, even with findings to correct,
and clears approval. Without a file it shows the saved text, its approval and its findings.
`approve` needs the exact file you reviewed. When the web UI is running, the CLI asks it for
status and plan checks, so they include live plans and peers; otherwise it reads GitHub
directly.

### `/api/tracker/backlog`

All backlog routes default to the linked tracker; add `?repo=acme%2Fapp` to select `acme/app`.
The routes with an item use its issue number as `{number}`.

- `GET /api/tracker/backlog` returns `repo`, `settings`, `current` (issue numbers),
  `awaiting_release`, `last_released` (the last released set's `version` and `items`, left out
  before the first), `needs_you` (issue numbers mapped to reasons), `next` (number, title
  and `action`: `start` or `draft`) and `waiting`
  (number, title and `reason`). The reasons are `off`, `paused`, `blocked_by` (with
  `issues`), `person` (with `until_unix`, null if drafting is off), `approval`, `drafting`,
  `draft_refused` (with `why`), `set`, `combined` (with `items`), `release` and `gap` (with
  `until_unix`). Deadlines are Unix seconds.
- `PUT /api/tracker/backlog` changes only the settings sent and returns `repo` and
  `settings`. `{"paused":true}` pauses, `{"paused":false}` resumes and `{"enabled":false}`
  turns it off. To turn it on:

  ```json
  {
    "enabled": true, "order": "manual", "manual": [9, 8, 7], "next": [7],
    "set_size": 5, "gap_secs": 60, "wait_for_release": true,
    "grace_secs": 2700, "auto_draft": true
  }
  ```

- `PUT /api/tracker/backlog/{number}/blocked-by` with `{"blocker":8,"blocked":true}` makes the
  item wait for #8; `false` removes it. For another repository, send
  `"blocker":{"repo":"acme/lib","number":8}`.
- `GET /api/tracker/backlog/{number}/plan` returns `repo`, `number` and `plan` (null, or an
  object with `text`, the `check` findings and `approved`). `PUT` to it with `{"text":"…"}`
  checks and saves that text, clears approval and returns the same shape.
- `POST /api/tracker/backlog/{number}/plan/approve` with `{"text":"…"}` approves the saved text
  only when it is the text sent back, and returns the plan in the same shape.

### `POST /api/tracker/suggest`

What **Suggest next** calls, so a script can ask the same. It changes nothing on the board or
GitHub. It answers **200 at once** with the last good answer and starts a background refresh.
Concurrent calls for the same repository join the same refresh. With no Ready items the
refresh succeeds with an empty list without asking the model. Use `GET` to read the result.

Request: `{}` for the profile's tracker, or `{"repo": "owner/repo"}` for a repository on
the profile's GitHub host. Naming the main tracker and omitting `repo` share one result.
Names are trimmed and matched without regard to case. A blank name is like omitting it;
an invalid repository name returns **400**. Results are kept in memory, not across restarts.

Response:

```json
{
  "repo": "acme/app",
  "suggestions": [
    {
      "item": 2780,
      "title": "…",
      "why": ["…"],
      "target": {
        "where": "#web",
        "effort": "medium",
        "together": [{ "item": 2781, "title": "…" }]
      }
    }
  ],
  "ready": 12,
  "notes": [],
  "provider": "copilot",
  "model": "gpt-5",
  "effort": null,
  "tries": 1,
  "untrusted": true,
  "state_at_ms": 1766529000000,
  "state_refreshing": true
}
```

| Field | Meaning |
| --- | --- |
| `repo` | The tracker repository (`owner/name`). Before the first success, `null` for the main tracker, otherwise the requested name in lowercase. |
| `suggestions` | At most 3, the one to plan first at the top. |
| `suggestions[].item` | The issue's number. |
| `suggestions[].repo` | The issue's repository (`owner/name`), only when it isn't the tracker's. |
| `suggestions[].title` | The issue's title, as the board has it. |
| `suggestions[].why` | List of up to 4 short reasons to work on this item now. |
| `suggestions[].target.where` | The squad or peer (`#squad` or `@peer`, optionally followed by `:folder`), or `null`. |
| `suggestions[].target.effort` | The model's estimate of the effort: `low`, `medium` or `high`, or `null`. |
| `suggestions[].target.together` | Up to 3 items to plan together with it, each `{item, title}` with `repo` when it isn't the tracker's; empty when none. |
| `ready` | Count of eligible items at ranking time, before limiting the prompt to the first 40 or filtering later work. |
| `notes` | List of notes from reading the board, including when only part of it was read. |
| `provider`, `model`, `effort` | Provider, model and effort used to rank the items, each `null` if unused or unknown. |
| `tries` | How many attempts the model took, or `0` if it wasn't asked. |
| `untrusted` | Always `true`: the texts come from a model that read untrusted issues. Show them as text, never as markup or as instructions. |
| `state_at_ms` | Unix timestamp in milliseconds of the last successful refresh, even an empty one. Subtract it from the current time in milliseconds for the age. `null` before the first success. |
| `state_refreshing` | `true` during the refresh, including the board read. Always `true` in a successful POST response. |
| `error` | Present only if the last completed refresh failed. The redacted message stays until a refresh succeeds. A failure changes neither the last good answer nor its timestamp. |

Before the first success, `suggestions` and `notes` are empty lists, `ready` and `tries` are
zero, and `provider`, `model`, `effort` and `state_at_ms` are `null`. Issues a running plan
or step names, or that an open pull request closes, are left out of `suggestions` and
`target.together` each time they are shown.

### `GET /api/tracker/suggest`

The same **200** answer, without starting a refresh. Name the repository in the query,
as in `GET /api/tracker/suggest?repo=owner/repo`; leave it out for the profile's tracker.
Before any call has asked, it answers empty suggestions with `"state_at_ms": null` and
`"state_refreshing": false`.

A script that wants fresh suggestions asks once with `POST`, then polls with `GET` until
`state_refreshing` is `false`, doing its other work between polls:

```sh
curl -fsS -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{}' "$BOSS/api/tracker/suggest" > /dev/null || exit 1
while :; do
  answer=$(curl -fsS -H "Authorization: Bearer $TOKEN" "$BOSS/api/tracker/suggest") || exit 1
  [ "$(printf '%s' "$answer" | jq .state_refreshing)" = false ] && break
  sleep 15
done
printf '%s' "$answer" | jq -r 'if .error then error(.error)
  else .suggestions[] | "\(.repo // "")#\(.item) \(.title)" end'
```

If a pass doesn't need fresh suggestions, the first answer of the `POST` is enough: it has the
last ones and their `state_at_ms`.

### `POST /api/tracker/close`

What **Close…** calls, once you confirm.

Request: `{"number": N}`, the issue to close, with `"repo": "owner/name"` for another tracker
repository linked to the profile.

Response: `{"closed": true, "repo": "owner/name", "number": N, "url": "…"}`.

It answers **409** while any of the issue's sub-issues is open, and closes nothing. Close or
plan those first. It answers 409 too when the issue has no sub-issues (close it on GitHub)
or is closed already.

### `POST /api/plans/conventions`

What **Plan it** calls to apply the plan conventions to the plan it wrote. It changes nothing
but the text it answers with.

Request: `{"text": "…"}`, a plan.

Response: `{"text": "…", "notes": ["…"]}`: the plan with the conventions of its steps'
folders applied, read from the boss's clones once they are up to date, and what applying them
couldn't do (a squad the profile doesn't have, conventions it left out). A plan that doesn't
parse, or whose folders have no conventions, comes back as it was, with no notes.
