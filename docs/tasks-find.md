# Finding in the Tasks pane

The Tasks pane has one find bar, above its sections (issue
[#2497](https://github.com/mcbelton/proofkin/issues/2497)). It shows only the cards that match
what you type, in every section at once: Waiting for your approval, Waiting to start, Inbox,
From an idea, Tasks, Health, Knowledge, Skills, Schedules, Evidence runs and the Audit log. It is in
[ui/pane-find.js](../ui/pane-find.js); the node tests in
[tests/pane_find.test.cjs](../tests/pane_find.test.cjs), run by `tests/ui.rs`, cover it.

## What you can type

- **Words** match the words a card shows, and the peers, repositories and models the page
  knows of it, in any case: `readme deploy` shows the cards that have both, and `acme/app` a
  step that works in that repository though its card doesn't say it.
- **Numbers** match a card's task, plan, pull request or issue number, or a whole number it
  shows: `42` or `#42`. `4` doesn't match 42.
- **Qualifiers** narrow by what the page knows of a card:

  | Qualifier | Matches | Example |
  |---|---|---|
  | `is:` | its state: `running`, `waiting`, `failed`, `done`, `cancelled`, `skipped`, `paused`; `needs-me`, what [Tasks' Needs you](tasks-groups.md) holds; `held`, a merge held while its work goes on; a run's `passed`; a schedule's `active`, or its last run's `passed`, `failed`, `skipped`, `missed`, `not-run`, `no-claims` or `cancelled`; a request's `new`, `triaged` or `waiting`; a monitor's `up`, `failing`, `incident`, `unknown` or `misconfigured` (can't run), and `missed` while it misses its SLO; a topic's `tsg`, `active`, `draft` or `cut`; a skill's `profile` (yours), `plugin` or `built-in` | `is:failed`, `is:needs-me` |
  | `peer:` | the peer (its real or shown-as name), squad, or who asked, in part | `peer:builder` |
  | `repo:` | the repository its step works in, or its pull request's or issue's, in part | `repo:acme/app` |
  | `plan:` | its plan's number | `plan:41` |
  | `pr:` | its pull request's number | `pr:#88` |
  | `issue:` | its issue's, or its plan's tracking issue's, number | `issue:101` |
  | `model:` | the model it ran on, in part | `model:gpt` |
  | `priority:` | its plan's priority: `urgent`, `high`, `normal` or `low` | `priority:urgent` |
  | `since:` | started, ended or asked at or after: a day (`2025-01-31`, from its midnight), a day and time (`2025-01-31T09:30`), a time ago (`30m`, `3h`, `2d`, `1w`), `today` or `yesterday` | `since:2d` |

  Several values of one qualifier match any of them (`is:failed is:cancelled`); different
  qualifiers, words and numbers must all match (`is:failed peer:builder`). Quotes keep a
  value's spaces (`peer:"build box"`). A word with a colon that is no qualifier, such as a
  link, is a word.

A plan's card matches by all its runs' steps (a resume's too), and its state is its newest
run's: a plan whose failed step a later run resumed isn't `is:failed`. Qualifiers read what
Tasks, Schedules, the Inbox, Waiting for your approval, Waiting to start, From an idea, Health,
Knowledge and Skills give their cards ([#2500](https://github.com/mcbelton/proofkin/issues/2500)):
an approval is `is:waiting`, with `peer:` who asked and, for a pull request, its `repo:` and
`pr:`; a plan waiting to start is `is:waiting` since it was kept; an idea's flow has its state
(`running`, `waiting`, `paused`, `failed` or `done`), its `peer:` and `since:` it started. A
monitor has its state and `since:` its last check, and its folder and check are words; a topic
has `since:` it last changed; a skill's description and plugin are words though the list shows
only its name. An approval and a skill say no time, so `since:` leaves none of them. The other
sections' cards match only by their words, so a qualifier leaves none of them.

Evidence runs and the Audit log hold more than the page has, so the server finds in them
instead ([#2499](https://github.com/mcbelton/proofkin/issues/2499),
[Searching evidence runs and the audit log](runs-and-audit-search.md#in-the-web-ui)). Words and
numbers are its `q`, and `since:` its `since`. For Evidence runs, `plan:` is its plan and `is:`
its verdict (`done`, `passed`, `failed` or `skipped`); the Audit log looks for the values of
`peer:`, `repo:`, `model:`, `plan:`, `pr:` and `issue:` among an entry's words. A qualifier a
section can't have, such as `peer:` for an evidence run, matches nothing there, and the section
says why.

A value a qualifier can't read (`pr:abc`, `priority:soon`, `since:later`) is said under the
field, which is marked invalid; the rest of what you typed still finds. **Escape** clears the
field, and **/** comes back to it from anywhere on the page, except while you type in another
field (such as the chat composer) or a dialog is open.

Each qualifier you typed shows as a chip under the field (`peer:carol`), whose **×** takes it
out of the find, and the focus goes back to the field.

## What it shows

- The cards that don't match are hidden; a section's placeholder ("No tasks yet") and the cards
  a section hides itself stay as they are. The words found are marked in the cards shown.
  Evidence runs and the Audit log hide none: they hold what the server found.
- A section without a match folds to its heading while the find is on, and opens again once
  it has one. Skills, inside Knowledge, folds to its own heading: Knowledge stays open while
  Skills has a match, and Skills' link opens its list.
- Under the field, each section shown with cards says how many match: *Tasks 3 of 41*. Evidence
  runs and the Audit log say how many they hold, and of how many match when the server says:
  *Evidence runs 20 of 57*. Each one
  with a match is a link that moves the focus to the section's heading. A polite status line
  says the total once the typing settles: *4 matches in 2 sections*, or that nothing matches.
- Live updates keep the find: a section drawn again is found again.
- In Tasks, the find applies on top of the section's filters, and each status group's count
  says how many of its cards both show: see [Tasks by status](tasks-groups.md). It does the
  same on top of the toolbars of Waiting for your approval, Waiting to start, the Inbox, From
  an idea, Health, Knowledge, Skills and Schedules: see
  [Sorting and filtering the Tasks pane's sections](tasks-section-filters.md).

## Where it is kept

What you type is kept per profile in the browser's storage, and in the address as `q`:
`#tasks?q=is%3Afailed`, beside the [section filters'](ux-guidelines.md) parameters. A reload
keeps it, and a link to that address opens the pane with it, before what storage kept. Opening
the page doesn't change its address; typing does, without adding to the browser's history.
Clearing the field removes `q`. A link within the page that set the address (such as one to a
plan's card) doesn't stop it: the address is the main page's still.
