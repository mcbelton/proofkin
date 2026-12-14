# From an idea

**New from an idea** (issues #1047 and #1688) takes an idea from the problem it solves to its
implementation in three stages: the spec and a runnable prototype, the architecture and
design, then readiness and the implementation plan. Each stage runs built-in playbooks as
plans, lands its work through a pull request, and waits for your approval before the next
one starts. Open it with **New from an idea…** on the **From an idea** panel above Tasks, or
run `proofkin idea new`. The README's [From an idea](../README.md#from-an-idea) has every
detail; this page walks through it in order.

## 1. The idea

Write the problem it solves (its first sentence names the flow), and, if you like, its users
and its constraints. [Images](../README.md#attachments-in-a-message) of the problem stay with the
flow and go to the steps that plan from it, never to the tracker.

## 2. Who does the work, and where it goes

**Peer or squad** offers only those that can do the work:

- the connected peers that run coding tasks, and either share a folder you may edit or can
  link a new repository for you;
- the squads, such as `#devboxes`, with at least one such member. A squad's members that
  share the folder do its steps (`#devboxes:app`), and the stage's pull request lands
  through the squad.

Paused and offline peers and squads are marked, and never picked for you, not even when you
picked one last time. Microsoft 365 workers, such as `m365-reader` and `ux-m365`, don't run
coding steps and aren't offered. When nothing can be picked, the field says why.

**Where the work goes** is one of:

- **A folder the peer shares.** Each stage's work lands there through a pull request when
  the folder takes pull request steps; otherwise it stays on the plans' branches, and the
  approval request says so.
- **A new repository.** See the next part.

## 3. A new repository, on any worker

Pick its name, its starter (its checks and CI come with it), private or public, and its
owner. It is made with your GitHub account, as
[New repository](../README.md#new-repository-starting-an-app) makes it, and linked as a folder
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

## 4. Reviewers

Under **Reviewers and checks**, **Reviewers** is one of your existing squads with a connected
member that can do the work: it reviews the implementation. `qa` is picked first only when
you have it. When none fits, the field says how to make one: **New squad** under
**Settings › Peers and allowlist**, or `proofkin squad create NAME --member PEER`, and Start
refuses until you do. The **Test check** and **Lint check** name the folder's checks the
implementation runs (`test` and `lint` when empty).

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
- checks the folder or starter doesn't offer. These don't stop Start: add them before the
  implementation runs.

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

## 7. Start, each stage's pull request, and Approve

**Start** checks the choices again, asks you to confirm a new repository, then starts the
flow and opens its page. Then, for each stage:

1. **Its plans run** in the folder, on the peer or the squad's members that share it. Their
   sign-offs come to you in **Approvals**.
2. **Its pull request opens.** Each plan ends with a
   [pull request step](../README.md#pull-request-steps-opening-the-pull-request-from-the-plan)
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

- [From an idea](../README.md#from-an-idea): every detail, and the API.
- [Use Proofkin on your repository in 10 minutes](get-started.md): where it fits.
- [Connect a repository](connect-repository.md): bringing in a repository you have.
