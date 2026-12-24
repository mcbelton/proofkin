# Board items

**Settings › GitHub and the tracker › Tracker › Board items** lists the open issues of the
profile's tracker by their status on the board, so you can plan from it: take the items in
order, and start a plan on each with **Plan it** or **Draft with a model…**. This page covers
what each row shows, the order of the rows, the filter, **Close…**, **Suggest next**, and the
API behind them (#2812). How an item's sub-issues and needs are read, and what **Plan it**
makes of them, are in [The lifecycle](lifecycle.md).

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

## API

The tracker calls answer request errors as JSON `{"error": "…"}` with an error status.
An error **during a background refresh** is part of the next successful read instead.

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
