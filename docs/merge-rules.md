# The base branch's merge rules

Issue [#2496](https://github.com/mcbelton/proofkin/issues/2496), parts 1 to 3. A repository can set
rules for merging into a branch: rulesets (the repository's and its organization's), or
classic branch protection. Examples are resolved conversations, approving reviews, code
owners, required checks, signed commits, a linear history, required deployments and a merge
queue. When one of them isn't met, GitHub reports the pull request's merge state as `BLOCKED`
without saying which. A pull request step reads the rules and names the ones that block it.

## What a step reads, and when

A pull request step reads its base branch's effective rules when it opens its pull request,
and again on each poll while GitHub says the merge is `BLOCKED`, and when an event wakes the
step (below):

- `GET /repos/{owner}/{repo}/rules/branches/{branch}`: the rules of every ruleset that
  applies to the branch, the organization's included;
- `GET /repos/{owner}/{repo}/branches/{branch}/protection`: classic branch protection. A
  branch without protection isn't an error;
- the repository's merge settings: whether it allows merge commits, squash and rebase
  merges, and the method it offers first.

The rules are kept for 5 minutes for each repository and branch, so steps on the same
repository share one reading. When a rule names a required check that GitHub Actions runs,
the step also finds the workflow and job that run it, and the label that starts it when a
workflow runs only on labeled pull requests. `proofkin doctor`, Connect's report of the rules
and the approval policy use the same reading of the rulesets and the protection.

What the step's account can't read is written once to the agent's log, for example classic
protection without admin rights. The step then names only what it could read. If GitHub
doesn't answer a part it read before, the last reading stays (for up to an hour), and the step
reads the rules again on its next look.

**Events wake it.** When the agent's [GitHub event subscription](github-events.md) for the
repository is up, a `repository_ruleset`, `branch_protection_rule` or `merge_group` event
wakes the steps whose base branch is in that repository: they read its rules, and its merge
queue's groups, again at once, and the kept reading of 5 minutes doesn't hold that back. The
event's content is never kept. A change to a rule no event comes for is found at the next
look, every 5 to 10 minutes while the subscription is up and every 60 s while it isn't. A
repository on GHE.com or Azure Repos has no subscription.

## What the step names

The step's progress, its card's **Merge rules** line and **Settings › Merging** › *Waiting
for the base branch's rules* name what isn't met yet, instead of "GitHub's required reviews or
checks":

| Rule | Named as |
| --- | --- |
| Conversations must be resolved | "3 unresolved conversations", with a link to each (up to 10) |
| A conversation the step declined | "alice to resolve 2 conversations", with links |
| Approving reviews | "1 of 1 approving reviews still needed" |
| Code owners must approve | "code owners (@x) must approve src/" |
| Approval of the last push | "a review of the new push from @alice" |
| A required check | "required check `test` is still running", "… failed", or "… hasn't started: `.github/workflows/windows.yml` runs it when the pull request has the `windows` label (add it to the folder's `pr_labels:`)" |
| Signed commits | "needs signed commits" |
| Linear history | "needs a linear history (no merge commits)" |
| Required deployments | "needs a successful deployment to `production`" |
| Merge queue | "needs GitHub's merge queue" |

Approvals are worked out as the approval policy says (#1124) and shown on the approvals
line. The step asks for reviews as that policy says, and never approves its own pull request.
The step can't tell whether signed commits, linear history, deployments and the merge queue
are met. So it names them only when GitHub blocks the merge and nothing else explains it.

When the base branch doesn't require conversations resolved, the step only waits for the
review threads whose authors it acts on, as before.

## In the web UI

Issue #2496, part 4. While a pull request step runs, its card shows:

- **Merge rules:** the unmet rules above, GitHub's or Azure Repos', each conversation a link
  to it, named with its host ("README.md:1 on github.com").
- **Approvals:** the approvals and code owners still needed, as before.
- **in GitHub's merge queue**, and since when, once the boss added it to the queue.
- **Merge method:** how the boss merges it when the boss merges it: "merge commit", "squash",
  "rebase" or "GitHub's merge queue" on GitHub, and on Azure Repos "merge (no fast-forward)",
  "squash", "rebase and fast-forward" or "semi-linear merge". When the rules allow none, it
  says so, and that the boss leaves the merge to its owner.

**Settings › Merging** › *Waiting for the base branch's rules* lists your plans' running pull
request steps whose merge waits for unmet rules, approvals or GitHub's merge queue, each with
its pull request, plan and step, the same lines and its merge method. There is no bypass
button: the boss never bypasses the rules, and you can bypass them on GitHub or Azure DevOps
yourself.

**Settings › Merging** also has, for each linked GitHub repository, a switch for the boss
taking over its Dependabot and Renovate pull requests, off by default, with the bot pull
requests it handled under it (the same as `proofkin repo deps`). It keeps that setting with
the repository's merge settings and leaves them as they were. With it on, the boss merges a
bot pull request whose CI passes once its diff passes a review, by the same rules as a plan's
pull request: it never bypasses them, it uses the merge queue when they require one, and it
waits while merges are frozen or main is failing. It leaves them to you when the repository
[keeps merges with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner). See
[Dependency bots' pull requests](pull-request-steps.md#dependency-bots-pull-requests).

## Conversations

A step's review round addresses the review threads of the people it acts on. It replies to
each one and resolves only those it fixed. It never resolves a thread it didn't address,
such as another collaborator's. A thread it declines gets its reply ("Not changed: …") and
stays open for its author to resolve. When the base branch requires conversations resolved,
the merge then waits for them, and the step says "writer to resolve 1 conversation". Authors
are shown without `@`, so the card and progress don't mention anyone.

## How the boss merges

Whether the boss merges a pull request by itself is a question of your settings, not of the
branch's rules: a project or a repository can
[keep merges with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner). The boss asks it
again right before each merge, before it adds a pull request to GitHub's merge queue, and on
each look while the pull request is in that queue.

Issue #2496, part 2. The boss merges a plan's pull request only in ways the base branch's
rules allow:

- **Method.** It merges with the repository's default method when the merge settings and the
  rulesets' allowed merge methods allow it. Otherwise it uses the first they allow of a merge
  commit, a squash and a rebase. It never makes a merge commit when the rules require a linear
  history. When they allow no method, it leaves the merge to its owner and says why.
- **Squash.** A squash commit is titled "<pull request title> (#N)". Its body lists the
  commits' subjects, then every commit's trailers once (`Co-authored-by:`, `AI-Model:`, …), so
  the squash still says who and what made them. Every merge stays pinned to the ready head
  (`--match-head-commit`).
- **Merge queue.** When the rules require GitHub's merge queue, the boss adds the pull request
  to the queue at its ready head instead of merging it. The step's card says "in GitHub's
  merge queue". The boss then looks every 30 seconds until the queue merges it or removes it.
  A merge by the queue is recorded once, like the boss's own merge. A removal is left to the
  owner with GitHub's reason. The boss stops following after 12 hours, and leaves the pull
  request in the queue. A pull request step whose merge is blocked only by the queue doesn't
  wait for a person. On each look the boss asks again who merges it: once a setting keeps the
  merge with its owner, the boss takes the pull request out of the queue and leaves it to them.
  When GitHub doesn't let it, the card says that the queue will still merge it, with why, and
  the boss tries again at its next look. That holds too for one a batch added to the queue, and
  after the boss restarts or the run is resumed, though it no longer follows the pull request
  there, and whether or not its checks block it by then: the boss records the pull request before
  it adds it to the queue, until GitHub says that it left. One the queue merged before that stays
  recorded as the boss's merge.
- **Never bypassing.** The boss never asks GitHub to bypass the rules (no `--admin`). GitHub
  may call a pull request clean for an account that could bypass them. So before it merges,
  the boss checks the rules itself: the approvals they require, their conversations resolved
  and their required checks passed on the head. It waits while any is missing. If they are
  still missing when its checks' wait ends, it leaves the merge to its owner and names them.

## Who merges

([#4620](https://github.com/mcbelton/proofkin/issues/4620).) Every merge the boss would do by
itself respects who the pull request's merge is kept with: the boss's own setting, the
project's, the repository's, the plan's and the step's, the stricter winning
([who merges and signs off](pull-request-steps.md#who-merges-and-signs-off)). That includes
the [merge queue](plans.md#the-merge-queue): a pull request that is kept with you doesn't join
it, and nothing here merges it for you.

**Merge anyway…** stays your own merge, with its confirmation
([Fix main first](fix-main-first.md#in-the-web-ui)): where a project's or a repository's setting
keeps merges with you, the boss still makes that one merge for you once you confirm it, and no
other. It counts for the ready commit its card showed you alone. Any other head, the boss's own
update from the base branch included, another break of main or a setting that starts to keep the
merge with you after your click ends it: the merge is yours again, and while main fails the card
offers **Merge anyway…** again. The boss looks once more right before it merges, and takes a pull
request that is in GitHub's merge queue by then out of it.

## Azure Repos branch policies

Issue #2496, part 3. On Azure Repos, Azure DevOps says only that a blocking branch policy holds
the merge. A pull request step reads its target branch's policies (`az repos policy list`,
kept for 5 minutes like GitHub's rules) and its policies' evaluations
(`az repos pr policy list`, on each poll), and names what each blocking policy that hasn't
passed still needs:

| Policy | Named as |
| --- | --- |
| Check for comment resolution | "1 unresolved conversation", with a link to each, as GitHub's rule; "comments to be resolved" when the step can't list them |
| Minimum number of reviewers | "1 of 2 approving reviews still needed" (the author's vote counts only when the policy lets it), else the reviewers who rejected it or wait for the author |
| Automatically included (required) reviewers | "required reviewer `Ada` to approve" |
| Build validation | "build validation `CI` is still running", "… failed", or "… hasn't started: …" |
| Check for linked work items | "a work item linked to the pull request" |
| Status check | "status check `ci/lint` to succeed" |
| Any other | "branch policy `X` to pass" |

Optional, disabled and deleted policies hold nothing. A policy that rejected the pull request,
and one a person must act on, waits for a person; a build that runs waits for Azure DevOps.
The boss completes the pull request with the first merge type the branch's **Limit merge
types** policy allows of a merge (no fast-forward), a squash, a rebase and a semi-linear merge.
A squash keeps every commit's trailers once, as on GitHub; Azure DevOps cuts a long commit
message in its list, so the boss reads such a commit's message whole. When the policy allows
none, the boss leaves the merge to its owner and says why. It never bypasses a policy
(`bypassPolicy`), and still checks every policy passed and no review thread is open before it
completes the pull request.

## Not yet

- **Merge anyway (bypass rules)** for the owner. The boss never bypasses rules, even when its
  account could.
- A pull request adopted after a restart whose repository requires the merge queue is left to
  its owner.

Tests: `lib::pulls::merge_rules::*`,
`pull_reviews::required_conversations_are_named_with_links_and_the_round_resolves_only_its_fixed_one`,
`pull_reviews::a_declined_thread_leaves_the_merge_waiting_for_its_author_to_resolve_it`,
`pull_reviews::a_squash_only_repository_merges_with_squash_and_keeps_the_trailers`,
`pull_reviews::a_merge_queue_ruleset_queues_the_pull_request_then_records_its_merge_once`,
`pull_reviews::a_boss_that_could_bypass_the_rules_still_waits_for_them`,
`lib::azure_repos::azures_comment_requirements_policy_keeps_the_pull_request_waiting_and_is_named`,
`lib::azure_repos::an_azure_pull_request_completes_with_the_merge_type_its_branch_policy_allows`,
`azure_repos::on_azure_repos_the_comment_requirements_policy_keeps_the_pull_request_waiting_and_is_named`,
`lib::pulls::merge_rules::the_card_names_the_merge_method_the_queue_or_the_azure_merge_type_the_rules_leave`,
`ui::the_step_card_names_the_unmet_merge_rules_and_the_merge_method`,
`ui::the_merging_card_lists_the_steps_waiting_for_the_base_branchs_rules_and_the_merge_method`.
