# From an idea

**New from an idea** (issues #1047 and #1688) takes an idea from the problem it solves to its
implementation in three stages: the spec and a runnable prototype, the architecture and
design, then readiness and the implementation plan. Each stage runs built-in playbooks as
plans, lands its work through a pull request, and waits for your approval before the next
one starts. Open it with **New from an idea…** on the **From an idea** panel above Tasks, or
run `proofkin idea new`. [From an idea](#from-an-idea-1), further down, has every
detail; this page walks through it in order.

The dialog keeps its title, a one-line intro and where you are (**1. The idea**, then
**2. Preview the stages**) at the top, and **Cancel**, **Back** and its main button at the
bottom, on any window height; only what is between them scrolls. Its fields are in section
cards that follow the parts below: **The idea**, **Who does the work**, **Where it goes**, and
**Reviewers, checks and knowledge**, folded until you open it.

It opens on the problem's field. When Next or Start stops on a problem, the focus goes to the
first field that has one, which a screen reader says is invalid and why. Errors and warnings
start with **Error:** or **Warning:**, not only a color. Escape or a click outside the dialog
asks before closing it while it holds something you typed, attached or edited. What you typed
stays in it while the tab is open, and shows again when you reopen it; reloading or closing
the tab loses it.

## 1. The idea

Write the problem it solves (its first sentence names the flow), and, if you like, its users
and its constraints. [Images](web-ui.md#attachments-in-a-message) of the problem stay with the
flow and go to the steps that plan from it, never to the tracker.

## 2. Who does the work, and where it goes

**Peer or squad** offers only those that can do the work:

- the connected peers that run coding tasks, and either share a folder you may edit or can
  link a new repository for you;
- the squads, such as `#devboxes`, with at least one such member. A squad's members that
  share the folder do its steps (`#devboxes:app`), and the stage's pull request lands
  through the squad.

Paused and offline peers and squads are marked, and never picked for you, not even when you
picked one last time. Otherwise the dialog picks again the peer or squad, folder and
reviewers you picked last time: your browser keeps them for each profile, so they last a
reload. Microsoft 365 workers, such as `m365-reader` and `ux-m365`, don't run
coding steps and aren't offered. When nothing can be picked, the field says why.

When the folder's repository keeps [plan conventions](plan-conventions.md), its `squad:`
does the work unless you picked the peer or squad yourself since opening the dialog.

**Where the work goes** is one of:

- **A folder the peer shares.** Each stage's work lands there through a pull request when
  the folder takes pull request steps; otherwise it stays on the plans' branches, and the
  approval request says so.
- **A new repository.** See the next part.

## 3. A new repository, on any worker

Pick its name, its starter (its checks and CI come with it), private or public, and its
owner. It is made with your GitHub account, as
[New repository](lifecycle.md#new-repository-starting-an-app) makes it, and linked as a folder
that takes pull request steps on the worker you picked:

- **One of your digital workers** gets it with full access for you.
- **A connected worker that isn't one of your digital workers**, such as an agent on another
  machine, gets it only as its owner allows: it must let you control it
  (`proofkin peers control <you> on` on its agent), and its allowlist decides your access.
  Its own agent clones it with its own GitHub account.
- **A squad** gets it once, linked on each member that can have it, so the squad's steps run
  where it is. You're told why each other member doesn't get it.

A new repository that is a [work repository](work-repositories.md) (made with an account on a
GitHub Enterprise host such as GHE.com, or one you marked as a work account) goes only to workers
on company-managed machines: a worker on a personal machine, or one not known to be managed, is
refused before anything is made, and a squad's member on one is left out and named.

Nothing is made before you confirm its name, visibility and owner (**Create repository and start**).

## 4. Reviewers, checks and knowledge

Under **Reviewers, checks and knowledge**, **Reviewers** is one of your existing squads with a
connected member that can do the work: it reviews the implementation. Each squad shows how many
members it has and how many are connected; their names are in its tooltip and, for the one
picked, under the field. Your last pick comes first, then `qa` when you have it. When none fits,
the field says how to make one: **New squad** under
**Settings › Peers and allowlist**, or `proofkin squad create NAME --member PEER`, and Start
refuses until you do. The **Test check** and **Lint check** name the checks the
implementation runs: the folder's own, or a built-in one such as `changed`, both offered as
you type (`test` and `lint` when empty). When the folder's plan conventions have `verify:`,
its first check fills Test and its second Lint, and the hint says so; with `checks: ci`, it
also says tests are left to the pull request's CI. Picking another folder replaces only the
checks you didn't change.

**Knowledge** lists your [knowledge topics](knowledge-sharing.md), each with what it holds and
its labels; the ones you check go to the spec, design and implementation steps (`context=` on
those steps), and no others do (#2562). It is empty by default: a flow's stage plans take no
topics, not even through `context=all`, so a folder that isn't a [work
repository](work-repositories.md) never takes Microsoft 365 content, such as the stand-in's
topics, unless you pick such a topic on purpose. A topic imported from Microsoft 365 goes only
to members whose Microsoft 365 grant covers its labels, so pick it only when the members doing
the work may have it. Picking another folder keeps what you checked.
`proofkin idea new --knowledge TOPIC` picks them on the command line.

## 5. Choices that can't work are flagged as you make them

Each time you change a choice, the dialog asks the agent whether it can work
(`POST /api/ideas/check`), and says why not under its field, in the agent's words:

- a peer that isn't connected (unless its steps wait for it: one you paused, or one of your
  digital workers), or runs no coding tasks;
- a squad that doesn't exist, or has no connected member that runs coding tasks;
- a folder the peer doesn't share with you, or that you may only read;
- a worker or squad that can't have the new repository: it isn't connected, its agent is too
  old, it doesn't let you control it, it isn't signed in to GitHub, or the name is taken;
- a reviewers squad that no longer exists;
- a check you named that the folder or starter doesn't offer, with the folder's checks to
  pick instead, or the access its checks need. A check filled in for you is never warned
  about. These don't stop Start: add them before the implementation runs.

Next and Start run the same check, and stop at the first field that can't work, so Start
never fails for a reason the dialog could have shown. The agent's `POST /api/ideas` refuses
for the same reasons before it makes anything.

## 6. The preview, and editing stage 1's plan

**Next: preview the stages** shows **What Start runs**: the three stages, each stage's plans
(built as Start builds them) and their steps, where each step runs (`@peer:folder`,
`#squad:folder`, or who signs it off) and its checks, and how many model runs each stage
makes (and at most, if checks fail and steps try again). Once recent flows' runs show it, it
also says about how long each stage takes. Building the preview starts nothing: no run, no
repository, no issue.

**The first stage's plan** can be edited there. It is checked like any other plan, and Start
stops on its errors. Start runs it as you left it on the stage's first attempt; doing the
stage again plans it from the playbook, with your note. **Back** returns to the choices and
keeps your edit while they give the same plan; if they give a different one, the plan is
rebuilt and a note says so.

When a step would get Microsoft 365 content that a member doing it may not receive, the check
says so once for each cause, naming the members, not once for each member (*steps 'spec' and
'api' get Microsoft 365 content (labels: …) that office, laptop and lab may not receive: none of
them has a Microsoft 365 grant. …*). **Run without that content** comes first: it unchecks
those topics and previews the stages again. Granting the content to a member (`proofkin peers
allow … --m365`) is your decision, explained as one: the members and the command a grant would
take are folded under **Members and commands**. A member on a personal machine is never offered
a grant, since Microsoft 365 content stays on managed machines whatever its grant ([Microsoft
365 content](work-repositories.md#microsoft-365-content)): run without the content, or give the
work to a member on a managed machine.

## 7. Start, each stage's pull request, and Approve

**Start** checks the choices again, asks you to confirm a new repository, then starts the
flow and opens its page. Then, for each stage:

1. **Its plans run** in the folder, on the peer or the squad's members that share it. Their
   sign-offs come to you in **Approvals**.
2. **Its pull request opens.** Each plan ends with a
   [pull request step](pull-request-steps.md)
   that opens a pull request from the branch holding the stage's work. The stage waits while
   it is open, and goes on once it is merged.
3. **You're asked to approve the stage**, in the flow's page and in Approvals:
   - **Approve** starts the next stage, or finishes the flow after the last one;
   - **Ask for changes** does the stage again at once, with your note;
   - **Reject** stops it until you **Do it again**.

The stages, in order:

1. **Spec and prototype** ([spec.plan](../playbooks/spec.plan)): user stories, acceptance
   criteria, the REST API and a runnable UX prototype.
2. **Architecture and design** ([design.plan](../playbooks/design.plan)): the design package
   with its diagrams, and the review pack.
3. **Readiness and the implementation plan** ([readiness.plan](../playbooks/readiness.plan),
   then [implement-spec.plan](../playbooks/implement-spec.plan) once readiness passes): the
   implementation, reviewed by your reviewers squad and checked by the test and lint checks.

Approving the last stage finishes the flow. The flow's page shows each stage's plans with
their graphs, documents and evidence; **Pause** and **Resume** stop and continue it, and it
carries on where it was after a restart.

## In a terminal

```powershell
proofkin idea new --problem "Shoppers can't find their past orders." --peer '#devboxes' `
  --folder app --reviewers qa --profile boss
proofkin idea new --problem "Shoppers can't find their past orders." --peer builder `
  --new-repo orders --starter node --profile boss   # asks first; --yes skips
proofkin idea list --profile boss
```

The commands talk to the profile's running web UI (`proofkin ui`), which runs the flows and
checks the choices as the dialog does. `--new-repo` works for any worker or squad.

## Next

- [From an idea](#from-an-idea-1): every detail, and the API.
- [Use Proofkin on your repository in 10 minutes](get-started.md): where it fits.
- [Connect a repository](connect-repository.md): bringing in a repository you have.

## From an idea

**New from an idea** (the **From an idea** panel above Tasks, or `proofkin idea new`) takes
an idea from its problem to an implementation in three stages. Each stage runs built-in
playbooks as plans, and waits for your approval before the next one starts:

1. **Spec and prototype** ([spec.plan](../playbooks/spec.plan)): user stories, acceptance
   criteria, the REST API and a runnable UX prototype.
2. **Architecture and design** ([design.plan](../playbooks/design.plan)): the design package
   with its diagrams, and the review pack.
3. **Readiness and the implementation plan**: [readiness.plan](../playbooks/readiness.plan),
   then [implement-spec.plan](../playbooks/implement-spec.plan) once readiness passes.

[docs/from-an-idea.md](from-an-idea.md) walks through it in order, from the problem to
the last stage's approval.

The dialog opens on the problem's field. Next or Start stopping on a problem moves the focus to
the first field that has one, which says why to a screen reader; errors and warnings start with
**Error:** or **Warning:**. Escape or a click outside it asks before closing it with what you
typed, attached or edited in it.

You write the idea (the problem it solves, its users and its constraints; its first sentence
names the flow), with any [images and attachments](web-ui.md#attachments-in-a-message) of the
problem (kept with the flow,
given to the steps that plan from it, never posted to the tracker), then pick the peer or
squad that does the work and where the work goes. The dialog offers the connected peers that
run coding tasks and the squads (such as `#devboxes`) with one, marking paused and offline
ones and never picking one of them for you; Microsoft 365 workers, which don't run coding
steps, aren't offered. A squad's members that share the folder do its steps:

- **A folder the peer shares.** The flow's plans run there.
- **A new repository.** A GitHub repository is made with your account, as
  [New repository](lifecycle.md#new-repository-starting-an-app) makes it: pick its starter (its checks
  and CI come with it), private or public, and its owner, and confirm them before anything
  is made. It is linked as a folder of the peer, taking pull request steps:
  - On one of your digital workers, with full access for you. Restart the worker (or start
    it); the spec starts once it shares the folder.
  - On a connected worker that isn't one of your digital workers, such as an agent on
    another machine. The worker must let you control it (`proofkin peers control <you> on`
    on its agent) and run a release that links new repositories. Before you confirm, the
    worker is asked whether it could link the repository: it must be signed in to GitHub on
    the repository's host, and have no folder of that name. If it counts you as another
    person's peer, not its owner's own, you must also have proven your GitHub account on
    that host to it, and it checks that your account can read the repository before it
    clones it (see
    [Linked repositories follow GitHub's permissions](security-model.md#linked-repositories-follow-githubs-permissions)).
    Once the repository is made, the worker's own agent clones it with its own GitHub
    account, which must be able to read it. It shares the folder with you at once, at the
    access its allowlist gives you (no more, and read-only if your account can only read
    it), and the spec starts. If the worker can't clone it, the repository stays on GitHub
    and you're told how to link it on the worker's agent.
  - On a squad, such as `#devboxes` (`proofkin idea new --peer '#devboxes' --new-repo
    NAME`, or the squad in the dialog): it is made once and linked on each member that
    can have it, as above, so the squad's steps run there. You're told why each other member
    doesn't get it. The spec starts once one of them shares the folder.

  `proofkin idea new --new-repo` asks the running web UI what it would make, so it works for
  any of these.
  If the starter has no `test` or `lint` check the flow needs (the empty starter has none),
  you're told to add it before the implementation runs.

As soon as you pick a peer or squad, a folder, a new repository's worker, name, starter or
owner, the reviewers or the checks, the dialog asks the agent whether the choice can work,
and says why not next to its field, in the agent's words:

- a peer that isn't connected (unless it is paused by you or one of your digital workers,
  whose steps wait for it), or runs no coding tasks;
- a squad that doesn't exist, or has no connected member that runs coding tasks;
- a folder the peer doesn't share with you, or that you may only read (for a squad: no
  connected member may work in it);
- a worker or squad that can't have the new repository: not connected, its agent too old,
  it doesn't let you control it, it isn't signed in to GitHub, or the name is taken (the
  name is checked once you've typed it);
- a reviewers squad that no longer exists;
- checks you named for the implementation that the folder or starter doesn't offer (naming
  the folder's checks to pick instead), or that need more access than you have there. A
  check filled in for you is never warned about. These don't stop Start: add them before
  the implementation runs.

The dialog picks again the peer or squad, folder and reviewers you picked last time (your
browser keeps them for each profile). When the folder's repository keeps
[plan conventions](plan-conventions.md), its `squad:` does the work unless you picked
one yourself, and its `verify:` checks fill Test and Lint, which offer the folder's own
checks and the built-in ones as you type; with `checks: ci`, the hint says tests are left to
the pull request's CI. Each reviewers squad shows how many members it has and how many are
connected, with their names in its tooltip.

**Start** runs the same check first, and stops at the first field that can't work, saying
why; `POST /api/ideas` (and so `proofkin idea new`) refuses for the same reasons before it
makes anything. `POST /api/ideas/check` takes the dialog's choices and answers `problems`,
the reason for each field (`peer`, `folder`, `repo`, `reviewers`, `checks`), and
`blocking`, the first that stops Start.

Under **Reviewers, checks and knowledge** you pick the squad that reviews the implementation,
one of yours that can (when none can, the dialog says how to make one; `proofkin idea new` without
`--reviewers` takes `qa` if you have it, else `#any`), and name the folder's checks it runs
(defaults `test` and `lint`). The plans are asked to build the idea, and you are the approver
of their approval steps.

**Knowledge.** A flow's stage plans take no knowledge base topics by default: the spec
playbook doesn't give its steps `context=all`, which would pull in every topic of the profile,
the stand-in's Microsoft 365 topics included. The dialog's **Knowledge** field is empty; pick
topics in it (`--knowledge TOPIC` on the command line), each shown with what it holds and its
labels, and the spec, design and implementation steps get only those (`context=a,b`) (#2562).
A flow for a folder that isn't a [work repository](work-repositories.md) never takes
Microsoft 365 content unless you add such a topic on purpose; such a topic goes only to members
whose grant covers its labels.

When a stage's plan still can't run in the preview because a member may not receive some
Microsoft 365 content (it has no grant, its grant doesn't cover the labels, or its machine is
personal), the check says so once for each cause, not once for each member, for example
*steps 'spec' and 'api' get Microsoft 365 content (labels: General) that office, laptop and
lab may not receive: none of them has a Microsoft 365 grant. …*. The plan editor's check does
the same. The members and the grant command each would take are folded under **Members and
commands** (`details` in the check's answer). The first choice is **Run without that
content**: the stage's plans leave the topics that hold it out. A grant
(`proofkin peers allow … --m365 <labels>`) is explained as your own decision, never as the
default fix, and is never suggested for a member on a personal machine, which gets no Microsoft
365 content whatever its grant ([work stays on managed
machines](work-repositories.md#microsoft-365-content)).

**Next** previews what Start runs before anything does: the three stages, each stage's plans
(built as Start builds them) and their steps, where each step runs (`@peer:folder`,
`#squad:folder`, or who signs it off) and its checks, how many model runs each stage makes
(and at most, when steps try again while their checks fail), and, once recent flows' runs
show it, about how long each stage takes (the middle of each playbook's last five passed
runs). Building the preview makes no flow, run, repository or issue. The first stage's plan
can be edited there: it is checked like any other plan (the plan editor's check; with a new
repository, its folder isn't missing yet), the stages show it, and Start runs it as you left
it on the stage's first attempt (doing the stage again plans it from the playbook, with your
note). Start stops on its errors, and `POST /api/ideas` refuses them too. **Back** goes to
the choices, keeping your edit while they give the same plan. `POST /api/ideas/preview`
takes the dialog's choices, with `plan` for an edited first plan, and answers `preview` (its
`stages`, each with `plans`, `model_runs`, `most_model_runs` and `took`) and `check`. Both
take `knowledge`, the topics picked.

**In Git.** When the folder takes pull request steps, each stage's plans end with a pull
request step that lands the stage's work in the folder, so its history is in Git. The stage
waits while its pull request is open, and asks for your approval once it is merged. If the
folder doesn't take them, the work stays on the plans' branches and the approval request
says so.

**Approvals.** When a stage's plans pass, you're asked to approve the stage (in the flow's
page, and in Approvals like any request):

- **Approve** starts the next stage, or finishes the flow after the last one.
- **Ask for changes** does the stage again at once, with your note sent with the idea.
- **Reject** stops the stage until you redo it. A stage whose plan fails or is cancelled
  stops too. **Do it again** (with a note on what to change; empty keeps your last note)
  starts it over.

**The flow's page** (**Open** on a flow) shows the idea and each stage with its status,
attempts and plans. Each plan has **Graph**, and once it has ended, **Documents** (the
[Documents view](specs-and-design.md#the-documents-view) with its diagrams), **Evidence run**, and for the spec
**Open prototype** (the [prototype preview](specs-and-design.md#spec-driven-development)). **Flow graph** draws
the stages' plans and approvals as a graph. **Pause** stops the flow: no plan of it starts
and you aren't asked until you **Resume** it, and its running plan pauses and resumes with
it. The page follows the [UX guidelines](ux-guidelines.md): every control works with
the keyboard, focus stays on the control you used as the page redraws and returns to the
button that opened a dialog, errors show inline in the server's words, buttons say what runs
("Starting…"), and the colors meet WCAG AA in both themes.

**Durable.** A flow is a file in the profile's `ideas` folder, saved at each change. After a
restart it carries on where it was: a running plan resumes with the other plans and isn't
started again, and an open approval is asked again as the same request.

```powershell
proofkin idea new --problem "Shoppers can't find their past orders." --users "Web shoppers" `
  --peer alice --folder app --profile boss          # or --new-repo orders, on any worker or squad
proofkin idea new --problem "Shoppers can't find their past orders." --peer builder `
  --new-repo orders --starter node --public --owner acme --profile boss   # asks first; --yes skips
proofkin idea list --profile boss
proofkin idea show idea-1 --profile boss
proofkin idea pause idea-1 --profile boss           # and: proofkin idea resume idea-1
proofkin idea redo idea-1 --note "Add a search by order number" --profile boss
```

The commands talk to the profile's running web UI (`proofkin ui`), which runs the flows.
