# Sorting and filtering the Tasks pane's sections

Waiting for your approval, Waiting to start, the Inbox, From an idea, Health, Knowledge, Skills
and Schedules each have the shared filter and sort toolbar
([#2500](https://github.com/mcbelton/proofkin/issues/2500)), the one
[Tasks](tasks-groups.md) has. The pane's [find bar](tasks-find.md) applies on top of it. The
toolbars are in [ui/pane-sections.js](../ui/pane-sections.js); the node tests in
[tests/pane_sections.test.cjs](../tests/pane_sections.test.cjs), run by `tests/ui.rs`, cover
them.

## What each section has

| Section | Filters | Sorts (the first is the default) |
|---|---|---|
| Waiting for your approval | none | Oldest first, Newest first (in the order the requests came) |
| Waiting to start | none | Oldest first, Newest first (by when the lead kept the plan) |
| Inbox | Source (Teams, Mail, GitHub, Azure Boards); State (Waits for you, Not triaged yet, Triaged, Ignored); under **More filters**, Kind and Triage grade | By triage, Newest first, Oldest first (by when it was asked) |
| From an idea | none | Oldest first, Newest first (by when the flow started) |
| Health (its monitors) | State (Incident, Failing, Can't run, Unknown, Up); under **More filters**, SLO (Missed, Met) and Folder | Name A–Z, Problems first, Lowest availability first |
| Knowledge (its topics) | Kind (TSGs, From Microsoft 365, Other topics); Sharing (Private, Own peers, Named peers, Any peer, Not shared); under **More filters**, TSG status (Active, Draft) | Name A–Z, Changed last first, Largest first |
| Skills | Source (Yours, From a plugin, Built-in); under **More filters**, Sharing of yours and Plugin | Name A–Z, Yours first |
| Schedules | State (Running, Active, Paused); under **More filters**, Last run (Passed, done · nothing proven, Failed, Skipped, Missed, Didn't start, Cancelled, Not run yet) | Order added, Next run first, Name A–Z, Ran last first |

In the Inbox:

- **Source** keeps the requests asked in that place; a request asked in several places matches
  each of them.
- **Kind** offers the kinds the triage named of the requests listed; a triage that named no
  kind counts by its verdict (*For your information*, *Needs nothing*), as the Inbox's tallies
  do.
- **Triage grade** keeps the requests you graded right (kind and repository both right), wrong
  (either one wrong), or triaged and not graded yet.
- **By triage** is the Inbox's own order: the requests waiting for you, then those not triaged
  yet, then the triaged ones, then the ignored ones, each newest first.
- The ignored requests stay folded under their own heading, unless **Ignored** is on: then they
  are listed with the rest.

In the others:

- **Problems first** lists Health's monitors with an open incident, then failing, then those
  that can't run (their folder or check is gone), then those not checked yet, then those up.
  **Lowest availability first** puts the monitors with no data yet last. **Folder** offers the
  folders the monitors check.
- Knowledge's **Sharing** is who plan steps may give a topic to; a topic whose sharing can't be
  read is **Not shared**, as no step gets it. **Largest first** is by the topic's size.
- Skills' **Sharing of yours** keeps only your own skills: the others have no scope, and go
  wherever a step names them. **Plugin** offers the plugins the skills come from.
- **Order added** is the agent's own order of Schedules. **Next run first** puts a schedule
  that is running, paused or has no next run last.
- The Health line's numbers for the last day, people and incident log follow the monitors and
  aren't filtered.

Chips of one group match any of them; different groups must all match. When the filters hide
every item a section has, it says so: *None shown: the filters hide them. Clear shows them
all.*

## When the toolbar shows

A section with five items or fewer shows only the find bar. Its toolbar shows once it holds
more, and stays while its filters or sort aren't the defaults, so you can clear them, or while
a control of it has the focus.

## Where it is kept

Each section's filters and sort are kept per profile in the browser's storage, and in the
address beside the find's `q`, each under its own prefix: `#tasks?approvals-sort=newest`,
`after-sort`, `ideas-sort`, the Inbox's `inbox-source`, `inbox-state`, `inbox-kind`,
`inbox-grade` and `inbox-sort`, Health's `health-state`, `health-slo`, `health-folder` and
`health-sort`, Knowledge's `kb-kind`, `kb-sharing`, `kb-tsg` and `kb-sort`, Skills'
`skills-source`, `skills-sharing`, `skills-plugin` and `skills-sort`, and Schedules'
`schedules-state`, `schedules-last` and `schedules-sort`. A reload keeps them, and a link to
that address opens the pane with them. A live update keeps them too.
