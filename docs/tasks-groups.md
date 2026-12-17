# Tasks by status

The **Tasks** section of the Tasks pane lists its plans and tasks by status (issue
[#2498](https://github.com/mcbelton/proofkin/issues/2498)), with filters and sorts in the
section's toolbar and the pane's [find bar](tasks-find.md) on top. It is in
[ui/task-groups.js](../ui/task-groups.js); the node tests in
[tests/task_groups.test.cjs](../tests/task_groups.test.cjs), run by `tests/ui.rs`, cover it.

## The groups

In this order:

| Group | What is in it |
|---|---|
| **Needs you** | A failed step, unless later plans on its issues passed with their pull requests merged and closed every issue it worked on as completed (its card says *No longer needed*, #2785, #2975; while some are open it stays and says which were finished) or its run still goes on and an automatic resume or one you queued follows it (**Try again when the run stops**, #2961); or one still going that is paused (by you, or by its peer), has its merge held, waits for a sign-off or question for you, or whose plan's start waits on a failed wait or an overlap with other work. |
| **Running** | Work a model or check is doing now. |
| **Waiting** | Queued, or waiting for other plans, pull requests, GitHub, a free slot or folder. |
| **Ended** | Done, cancelled or resumed. Work that ended before today (by your clock) is in **Ended before today** inside it. |

A plan and the runs that resume it are one card, in the group of its newest run: a plan
that failed and is being resumed shows under **Running**. A card moves to its new group as
its work changes.

Each group's heading is a button that collapses or expands it, with its count: *Running 3*,
or *Running 1 of 3* while the filters or the find hide some. A group they hide all of says
so ("None shown: the filters or the find hide them."). What you collapse is kept per
profile in the browser's storage; **Ended before today** starts collapsed.

## Filters and sorts

The toolbar over the list shows the **Status** chips, and under **More filters** (which says
how many are on):

- **Kind:** plans, single tasks, chat questions, or work started by a lead session, the
  Inbox or a schedule.
- **Runs on:** each peer and squad that has work here.
- **Repository:** each repository the work is in.
- **Priority:** a plan's priority (single tasks have none).
- **Pull request:** has a pull request, or its merge is held.

Chips of one kind show what any of them matches; different kinds must all match. A chip
you turned on stays while no work has it, so you can turn it off.

**Sort** orders the cards within each group: **Newest started** (the default), **Oldest
started**, **Recently active** (the last step change), **Priority** (urgent first), **Most
progress** (steps done out of steps) and **Plan number** (plans first, then single tasks).

The filters and sort are kept per profile in the browser's storage and in the address
(`#tasks?is=needs&kind=plan&sort=oldest`), so a reload or a shared link keeps them; **Clear**
resets them. A link that names none of them, such as one with only the find's `q`, leaves
them as they are.

## With the find bar

The find's matches apply on top of the filters. **Select failed** and **Clear finished** act
on the cards shown: while some are hidden, the head says so ("Clears the 2 finished shown; 3
more are hidden and stay", "1 failed hidden"), Select failed ticks only the failed cards shown
and says how many more are hidden, and Clear finished clears only the done and cancelled
cards shown, at once, with an **Undo** that says how many more are hidden and stay, for ten
minutes. **Clear selected** clears what you ticked, the same way.

## Links to a card

The links that go to a card in Tasks (a plan's chips and **Show its task** in the Plans view,
a lead session's plans and steps, *Resumed in plan N*, *Continued in plan N*, *Its work goes on
in plan N* and *Builds on plan N's run*, a tracker item's plan, the task **Ask
again** made) expand the groups that hold it, and keep them so, then scroll to it and give it
the focus. A list put off while it was hidden (its pane collapsed, #2332) is drawn first, so the
card is its latest. When the filters or the find hide it, a note over the list says so ("Task #3 is
hidden by the filters or the find.") with the focus on its **Clear**, which clears both and
shows the card. Only work Tasks no longer has is said to be gone.

## Who started it

The steps of a plan a schedule started say so (*started by a schedule*), as those the Inbox
started do (*started by the Inbox*), and the **Kind** chips match them; both are kept across a
restart of the agent. Plans a schedule started before this change show as plain plans.
