# Board items

**Settings › GitHub and the tracker › Tracker › Board items** lists the open issues of the
profile's tracker by their status on the board, so you can plan from it: take the items in
order, and start a plan on each with **Plan it** or **Draft with a model…**. This page covers
what each row shows, the order of the rows, the filter, **Close…**, **Suggest next**, and the
API behind them (#2812). How an item's sub-issues and needs are read, and what **Plan it**
makes of them, are in the [README](../README.md#the-lifecycle-from-a-fresh-project-to-operations).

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

- each *Ready* item's labels, what it needs (*blocked by*), its age and its title;
- the plans running now and the files they change, to see which items would overlap them;
- the recent failed runs;
- the repository's [plan conventions](plan-conventions.md).

It answers with up to 3 suggestions, best first. Each is a few short bullets:

- the item;
- why now;
- a target: the squad or peer the plan conventions name, the effort, and any items to plan
  together with it.

**Suggest next never drafts or submits anything.** Each suggestion has **Draft with a
model…**, which opens the draft dialog filled in with that item and target, for you to read
and change before anything is sent. What the model wrote came from issue texts that anyone may
have written, so it is untrusted: the dialog shows it as plain text and never acts on it.

## API

Both tracker calls answer errors as JSON `{"error": "…"}`, with the status code that says what
was wrong.

### `POST /api/tracker/suggest`

What **Suggest next** calls, so a script can ask the same. It changes nothing.

Request: `{}` for the profile's tracker, or `{"repo": "owner/repo"}` for another repository
linked to the profile.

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
  "untrusted": true
}
```

| Field | Meaning |
| --- | --- |
| `suggestions` | At most 3, the one to plan first at the top. |
| `item` | The issue's number. |
| `repo` | The issue's repository (`owner/name`), only when it isn't the tracker's. |
| `title` | The issue's title, as the board has it. |
| `why` | Short bullets: why this item now. |
| `target.where` | The squad or peer, as the plan conventions name it (`#squad`, `#squad:folder` or `@peer`), or `null`. |
| `target.effort` | The model's estimate of the effort: `low`, `medium` or `high`, or `null`. |
| `target.together` | The items to plan together with it, each `{item, title}` with `repo` when it isn't the tracker's; empty when none. |
| `ready` | How many Ready items the model was told of. |
| `untrusted` | Always `true`: the texts come from a model that read untrusted issues. Show them as text, never as markup or as instructions. |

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
