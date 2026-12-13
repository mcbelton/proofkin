# Finding in the Tasks pane

The Tasks pane has one find bar, above its sections (issue
[#2497](https://github.com/mcbelton/proofkin/issues/2497)). It shows only the cards that match
what you type, in every section at once: Waiting for your approval, Waiting to start, Inbox,
From an idea, Tasks, Knowledge, Schedules, Evidence runs and the Audit log. It is in
[ui/pane-find.js](../ui/pane-find.js); the node tests in
[tests/pane_find.test.cjs](../tests/pane_find.test.cjs), run by `tests/ui.rs`, cover it.

## What you can type

- **Words** match the words a card shows, in any case: `readme deploy` shows the cards that
  have both.
- **Numbers** match a card's task, plan, pull request or issue number, or a whole number it
  shows: `42` or `#42`. `4` doesn't match 42.
- **Qualifiers** narrow by what the page knows of a card:

  | Qualifier | Matches | Example |
  |---|---|---|
  | `is:` | its state: `running`, `waiting`, `failed`, `done`, `cancelled`, `skipped`, `paused`; a run's `passed`; a schedule's `active`; a request's `new`, `triaged` or `waiting` | `is:failed` |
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
Tasks, Evidence runs, Schedules and the Inbox give their cards; the other sections' cards
match only by their words, so a qualifier leaves none of them.

A value a qualifier can't read (`pr:abc`, `priority:soon`, `since:later`) is said under the
field, which is marked invalid; the rest of what you typed still finds. **Escape** clears the
field.

## What it shows

- The cards that don't match are hidden; a section's placeholder ("No tasks yet") and the cards
  a section hides itself stay as they are.
- Under the field, each section shown with cards says how many match: *Tasks 3 of 41*. Each one
  with a match is a link that moves the focus to the section's heading. A polite status line
  says the total once the typing settles: *4 matches in 2 sections*, or that nothing matches.
- Live updates keep the find: a section drawn again is found again.
- In Tasks, the find applies on top of the section's filters, and each status group's count
  says how many of its cards both show: see [Tasks by status](tasks-groups.md).

## Where it is kept

What you type is kept per profile in the browser's storage, and in the address as `q`:
`#tasks?q=is%3Afailed`, beside the [section filters'](ux-guidelines.md) parameters. A reload
keeps it, and a link to that address opens the pane with it, before what storage kept. Opening
the page doesn't change its address; typing does, without adding to the browser's history.
Clearing the field removes `q`.
