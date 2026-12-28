# Searching evidence runs and the audit log

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

`GET /api/runs` and `GET /api/audit` search the saved runs and the agent's audit log
on the server. They page back from the newest, so a client can reach every run and every
entry, not only the newest 20 runs or 50 entries (#2499). Both answer at the web UI's address,
with its token as a bearer ([Troubleshooting](troubleshooting.md#where-to-look-first)).

A value either one can't read gets `400` and `{"error": "..."}`, which says what it takes,
such as `verdict is one of pass, fail, none, pr, not "passed"`.

## Times

`since` and `until` take any of these:

- a span back from now: `7d`, `24h` or `30m`;
- an RFC 3339 time, such as `2026-12-01T09:00:00Z`;
- a date, `2026-12-01`;
- Unix milliseconds.

`since` includes its time and `until` doesn't. A date as `until` includes that whole day.

## Words

`q` keeps what has each of its words, in any case, anywhere in what it searches. A `limit` that
isn't a whole number from 1 up gets `400`; one above the most is taken as the most.

## `GET /api/runs`

| Parameter | What it keeps |
| --- | --- |
| `q` | Runs with each word in their id, title, plan (`plan 12`) or the run they resume. |
| `verdict` | One or more, comma-separated: `pass`, `fail`, `none` (no claims) or `pr` (passed on its pull requests' checks). |
| `plan` | The runs of one plan, by its ID, a number such as `12`. |
| `since`, `until` | Runs that started in that time. |
| `cursor` (or `before`) | Runs older than this run id, the `next` of the page before. `cursor` is the name every paged list of the web UI's API takes (#3182); `before` still works. |
| `limit` | At most this many runs: 20 if not given, at most 200. |

The answer has `runs` (newest first), `total` (how many runs the search keeps, on every page),
and `next`, the cursor of the older page (`null` on the last one). Without `limit`, it also
has `resuming`, `run_links` and `auto_resumes`, as before.

With `limit` (#3182), each run is a row: what the run list's card shows of it (`id`, `title`,
`started_unix`, `passed`, `pull_request_checks_passed` when true, `proven`, `claims`, `steps`,
`steps_done`, `resumes`, `resumed_by` and `plan`), not its steps' outcomes (`step_outcomes`),
the resumed run's plan (`resumes_plan`) or its steps' roll-up (`state`), which
`GET /api/runs/{id}` has. The answer has `runs`, `total`, `next`, `limit` and `version`, the
version of the runs' index the page is of, which moves each time a run is saved, added or
removed. It leaves out `resuming`, `run_links`, `auto_resumes` and `run_superseded` unless
`lists=true` is also given. With `lists=true` and no `limit`, the agent returns only those
four fields, not the saved runs. A page that hasn't changed gets `304 Not Modified` for the `ETag` it
was given, as every API list does. `since` stays a time here, not a version.

A request without any of these parameters still answers every run, with `total` and a `null`
`next`, as it did before them. Any of them, `limit` included, makes it a page; without
`limit`, its runs are whole, as before.

The runs come from an index the web UI keeps of them (#3180), not from reading every run's
`run.json` on each request. The index reads them once when the web UI starts. After that, a
run Proofkin saves (new, or saved again because its state changed) updates the index, and a
run folder that appears or is removed, such as by another `proofkin` process, is found when
the runs folder changes. A `run.json` saved again by another process (its modified time or
size changed) is read again in the background, at most every 10 seconds while the runs are
asked for, so it shows within about 10 seconds. A `limit` copies only that many runs from the
index.

Opening one run (`GET /api/runs/{id}`) reads only that run's record, off the server's
async workers. Its `summary.resumed_by` comes from the same index as the list. `can_resume`
is a hint for the **Resume…** button, not a placement check. For a run with unfinished steps,
`resume_refused` says why it can't be resumed while it is still going, is being resumed or is
another agent's; otherwise it is null. Opening **Resume…** reads
`GET /api/runs/{id}/resume-preview` separately, which follows the runs folder for a run that
resumed this one, even if another process saved or removed it. When `placements_pending`
is true, the dialog reads `GET /api/runs/{id}/resume-preview/placements` for other peers
and folders, and again for one step (`?step=…&model=…&effort=…`) when you choose another
model or effort for it. The report and the actual resume each check the run's signatures
afresh. The two preview reads aren't cached either, but they reuse what an earlier check of
the signatures proved while the run's files are unchanged by size, modified time and hash
([more](troubleshooting.md#a-slow-resume-preview)).

`proofkin runs show <id> --profile <name>` and the API's `report` list each wait released
by hand, with the time in UTC, who released it and where from. `GET /api/runs/{id}` also
returns `released_waits`, one entry per wait even when one click released several. Each
entry has `wait` (such as `plan 3480` or `owner/repo#123`), `action` (`start_without_waiting`,
`start_now` or `not_overlap`), `by`, `from` and `ts_ms` (Unix milliseconds), from the same
`plan_wait` audit entry. The `from` field is `web_ui`, `command_line` (filter with `--from cli`)
or `api`. **Run after it** adds a wait, and a dependency finishing meets one;
neither is a manual release. Runs without recorded releases return an empty list.

The run links, pending automatic resumes and superseded runs that `GET /api/runs` and
`GET /api/state` answer (`run_links`, `auto_resumes`, `run_superseded`) come from the same
index (#3364): beside each run's summary it keeps the run it resumes, its automatic try, the
automatic resume the boss would make of it, and what the tracker needs to tell whether a later
plan superseded it. After a run is saved, the lists are worked out again from the index
without reading any other run's `run.json`. A run folder another process adds or removes, or
a record it saves again, changes the lists as soon as the index finds it (see above), without
waiting for a run saved here.

```powershell
$h = @{ Authorization = "Bearer $token" }
$page = Invoke-RestMethod "http://127.0.0.1:<port>/api/runs?verdict=fail&since=7d" -Headers $h
Invoke-RestMethod "http://127.0.0.1:<port>/api/runs?verdict=fail&since=7d&before=$($page.next)" -Headers $h
```

## `GET /api/audit`

| Parameter | What it keeps |
| --- | --- |
| `q` | Entries with each word in their text, step, pull request, plan, run or peer. |
| `kind` | One or more, comma-separated, of the kinds `proofkin audit` shows: `task`, `merge` (an automatic merge), `pause`, `control`, `stand_in`, `merge_hold`, `limits`, `peer_review`, `peer_approval`, `peer_account`, `knowledge_share`, `conversation`, `chat_memory`, `chat_action`, `chat_tool_action`, `plan_priority`, `plan_wait` (a wait added or released by hand), `plan_pause` (a plan or a step [paused or resumed](plans.md#plan-pause)), `peer_name`, `fix_main`, `owner_merge`, `inbox_call`, `inbox_run`, `inbox_act`, `inbox_delete`, `inbox_done`, `branch_removed` (a task branch [housekeeping](housekeeping.md) removed), `worker_edit` (what its owner changed about a digital worker, in the worker's own log). |
| `by` | Who did it, one or more of `you`, `lead` (a lead session), `boss` (the agent on its own, such as an automatic merge or a schedule), `peer` (a peer's task or request, or a plan's wait or pause changed by another GitHub account you let use the web UI) and `token` (a wait or pause changed with no known user, such as with the agent's link or `proofkin plan pause`). |
| `from` | Where it was asked, one or more of `web_ui`, `cli`, `lead`, `schedule`, `api` (a wait, or a plan's pause, changed by an unmarked or unknown client) and `idea` (an Idea that paused or resumed its running plan). An entry that doesn't say where it came from matches none of them. |
| `since`, `until` | Entries written with a time in that span. |
| `before` | Entries written before this cursor, the `next` of the page before. |
| `limit` | At most this many entries: 50 if not given, at most 1000. |

The answer has `entries` (newest first, in the order the log has them), `enabled`, and `next`,
the cursor of the older page (`null` on the last one). `before` is a number, as `next` is; any
other value gets `400`. An agent that isn't serving and has no audit log yet answers
`enabled: false`, with no entries and a `null` `next`.

The log is read from its end, a piece at a time, until the page is full. It isn't loaded whole,
however long it grows.

`next` is where the page's oldest entry starts in `audit.jsonl`, not a time. Entries aren't
written in time order: a task's entry has the time its request came, but is written when the
task ends. A time cursor would skip some entries or show them twice. Proofkin only appends to
the log, so the cursor stays valid as entries are added.

## In the web UI

The Tasks pane's **Evidence runs** and **Audit log** ask these for what they show
([ui/pane-pages.js](../ui/pane-pages.js)). Each has the pane's filter toolbar: Evidence runs by
verdict (Pass, Fail, No claims, PR checks passed); the Audit log by who did it (Done by), and,
under More filters, where it was asked (From) and its kind. The chips that are on, and what the
pane's [find bar](tasks-find.md) asks, are the request's parameters, sent again once the typing
settles. What a section can't have, such as `peer:` for an evidence run, asks nothing and says
why in the section.

Each section holds the newest page (20 runs, 50 entries). Its count says how many it holds, and
of how many match when the server says: *20 of 57* (the audit log doesn't say). **Load older**
under the list adds the page before, until the first. While it loads it is `aria-disabled` and says
*Loading…*. If it fails, why shows under it and the list stays as it was. What it loaded is
said in a status line, and once nothing older is left the focus goes to the first card it
added. A live update asks again for as many as the section holds, so what Load older loaded
stays; an older page that comes after a live update redrew the list is dropped, and Load older
then asks past the list's new end.

## `proofkin audit`

`proofkin audit` takes the same search, filters and paging as flags:

| Flag | Parameter |
| --- | --- |
| `--search WORDS` | `q` |
| `--kind`, `--by`, `--from` | `kind`, `by`, `from` |
| `--since`, `--until` | `since`, `until` |
| `--before CURSOR` | `before` |
| `--limit N` | `limit`: 20 if not given, with no upper limit |

Each page prints oldest first, newest at the bottom, as `proofkin audit` always has. When older
entries match, it ends with `older entries: add --before CURSOR`; run it again with the same
flags and that `--before` for the page before. With `--json` that line goes to stderr, so
stdout stays one JSON record a line. A value it can't read is refused, naming the flag, such as
`--kind is one of task, merge, ...`. The search flags don't go with `--export`.

```powershell
proofkin audit --kind task --by peer --since 7d --profile alice
proofkin audit --kind task --by peer --since 7d --before 81234 --profile alice
proofkin audit --kind plan_wait --search 3497 --profile alice
```

`plan_wait` entries are written by **Start without waiting**, **Start now**, **Not a real
overlap** and **Run after it** (see [a plan's waits](plans.md#plans-that-wait-and-plans-that-touch-the-same-files)).
The `plan_wait` field names the action. The feed and `proofkin audit` use the same wording:

| `plan_wait` | Example |
| --- | --- |
| `start_without_waiting` | Plan 3497 starts without waiting (by you, web UI): it waited for plan 3480 |
| `start_now` | Plan 3497 starts now (by you, web UI): it waited for plan 3480 and #123 |
| `not_overlap` | Plan 3497 no longer waits for plan 3480 (by a token, API): not a real overlap |
| `run_after` | Plan 3497 waits for plan 3480 (by a token, CLI) |
