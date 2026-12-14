# The plan view's table

The plan graph (issue [#1399](https://github.com/mcbelton/proofkin/issues/1399)) has a **Table**
view beside **Graph** (and a running plan's **Timeline**). It lists the same steps in plan order,
one row each, with the same links. [ui/plan-graph.js](../ui/plan-graph.js) draws it and
[ui/app.css](../ui/app.css) styles it. The node tests in
[tests/plan_table.test.cjs](../tests/plan_table.test.cjs), run by `tests/ui.rs`, cover it, and the
`table` case of [tests/plan_view_places.test.cjs](../tests/plan_view_places.test.cjs) measures its
width in the **View graph** dialog of a 1024 × 768 window.

## Its columns

| Column | What it says |
| --- | --- |
| Step | The step's name. |
| Kind | Model step, squad step, approval, pull request step, team step, availability step or Microsoft 365 step. |
| Runs on | Who runs it. |
| Depends on | The steps it runs after, and each step whose work it builds on (`apply=`) marked "(applies)": "account (applies)". A fan-in, which applies the work of several steps (`apply=a,b`), marks each: "core (applies), docs (applies)". A step that applies the work of one it doesn't run after names that step last: "layout-review, layout (applies)". |
| Model | Its model and reasoning effort as they resolve: its own, else the plan's, its agent's or its peer's, a default saying so. "claude-opus-5.5 · high (default)" is its own model with its peer's default effort. A step whose card doesn't say shows the model its peer said did the work. A squad step whose member isn't known yet shows only its effort ("effort low (default)"). A step that runs no model shows "—". The column shows only when a step has a model or an effort to show: where none has, it would say "—" on every row. Where each comes from is in [plan-view-data.md](plan-view-data.md). |
| Checks | The checks it asks for. |
| Suggested | In the plan editor, while a model suggests changes: Added, Removed or Changed. |
| Status | In a running plan, what its card says: where it runs, for how long and its attempt, with what it is doing now; how long it took; why it failed; or what it waits for. |
| Problems | In the plan editor, the plan check's errors and warnings on the step. |
| Links | A button that opens the step: in **Tasks** it shows its task, and in the plan editor it edits the step in the side panel. Then its issue and its pull request. |

## How it fits

The table takes its box's width, wrapping only where a cell may wrap, and scrolls where it needs
more:

- **It is as narrow as its words let it be** (issue
  [#1539](https://github.com/mcbelton/proofkin/issues/1539)). What a step runs after and the
  step it applies share the Depends on column, so a step that is both is named once. The Model
  column shows only when a step has a model or an effort, and a status wraps in a column 12 em
  wide at least. So a plan of 19 steps in three parts fits the **View graph** dialog of a
  1024 × 768 window without scrolling sideways.
- **It scrolls in its own box**, sideways and down, as tall as the graph's canvas at most. In the
  **View graph** dialog it fills the room the dialog has left (200 px at least), so its last rows
  and its scroll bar stay in view. The box is a region named by the table's caption, and Tab stops
  on it, so the arrow keys scroll it too.
- **Its header row and Step column stay in view** as it scrolls. They have the page's surface
  color, so what scrolls under them doesn't show through.
- **Names are never broken.** A step's name stays whole on one line in Step and Depends on:
  `own-status` never breaks at its hyphen, and neither does "(applies)". Kinds, peers, the model
  and the effort, and each check stay whole too. A cell with several of them wraps only between
  them, after a comma, before "(applies)" or at a "·".
- **A status or a problem wraps between its words**, each word whole on one line: a step's or a
  peer's name in it ("waiting for wire-passkey-sign-in", "running on builder-two") never breaks
  at its hyphen (issue [#1395](https://github.com/mcbelton/proofkin/issues/1395)). Its column is
  at least 12 em wide, enough for a line of words, and wider for a longer word. Only a run of
  more than 48 characters without a space, such as a hash or a long address, breaks to fit.
- **Every cell stays a table cell.** A row is as tall as its tallest cell, and nothing spills
  past the row's lines, whatever the width (900 to 1920 px, at 80 to 125% zoom).

The [UX check](../README.md#the-ux-check) measures this in a browser, at 390, 1024, 1440 and
1920 px wide in both themes ([e2e/ux/plan-table.mjs](../e2e/ux/plan-table.mjs)). Every step's name in the
table must be on one line, wherever the table names it, and each row's Links cell and its button
and links must stay inside the row, on one line.

## Its links

- **The step's button** is an icon (an arrow) at least 24 px square. Its name and its tooltip say
  what it does and for which step ("Show its task: step own-status").
- **The issue and the pull request** are links by number: "Issue #1399" and "PR #1528". Each opens
  a new tab. Its name says whose it is, how a pull request stands and that a new tab opens:
  "Step ship-it's pull request, #1528, open, CI passing (opens a new tab)". The card in the graph
  says how the pull request stands in its text too.

The table is drawn again each time the plan's steps change, while it shows: chosen again after
the graph or the Timeline, it is drawn with the latest (issue
[#2332](https://github.com/mcbelton/proofkin/issues/2332)). The button or link that had the
focus keeps it, and the table's box takes it when that control is gone. The scroll position
stays.
