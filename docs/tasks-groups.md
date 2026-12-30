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
| **Needs you** | A failed step that waits for your decision, unless later plans on its issues passed with their pull requests merged and closed every issue it worked on as completed (its card says *No longer needed*, #2785, #2975; while some are open it stays and says which were finished) or its run still goes on and an automatic resume or one you queued follows it (**Try again when the run stops**, #2961; a step that timed out after making progress can also **Try again now**, #2962, and runs again at once inside its run); or one still going that is paused (by you, or by its peer), has its merge held and due (its pull request is ready and the boss would merge it but for the hold, with no sign-off still to come and main not failing, #4575; until then the plan stays in the group its work gives it, and the **Merge held** filter finds it either way), waits for a sign-off or question for you, or, before it is sent, for you to approve sharing knowledge with its peer, has a merge left to you or yours to make, needs a person, or whose plan's start is blocked or waits on stuck work. |
| **Running** | Work a model or check is doing now. |
| **Waiting** | Work that has started and waits on something outside it: GitHub's checks, a review, its peer (its lost connection too), a folder, a retry, or a slot for its next step. Its card says what for. |
| **Not started** | No step has started: queued for a slot, or waiting for other plans or pull requests (`wait:`) or for its start time. Its card names what it waits for, such as *after plan 4737 (#4476) and pull request #4600*. |
| **Done** | Ended today, with every step done. |
| **Failed** | Ended today with a failed step that needs nothing from you now: its automatic resume is queued (the card says when), or a later plan superseded it. A failed run that waits for your decision is in **Needs you**. |
| **Cancelled** | Ended today, cancelled. Work cut off when the agent stopped counts as ended when the agent started again. |
| **Ended before today** | Work that ended before today (by your clock), collapsed. Its header counts by outcome, such as *12 done, 2 failed, 1 cancelled*. |

Each group is also a **Status** filter chip, and a group with no cards is hidden.

Until [#4602](https://github.com/mcbelton/proofkin/issues/4602), **Waiting** held the work that
hadn't started too, and one **Ended** group held all that ended. A link or a saved filter that
names **Ended** now turns on **Done**, **Failed**, **Cancelled** and **Ended before today**.

A plan and the runs that resume it are one card, in the group of its newest run: a plan
that failed and is being resumed shows under **Running**. A card moves to its new group as
its work changes. A pull request step shows its number on the card, including when a
resumed step is shown under the original plan.

Holding a merge doesn't move a plan to **Needs you** by itself (#4575). The plan stays in the
group its work gives it until the pull request is ready to merge and only waits for you to
release the hold. While a sign-off holds it too, its card says *Waiting for a sign-off*, and
while its repository's main is failing, *Waiting to merge*. The **Merge held** filter finds it
either way.

A plan waiting for overlapping work stays in **Not started** (**Waiting**, if it resumes a run
that had started) unless it needs a decision (#1094, #4176). When Proofkin is following the
pull request, the wait links to its step and shows the current plan, any plan it automatically
resumed, the peer and the step's progress. If the step needs a person, ended (failed,
cancelled or skipped) with no resume pending or going, is paused, waits for a paused peer, or
needs an owner to merge, release a hold that is due (**Hold all merges** too) or give a
sign-off they were asked for, the waiting plan moves to **Needs you** and says why.
**Not a real overlap** and **Start without waiting** stay on the waiting plan in either group.

Each group's heading is a button that collapses or expands it, with its count: *Running 3*,
or *Running 1 of 3* while the filters or the find hide some. **Ended before today** counts by
how the work ended, leaving out what there is none of: *12 done, 2 failed, 1 cancelled*, or
*3 of 15: 2 done, 1 failed* while some are hidden. A group they hide all of says so ("None
shown: the filters or the find hide them."). What you collapse is kept per profile in the
browser's storage; the groups start expanded, and **Ended before today** starts collapsed.

## The statuses on a card

Each card, step and feed line shows its status as one chip from a closed set, worst first:
**Failed**, **Timed out**, **Lost contact**, **Needs you**, **Cancelling…**, **Paused**,
**Running**, **Waiting**, **Resumed**, **Cancelled**, **Skipped** and **Done**. Each has one
word, one icon and one color, the same in Tasks, the feed, the Inbox and the plan's cards, and
the icon and the word stay in forced colors. The table, with what each means, is in the
[UX guidelines](ux-guidelines.md#components) (#2620).

- **Paused** (it resumes) is apart from **Skipped** (it won't run).
- **Timed out** (its `timeout=` stopped it) and **Lost contact** (its peer went away, and its
  work may run still) are never shown as **Failed**.
- **Cancelling…** shows until every peer running the work confirms the stop. A peer that went
  away can't confirm, so it isn't waited for, and the run ends as **Cancelled** after 20 s
  without an answer.
- A plan's card rolls its steps up worst first, with counts in words: "1 failed · 2 need you ·
  5 done".
- What a waiting step waits for is beside its chip, in words (the chip **Waiting**, then "on
  GitHub").

The words on a card fit its group (#4602):

- A **Not started** plan says in one phrase what it starts after or waits for: *Starts after
  plan 4737 (#4476) and pull request #4600.*, *Waits for a free slot on w1.* or *Starts at 23:41,
  when w1's hourly limit (20 tasks) frees one.* A plan is named with its issue when Tasks still
  has that plan, and a number that Tasks can't tell for a pull request or an issue stays as the
  plan wrote it. A start time shows only when a peer's hourly limit gives one. The card's title
  says when the plan was *added*, not *started*.
- A **Waiting** card says beside its chip what the step waits for.
- A **Failed** card says when its automatic resume starts, or which later plan superseded it.
- Work that ended never says it waits or is paused.

## What needs you: the strip

A strip above **Tasks** and the [Inbox](inbox.md) says "2 need you" (#2619). It pins each step
or request that waits for you (a sign-off, a merge hold, a question) and says what it is, where,
why and since when. An item stays in it until it is resolved, and can't be dismissed. The
**Needs you** group below holds the same work with the rest of Tasks' cards.

A screen reader hears what enters and leaves the strip, such as "Needs you now: Passkey
review." Once the page has loaded, nothing is said until the tasks, approvals and Inbox have all
been read, so what already waited isn't read out (#3142). One announcement names at most three
items and counts the rest: "Needs you now: A; B; C; and 7 more." "No longer needs you" does the
same. The status line sits outside the panes, so it is heard while the tasks pane is collapsed,
and the collapsed pane's head shows the count, such as "2 need you"; that button expands the
pane at the strip (#3142).

## Live updates

**Pause live updates** (`aria-pressed`) pauses the feed, Tasks and the run stats: while paused it
reads "Paused · 3 updates waiting", and nothing moves. A live part (the feed, Tasks, the evidence
runs) says "Live · updated just now", then the time. When the event stream drops, its cards
stay and each part says "Last seen 12:04", under one "Reconnecting…" banner that clears itself.
A tab that was hidden refetches when it comes back, and says "Live · updated just now". A part
whose peer was lost says **Lost contact**, never **Failed**.

## Filters and sorts

The toolbar over the list shows the **Status** chips, one for each group, and under
**More filters** (which says how many are on):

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
more are hidden and stay", "1 failed hidden"), Select failed ticks only the cards shown whose
status is Failed (not those that timed out or lost contact) and says how many more are hidden,
and Clear finished clears only the done and cancelled cards shown, keeping those that failed,
timed out or lost contact, at once, with an **Undo** that says how many more are hidden and
stay, for ten minutes. **Clear selected** clears what you ticked, the same way. **Select
failed** and **Clear finished** go by how the work ended, not by its group: Select failed also
ticks a failed card in **Needs you** or **Ended before today**, and Clear finished never takes
work that hasn't ended or that waits for you.

## Links to a card

The links that go to a card in Tasks (a plan's chips and **Show its task** in the Plans view,
a lead session's plans and steps, *Resumed in plan N*, *Continued in plan N*, *Its work goes on
in plan N* and *Builds on plan N's run*, a tracker item's plan, the task **Ask
again** made) expand the group that holds it, and keep it so, then scroll to it and give it
the focus. A list put off while it was hidden (its pane collapsed, #2332) is drawn first, so the
card is its latest. When the filters or the find hide it, a note over the list says so ("Task #3 is
hidden by the filters or the find.") with the focus on its **Clear**, which clears both and
shows the card. Only work Tasks no longer has is said to be gone.

## Who started it

The steps of a plan a schedule started say so (*started by a schedule*), as those the Inbox
started do (*started by the Inbox*), and the **Kind** chips match them; both are kept across a
restart of the agent. Plans a schedule started before this change show as plain plans.
