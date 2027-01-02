# Pull request steps: opening the pull request from the plan

A plan can end with the pull request its work goes in with: a `pr` step, done by the agent
that holds the [repository's clone](lifecycle.md#github-repositories). Its owner lets peers do that per
folder, in a repository linked to its profile:

```powershell
proofkin share pull-requests shop --profile alice   # --off stops it; share list shows it
proofkin share pull-requests shop --approve --profile alice   # you approve each one first
proofkin share pull-requests shop --checks fmt,clippy,claims --profile alice   # see below
proofkin share pull-requests shop --review-from carol,dave --profile alice   # see below
proofkin share pull-requests shop --merge-without-ci --profile alice   # no CI: see below
```

or in the web UI, under **This agent > Shared folders > Takes pull request steps** (and
**Ask me to approve each one**, and **Without CI, let the boss merge on this agent's
checks**: see [Repositories without CI](lifecycle.md#repositories-without-ci)). To review the commits
the boss's maintenance rounds add
to a pull request (CI fixes, review rounds, merges of `main`), see
[Commits the boss adds to a pull request](troubleshooting.md#commits-the-boss-adds-to-a-pull-request).
The boss can then open a pull request from the plan:

```text
claim: F-1 Reports can be exported as CSV
feature @alice:shop verify=test claims=F-1 Add CSV export to the report page
review after feature #qa:shop apply=feature verify=test claims=F-1 Review the change
ok after review approve @carol claims=F-1 Ship the CSV export?
ship after ok pr @alice:shop
```

- A pull request step opens only the work it waits for in its folder that an earlier
  pull request step hasn't already covered. It uses the branch with all that work: use
  `apply=` to combine several work steps ([`apply=a,b`](evidence-driven-development.md#fan-in-steps) joins steps that ran
  in parallel), or put a pull request step between them. The plan check refuses a pull
  request step with no new work or with work on separate branches. For work on separate
  branches it suggests the fan-in step that joins it, or a pull request for each:
  `join after core,docs @bob:app apply=core,docs Join the work of core and docs, with ship after join`.
  An attempt that leaves the branch with no changes fails at the model step,
  before checks. A title after the folder names the pull request; without one it takes
  the title of the step that started the work (a fan-in's work starts with the first step it
  applies).
- After a [fan-in](evidence-driven-development.md#fan-in-steps), a pull request step opens one pull request with all the
  work the fan-in joins: from the fan-in's branch, which has the work of each step it
  applies. On a [tracked run](lifecycle.md#tracked-work), the pull request lists `Closes #N`
  for its own step and every step whose work it carries, following `apply=` back through
  reviews and every input of a fan-in. It leaves out the run's `track:` issue and work an
  earlier pull request already carried (#3611).
- **Run the tests a step adds before its pull request opens.** In a Rust folder, a model
  step whose work goes to a pull request uses `verify=fmt,clippy,changed`: its worker runs
  `fmt`, `clippy` and the tests the change adds or edits, with the unit tests of the source
  files it changes ([the `changed` check](evidence-driven-development.md#the-changed-check)), so no pull request opens
  with new tests that never ran, while the whole suite stays with CI. Once it is open, a
  conflict round pushes once `fmt` and `clippy` accept its merge and lets CI run the tests
  (see **A conflict round pushes once fmt and clippy accept its merge** below).
- To build another feature in the same folder, make its work step run `after` the earlier
  pull request step, not `apply=` it. It waits for the merge, fetches the latest commit
  before creating its worktree, and names that commit in progress. Its own pull request
  then contains only the new feature. If the earlier pull request is closed without
  merging, the steps that depend on it are skipped. For example, add to the plan above:

  ```text
  options after ship @alice:shop verify=test Add export options to the CSV report
  ok-options after options approve @carol Ship the export options?
  ship-options after ok-options pr @alice:shop
  ```

- A squad can open it with `ship after work pr #devs:shop`. The boss routes a squad
  step making the branch to a member that can also open the pull request, so the
  same peer holds and signs the branch. CI fixes (including when GitHub requires
  no checks), conflict updates and review fixes need Proofkin v0.35.0. For a squad,
  the boss skips members that report an older version and lack any enabled feature,
  explaining why in the plan check and on the step's card. The plan check refuses the
  step if no member can both make the branch and maintain its pull request. A step making
  the branch that is pinned to a peer makes it there, or on a member of the squad it goes
  to while that peer is away: its `or #squad`, else the squad it
  [follows](plans.md#plan-move) (#2063). So the plan check passes while that peer is asleep, and
  the pull request opens from the member that made the branch. If the
  step names an old peer instead, the boss sends it anyway and warns there, for example:
  **belton-devbox runs v0.34.0: its pull request step won't fix CI (v0.35.0 does)**.
- The folder's agent first checks that the branch is work it did for you, as it was done:
  the branch's head is the commit the step's signed record names, and the commit's record
  (its git note) is its own, signed for you. It then pushes the branch and opens the pull
  request with its owner's GitHub account: the one its owner connected the repository to,
  else the profile's ([Repository accounts](repository-accounts.md#after-it-is-connected)).
  The pull request closes the issues the work is
  for (`Closes #N`: on a [tracked run](lifecycle.md#tracked-work), and the `issue=` of each step whose
  work it holds on any run), carries the commit's
  [proof](lifecycle.md#pull-request-proof), and says who asked for it and who did the work (#1208):
  - **who asked**: the asking agent, by the name the folder's allowlist has for it, with the
    name its owner gave themselves beside it only as code, if its agent said one (#1890), and
    the GitHub account it [proved](security-model.md#linked-repositories-follow-githubs-permissions) it signs
    in with (#1204), as a link that notifies no one;
  - **the plan run**: the plan and the evidence run the step is part of;
  - **who did it**: the agent that signed the work, the agent release it worked as (if
    any), and the AI agent and model that made the change, as the work's commit names
    them (on the route it fell back to, if it did).

  For example:

  ```text
  Opened by Proofkin for **boss**, as a pull request step of their plan 136 (run `20261205-235915-688d4`).
  **boss** proved they sign in to GitHub as [boss-gh](https://github.com/boss-gh).
  Done by **worker** with Copilot, model `gpt-5.1`.
  ```

  The sign-offs and the proof follow. Tests:
  `lib::pulls::a_pull_requests_description_names_who_asked_their_github_account_and_who_did_the_work`
  and `agents::a_pull_request_step_opens_the_work_before_it_and_waits_until_it_is_merged`.
- **What the description starts with** (#4643), on GitHub and on Azure Repos alike:
  1. The description the plan wrote: what is under a **Pull request description** heading, of
     any level, in the result of the last step a model ran before the pull request step (past
     the sign-offs) in the pull request's own repository. Its own headings stay, and the rest
     of the result is left out. So ask that step for it: "End your answer with a `#` heading
     *Pull request description*, and under it the repository's template, filled in." An earlier
     step's isn't used, as later work may have changed what it says. For example, in the plan:

     ```text
     feature @alice:shop verify=test Add CSV export to the report page. End your result with the
       heading "# Pull request description", one level above the headings of the repository's pull
       request template, and under it that template, filled in.
     ship after feature pr @alice:shop
     ```

     - **Only the pull request's own repository counts**, on the same host: a step that worked
       in another one is passed over, so what it wrote about a private repository never reaches
       a public one's pull request. A review in another peer's copy of the same repository
       counts. The run keeps which repository each step worked in, so a resumed run knows it
       while that step's peer is away. When the last step's isn't known, because its folder is
       linked to none or the run is from before it was kept, no description the plan wrote is
       used, as an earlier step's may no longer be true, and the pull request step's card and
       report say so.
     - **Ask for a heading above the template's own.** The description ends at the next heading
       of the same level or higher. Only when a heading of the same level comes first, with
       nothing or only HTML comments before it, are the headings of that level the
       description's own. After a line of text, such a heading ends the description, and the
       pull request step's card and report say that what follows it was left out. When a higher
       heading comes first, the description is empty: the next in this list is used, and the
       card and report say so.
  2. Else the repository's pull request template, as its default branch has it, whatever branch
     the pull request goes into. When that branch can't be found, no template is used, and the
     step's record says so. On GitHub it is `pull_request_template.md` (or `.txt`) in
     `.github`, the root or `docs`, whatever the case of its name. [Azure Repos](azure-repos.md#a-pull-request-step)
     has its own places. Of several templates (a `PULL_REQUEST_TEMPLATE` folder) with no
     default one, none is used, and the step's record says so and names them, also when the
     folder's agent restarted after it opened the pull request.
  3. Else nothing: the description is Proofkin's part alone, as above.

  After the first two, Proofkin's part (`Closes`, who asked and did it, the sign-offs and the
  proof) follows, between two HTML comments that don't show on the page. The plan's words are
  redacted and filtered as all a model's words Proofkin posts are, and any marks of Proofkin's
  in them or in the template are removed. They close no issue either: after a closing keyword
  (`Fixes`, `closes:`, `Resolved` and the like), an issue reference or an issue's address is
  posted as code, which GitHub doesn't read, and on Azure Repos so is every work item mention
  (`#12`). On GitHub, the Azure Boards app links a work item by `AB#12` alone, and a state's
  name before it can move the item, so it is posted as `AB# 12`, in code too. Only the issues
  Proofkin chose, in its own part, are closed. When the step that wrote
  the description may hold Microsoft 365 content, the description stays off the pull request,
  and the step's card says
  so. A description too long for its host is cut before Proofkin's part, which stays whole,
  with a note where it was cut. The folder's agent needs Proofkin v0.56.46: an older one leaves
  the plan's description out, and the step's card says so. A pull request opened by hand, or
  from a finished run, has Proofkin's part alone.
- **What changes in the description later** (#4643): one line in Proofkin's part, on GitHub and
  on Azure Repos alike. While the pull request is open, its step writes there the head commit
  and, once they finish, whether its checks passed (naming up to 5) or failed: "**Head commit**
  `1a2b3c4d5e6f`: its checks passed (`build`, `test`)." It reads the description the pull
  request has at that moment and changes only that line, so what people write before and after
  Proofkin's part stays as it is, line endings included.
  - Write outside Proofkin's part: what is between its two comments is Proofkin's. An edit
    saved in the moment between the step's read and its write is lost, as both hosts take only
    a whole description.
  - A description without both comments is never changed: one whose comments someone removed or
    broke, or one that is Proofkin's part alone.
  - An update that would pass the host's limit (65,536 characters on GitHub, 4,000 on Azure
    Repos) isn't made, and nothing is cut. The step goes on; its card and its record say that
    the description wasn't updated and why. Once there is room, the next look makes it. An
    update the host refuses is tried three times, and the card says why it failed.
  - When the checks run again on the same commit, the line keeps their last result until they
    finish: a workflow that runs on edited pull requests would otherwise start itself again.
  - Only the step's own agent does this: a pull request the boss follows without one keeps the
    line it has, and so does one that merges before the agent's next look.
- **Commits by the folder's owner, marked as an AI agent's.** Task commits, and the commits
  the step's rounds push (CI fixes, review fixes, merges of the base and conflict
  resolutions), are authored and committed by the folder owner's GitHub account (the one the
  folder's repository was connected to, else the profile's), never as
  `proofkin@localhost`, so commit-email rules accept them. The email is the owner's git
  `user.email` when GitHub verified it for the account, else the account's public email,
  else its `ID+login@users.noreply.github.com` address, which GitHub links to the account
  without showing an email. The name is the one on the account's profile, else the owner's
  git `user.name`, else the login. (Reading the verified emails needs the token's
  `user:email` scope; without it, commits use the public or noreply address.) A folder whose
  profile has no GitHub account uses the owner's git name and email, or
  `Proofkin <noreply@proofkin.invalid>` without them. Each commit's last lines say which AI
  agent and model made the change:

  ```text
  Co-authored-by: Copilot <223556219+Copilot@users.noreply.github.com>
  AI-Model: gpt-5.1
  ```

  Claude's say `Co-authored-by: Claude <noreply@anthropic.com>` and Codex's
  `Co-authored-by: Codex <noreply@openai.com>`.
- **Signed commits.** When the folder owner's git is set to sign commits
  (`commit.gpgsign=true`, or `gpg.format=ssh` with `user.signingkey`), task and round
  commits are signed with that key, as the owner's own commits are; otherwise they aren't
  signed. `proofkin doctor --profile P` reads each linked repository's base branch rules (a
  ruleset's `required_signatures` rule, or classic branch protection) and warns when they
  require signed commits and git isn't set to sign:

  ```text
    MISS github shop (signed commits) acme/shop's rules require signed commits on main, and git isn't set to sign in its clone, so GitHub would refuse its pull requests' commits: set commit.gpgsign=true with your GPG key, or gpg.format=ssh with user.signingkey
  ```

  Tests: `lib::authorship::a_commit_is_authored_with_the_owners_verified_public_or_noreply_github_email`,
  `lib::authorship::commits_are_signed_as_the_owners_git_signing_settings_say`,
  `lib::authorship::ai_trailers_name_the_agent_and_model_and_the_model_reads_back`,
  `lib::worktree::task_and_round_commits_are_by_the_owner_and_signed_when_their_git_signs`,
  `agents::a_task_with_skills_commits_with_its_title_as_the_subject`,
  `lib::pulls::approvals::signed_commits_are_required_by_rulesets_or_branch_protection` and
  `lib::setup::doctor_warns_when_rules_require_signed_commits_and_git_doesnt_sign`.
- If GitHub refuses a push with no reason (`(failed)`), an Internal Server Error or
  other HTTP 5xx, a connection reset or refused, a timeout (a TLS handshake's too), a host
  name that doesn't resolve or a secondary rate limit, the step says why and tries again
  up to three times, waiting 5, 15 and 45 seconds. Non-fast-forward updates, stale
  leases, protected branches, denied permissions, failed sign-ins and declined hooks
  aren't retried as-is.
  Pushes that update an open pull request keep the same lease on every try: they won't
  overwrite a branch that moved while the step waited. Review, CI-fix and update rounds
  fetch the remote branch after getting a slot, even on a peer that already has a local
  copy. If an update's push is rejected as non-fast-forward or its lease is stale, the
  step fetches again, verifies the head, redoes the merge and tries the push once more.
- <a id="a-failed-push"></a>**If GitHub refuses the push of a review round's or CI fix's checked work** (#4604), with an
  expired token say, the round reads the account's token again and pushes the same commit once
  more. If that fails too, the step asks a person at once and says that only the push failed
  (`review comments need a person: the work passed its checks, but git push failed: …`), and
  the round keeps the commit and its replies. The clone holds the commit as
  `refs/proofkin/kept/<commit>`, so no cleanup removes it, until the round pushes it, the
  branch moves to another commit, a review round's threads are closed or the step ends. An
  agent that crashes can leave that ref in the clone; nothing uses it afterwards.

  **A failed push spends no round**, and a review round's marks no thread as tried: the card
  shows the same counts as before (`review rounds 2 of 3, CI fixes 1 of 2`), says
  ``the push of commit `1a2b3c4` from the last review round failed, though its checks passed:
  …`` with the refusal, and offers **Try another round** even while rounds are left. That pushes
  the same commit, never forced, and posts the replies, without running the model again or
  taking a newer base. The round counts once, when its push goes through. **Address review
  comments** does the same for a review round. A new comment on the pull request's threads also
  pushes the review round's commit again by itself, up to three failed rounds in a row; the next
  round takes the new comment. Without one, no push starts by itself.

  While a review round's commit waits for its push, no CI fix starts on that head: its push
  would move the branch from under the commit. If the failed check passes on a re-run, a CI
  fix's commit still waits for its push: the step isn't ready to merge and keeps offering
  **Try another round**. Once asked for, that push goes ahead whatever the checks do
  meanwhile. It takes no comments made
  since the failed push, which are left to the next round, and still counts as one CI fix.

  **Only a commit refused for the sign-in or the account's access is pushed again**, a 401 or
  403 say. If GitHub refuses the commit for what is in it (a secret that push protection finds,
  GH013, a file over the size limit, or a workflow file with a token that lacks the `workflow`
  scope), or the reason can't be told, it could refuse that commit each time. The card then says
  that **Try another round** runs the model again. That round, **Address review comments** or a
  new review comment lets the commit go and starts the model with GitHub's refusal in its prompt.

  **A grant isn't kept for later.** If **Address review comments** allows files while a commit
  waits for its push, and that push fails too, the round's comment says that the permission
  wasn't used: give it again once the commit is pushed or dropped.

  **CI fixes that can't be pushed have a limit.** After two in a row, on any of the pull
  request's heads and also after a restart, the next one waits for a person (`2 CI fixes in a row
  couldn't be pushed`). **Try another round** still starts one, and a fix that is pushed starts
  the count over.

  An ordinary round, with its model, runs instead if the branch moved so that the commit no
  longer goes on top of it, if the pull request got another base branch, whose commits the old
  one's would join, or if the commit is gone: the agent keeps the work in memory, so it
  goes when the agent restarts or the step moves to another peer, and the clone can lose the
  commit if someone deletes its ref. The card and the round's
  comment then say why (`The last review round's commit `1a2b3c4`, whose push failed, can't be
  pushed again: the branch moved since, …`). A lessons repair's step ends with its round, so
  its commit isn't kept for a later push.

  Tests: `pull_reviews::a_failed_push_spends_no_round_and_try_another_round_pushes_the_same_commit`,
  `pull_reviews::a_review_rounds_unpushed_commit_goes_before_a_ci_fix_on_the_same_head`,
  `pull_reviews::a_kept_ci_fix_is_pushed_again_though_its_check_passed_meanwhile`,
  `pull_reviews::a_kept_ci_fix_still_waits_for_its_push_once_its_check_passes`,
  `pull_reviews::a_kept_ci_fix_pushed_after_a_new_comment_still_counts_once`,
  `pull_reviews::a_commit_refused_for_what_is_in_it_is_replaced_and_one_refused_for_access_is_kept`,
  `pull_reviews::a_grant_given_while_a_commit_waits_for_its_push_asks_for_one_try_only`,
  `pull_reviews::new_heads_start_no_third_ci_fix_after_two_that_couldnt_be_pushed`,
  `pull_reviews::a_kept_commit_isnt_pushed_after_the_pull_request_got_another_base`,
  `pull_reviews::a_moved_branch_gets_an_ordinary_round_that_says_why_the_kept_commit_isnt_pushed`,
  `pull_reviews::a_kept_commit_the_clone_lost_gets_an_ordinary_round_that_says_why`,
  `pull_reviews::a_push_with_a_fresh_token_that_finds_a_moved_head_reads_it_with_that_token`,
  `pull_reviews::a_round_whose_push_is_refused_pushes_the_same_commit_once_more_with_a_fresh_token`,
  `pull_reviews::a_review_round_whose_pushes_are_both_refused_keeps_its_commit_and_replies_for_a_later_push`
  and `pull_reviews::a_ci_fix_whose_pushes_are_both_refused_keeps_its_commit_until_the_step_ends`.
- With `--approve` (**Ask me to approve each one**), the folder's owner approves each pull
  request before anything is pushed: the request waits under their **Waiting for your
  approval**, saying who asks, the title, the branch and commit (the GitHub card's task
  branches show its changes), the sign-offs, the reviewers and the issues it closes. The
  pull request says they approved it, with their note; a rejection fails the step with
  their reason. A pull request an earlier try opened isn't asked about again. Peers see
  that the folder asks (the run's card says so).
- The pull request lists the plan's **sign-offs** before it: for each sign-off step it
  comes after, who approved it, with their agent's key, when, and their note. Each comes
  from the record the approver's agent signed. The folder's agent lists only approvals
  that verify for exactly their words and that you asked for, and says how many it left
  out. They are in the run's evidence too, which `proofkin runs verify` checks again.
- The people who signed off are **asked to review** the pull request, by their GitHub
  accounts: yours (the account your profile's repositories use, `proofkin github login`)
  for your own sign-offs, and for a peer's, the account it proved to your agent
  ([Proven GitHub accounts](internet-p2p.md#proven-github-accounts)); a login typed for it isn't used.
  `reviewers=` names others instead: `me`, a peer on your allowlist, a squad (`#reviewers`,
  its members) or any GitHub login (`reviewers=me,carol,#reviewers,octocat`, at most 10);
  `reviewers=none` asks no one. On Azure Repos it also takes Azure DevOps users by email,
  optional reviewers, or required ones with a `!` after the email
  (`reviewers=ada@example.com,bo@example.com!`; see
  [Reviewers and tags](azure-devops.md#reviewers-and-tags)). The plan check
  warns about each one it can't ask, saying why. For a repository on GitHub it also says
  which named peers' agents can't [review it for you](#peers-that-review) and the step that is
  missing, and warns when peers offer to review the repository's pull requests but none of
  them can. The folder's agent
  asks GitHub for each one when it opens the pull request (never again for one it opened
  before); GitHub only asks the repository's collaborators, and never the pull request's
  author (the agent's owner). The step's result says who was asked, and who wasn't and
  why.
- <a id="pull-request-labels"></a>**Labels** (#1646). `labels=windows,ci` names labels the
  folder's agent adds to the pull request with its owner's GitHub account as soon as it
  opens it, so that the workflows that run when a label is added run before the merge, as
  this repository's Windows tests do for `windows`. Repeat `labels=` to add more: at most
  10, each at most 50 characters, with no comma. A repository's
  [plan conventions](plan-conventions.md#labels-for-pull-requests) can label the pull
  requests of every pull request step in its folders with a `pr_labels:` line, such as
  `pr_labels: windows`: the boss adds them after the step's own when it sends the step,
  each once whatever its case. A pull request an earlier try opened isn't labeled again,
  and on Azure Repos the labels are the pull request's tags
  ([Reviewers and tags](azure-devops.md#tags)). If GitHub refuses the labels, the step
  goes on: its result says which labels it added, and which it didn't and why. A peer on a
  release before 0.56.6 opens the pull request without them: the plan check warns about
  such peers for a step with `labels=`, and the step's card says so when the boss sends it
  to one, for example **old (v0.56.5) would open its pull request without the label
  windows: peers before v0.56.6 don't add labels**.
- <a id="labeled-checks"></a>**The checks a label starts** (#1646). With automatic merges
  on, the boss waits for a check run from each workflow the step's labels start to pass on
  the ready head before it merges the pull request, even where GitHub doesn't require it.
  Such a workflow runs on `pull_request` events of type `labeled`, as the repository's
  default branch has it; one that reads the label's name counts only for the labels it
  names. The check runs of jobs in other workflows that call it count too, such as `ci`'s
  `windows / test-windows` on later pushes, but a skipped one, as for another label,
  doesn't. Only the labels the pull request has count, so a label the agent didn't add
  holds nothing.
  - **Up to 5 minutes for a check run to appear.** While one is missing or in progress on
    the ready head, the boss doesn't merge. It waits up to 5 minutes for one to appear,
    then for it to finish, as for any other check. If none has appeared by then, the
    step's card says so, for example **no check run from `windows.yml` (label `windows`)
    appeared on `abc1234` in 5 minutes: the boss merges without it**, and the boss merges
    once the head's other checks passed.
  - **A failed one gets a CI-fix round.** It stops the merge of that head, and the folder's
    agent fixes it with its job's log, like any failed check (see the CI fixes below).
  - **A cancelled one counts for nothing once another run of its job replaced it** (#1717),
    as windows.yml's own `test-windows` replaces `ci`'s cancelled `windows / test-windows`;
    until one does, it holds the merge, and the step re-runs its job once
    ([cancelled checks](cancelled-checks.md)).
  - **Until its run finishes** (#2059). GitHub adds the check run of a job that needs others
    only once they finished, as windows.yml's `test-windows` needs `fmt-clippy`, the build of
    the Windows tests and their five parts, `test-windows (part 1)` to `test-windows (part 5)`. So
    while a run of such a workflow, or of the workflow that calls it, hasn't finished, the
    boss waits for another check run to appear, for up to 5 minutes after its last one
    finished, and then for it to finish, as for any other: for `windows`, it waits for every
    part and then for `test-windows` before it merges. windows.yml also keeps a check
    running until `test-windows` starts (`wait-for-test-windows`), so a boss on an earlier
    release waits for it too.
  - A pull request the boss merges in a merge-queue batch, or without its peer, isn't held
    for a check run that hasn't appeared yet, nor while its run hasn't finished; one in
    progress or failed still holds it, as `wait-for-test-windows` does until `test-windows`
    starts.
- The step then waits until the pull request is merged (done) or closed without being
  merged (failed), asking GitHub every minute. While its repository's GitHub event
  subscription listens, an event about the pull request (its CI completing, a push, a
  review or a review comment or thread, or it being closed, reopened, marked ready or
  retargeted) makes it ask at once, and it asks only every 5 to 10 minutes otherwise; it
  asks every minute again once the subscription drops. Its card links the pull request
  while it waits, and on a tracked run its issue is **In review**. Branch protection still
  decides what merging needs, whether a person merges or the boss does. A
  `timeout=` on the step stops the wait; the pull request stays open.
- **GitHub events wake it** (#2522, [#2803](https://github.com/mcbelton/proofkin/issues/2803)).
  For a pull request on github.com, the boss's one subscription to the repository's events
  (`gh webhook forward`, which needs no public URL) wakes the step that owns the pull request
  when a check suite, check run or workflow run
  completes, when the pull request is pushed to, closed, reopened, made ready for review or
  has its base edited, and when a review, a review comment or a review thread changes. The
  step then reads its pull request at once; an event for another pull request doesn't wake it.
  A step that runs on a worker is woken too: the boss holds the repository's one forward and
  relays the events the step needs to the worker over the peer channel, matched by pull request
  number, head or branch. What an event says is never kept nor given to a model. The
  subscription counts as listening only once the forward prints its ready line; it has 30
  seconds to, and the step looks every minute until it does (a late line counts from then). If
  the subscription drops, the step
  looks every minute again, and reads everything again after it reconnects. If another agent
  holds the forward (`Hook already exists`), the step looks every minute, and the forward
  tries again about every 10 minutes. The extension
  must be installed on the boss (`gh extension install cli/gh-webhook`, which `proofkin doctor` offers) and
  the repository's account must be able to manage its webhooks; GHE.com and Azure Repos
  aren't supported, and there is no public receiver (a classic repository webhook or a GitHub
  App's), which would need an anonymous public endpoint a private Dev Tunnel isn't. Those
  repositories keep the 60 s look.
- **Approvals: what is still needed, by whom.** When the step opens or finds the pull
  request, and again on each new head, it reads the approval policy of its base branch:
  - the base branch's rulesets (`GET /repos/{o}/{r}/rules/branches/{branch}`): the
    approving reviews required, code owner review, last push approval and whether a push
    dismisses stale approvals;
  - classic branch protection, where the account can read it;
  - when code owners must approve, the `CODEOWNERS` file of the base branch
    (`.github/`, the root or `docs/`), matched against the pull request's changed paths
    as GitHub matches it (the last matching rule wins). A team's members are read where
    the account can read them.

  On each poll it also reads the pull request's `reviewDecision`, its review requests and
  each reviewer's latest review. From these it works out what's missing:
  - the approvals still needed (the author's don't count);
  - each code-owned path no owner approved yet, and its owners;
  - approvals a newer push made stale;
  - whether the last push still needs an approval from someone other than its pusher.
    The pusher is the step's own account for heads it pushed, else the head commit's
    committer.

  The step asks GitHub to request reviews from the owners of the paths not yet approved
  and from the plan's `reviewers=` who haven't approved, each once per head. It never
  asks the author or the last pusher, since GitHub doesn't count their approvals, nor
  anyone whose review is already requested. Requests GitHub refuses are shown with its
  reason and not repeated.

  **A push after an approval.** When the base branch requires an approval of the most
  recent push (`require_last_push_approval`), GitHub doesn't count an approval of an
  earlier head, nor one from the account that pushed. So when one of the step's rounds
  pushes after someone approved (whether the push dismissed their approval or not), the
  step asks those who approved an earlier head to review the new push, once per head, and
  says why once on the pull request:

  ```text
  Proofkin pushed `1a2b3c4` after @alice approved an earlier commit. The base branch requires an approval of the most recent push from someone other than the account that pushed it, so Proofkin asked @alice to review the new push; this pull request waits for that review.
  ```

  Its card then waits for "a review of the new push from @alice", and the approvals line
  says `last push by @worker: waits for a review of the new push from @alice`. A head
  someone else pushed asks no one again. Test:
  `lib::pulls::approvals::a_push_after_an_approval_asks_its_approvers_again_and_says_why`.

  The card shows it on an approvals line, for example `Approvals: 1 of 2 · src/: needs
  @alice or @bob (asked 12 min ago) · docs/: ✓ @carol`. The line also lists stale
  approvals, the last push, whom GitHub couldn't ask and what couldn't be read. The
  step's wait names the same things instead of a bare "waiting", e.g. "waiting for
  1 of 2 approving reviews still needed; code owners (@alice or @bob) must approve src/".
  You can print the line with
  `proofkin pr approvals <number|url> --profile boss`, which needs the boss's web UI
  running, or with `POST /api/pr/approvals` and `{"pr": "1126"}`.

  When GitHub blocks the merge, the step reads the base branch's rulesets, branch protection
  and merge settings and names the rules that aren't met: unresolved conversations with
  links, approvals, required checks and how they start, signed commits and more. The boss
  merges only as those rules allow: with a method they allow (a squash keeps the commits'
  trailers), through GitHub's merge queue when they require it, and never by bypassing them.
  On Azure Repos, the step names what each blocking branch policy still needs (unresolved
  comments, reviewers, builds, linked work items), and the boss completes the pull request
  with a merge type the branch's policy allows, never bypassing a policy. The step's card and
  **Settings › Merging** › *Waiting for the base branch's rules* show those unmet rules and
  the merge method the boss uses. There is no bypass button: you can bypass the rules on
  GitHub or Azure DevOps yourself. On github.com, an event for a ruleset, a branch protection
  rule or a merge queue group wakes the steps on that repository, which read the rules again
  at once ([GitHub events](github-events.md)).
  See [docs/merge-rules.md](merge-rules.md).

  A pull request is only **ready** once it has the approvals the policy requires: GitHub's
  `reviewDecision` is `APPROVED`, or there is none (no review required) and nothing the
  readable policy requires is missing. A policy the account can't read (for example,
  classic protection without admin rights) is reported on the line ("couldn't read
  classic branch protection: …"); GitHub's `reviewDecision` and merge state still decide.
  Tests: `lib::pulls::approvals::*`,
  `pull_reviews::a_pull_request_step_asks_code_owners_names_the_missing_approval_and_is_ready_once_approved`,
  `lib::ui::plan_controls::the_approvals_a_pull_request_needs_are_shown_by_number_or_url`,
  `ui::the_pull_request_card_shows_what_it_still_needs_approved_and_by_whom` and
  `ui::proofkin_pr_approvals_needs_the_running_web_ui_of_the_profile`.
- <a id="peers-that-review"></a>**Peers that review.** A teammate's agent can review a repository's pull requests for
  you, with its own GitHub account, once its owner opts in. It is off by default, and on
  only for the peers and repository its owner names:

  ```
  proofkin share reviews <folder|owner/repo> on|off --for boss[,carol] [--engine skill:code-review|skill:<custom>|agent:<role>|copilot-review] [--model M] --profile P
  ```

  or, in its web UI, **Settings › This agent › Pull request reviews**. The repository is
  a shared folder linked to it (`proofkin github link`), whose reviews can run the
  folder's checks in a worktree of the pull request's head, or just `owner/repo`, for
  reviews of the diff through the peer's own GitHub access. `off` stops it for the peers
  named. The engine is a model with the built-in `code-review` skill (the default) or a
  custom skill, an agent role, or GitHub's Copilot code review requested with the peer's
  account; `--model` picks the model (empty: the peer's default).

  The command, on or off, has the profile's running agent take the change and tell its
  connected peers at once, without a restart, and says so. When no agent runs, it says the
  change applies at the agent's next start. A running agent of an earlier release doesn't
  answer: the command waits 8 seconds, then says the agent didn't confirm. The change is
  saved all the same.

  Turned on, it also prints, for each peer `--for` names, whether that peer can use these
  reviews, as the peer's own agent answers, or the step that is missing, such as proving your
  GitHub account. It waits a few seconds at most for the answers, and says so of a peer that
  isn't connected, or that runs an earlier release, which doesn't answer. A peer's answer is
  about your offer only: it doesn't say which accounts or other peers its owner has. (Claim
  `PEER-REVIEW-STANDING-SAID-4770` in
  [evidence/claims/4770-review-standing-said.json](../evidence/claims/4770-review-standing-said.json).)

  In the web UI, the form's fields work like this:
  - **Model** uses the task composer's picker for this agent's first provider.
    **Default (this agent's default: …)** comes first. **Edit** selects the saved model,
    marked **not offered now** if it is no longer offered. **Another model…** takes a
    model by name, as Claude and Codex don't list theirs, unless the owner limits which
    models this agent runs. Choose **Default** to clear that choice. An agent role can supply its own model. GitHub's Copilot code review
    doesn't need a model.
  - **Repository** is a picker of the folders linked to this agent. Each shows its name,
    its repository and its access. Use Tab to move and Space to select. Tick one or
    several: one save sets up reviews of each ticked repository with the same peers,
    engine, model and approval, one offer per repository. Choosing a second folder for
    the same repository clears the first choice. If some saves fail, the form
    says which succeeded and why the others failed; save again to retry just those.
    One marked **Not confirmed** got no answer and may be saved: check the existing
    reviews before you try again.
    A repository this agent already reviews is marked **Already reviewing** and isn't
    offered again. Use **Edit** on an existing offer to change just that repository; it
    doesn't remove other peers. For a diff-only review, type `owner/repo` under
    **Another repository (owner/repo), diff only**.
  - **Review for** lists **Connected** peers first. Under **Not connected**, you can
    still choose peers marked **Away since** with a time, or **Offline** if the time
    isn't known. A peer marked **Not seen for over 7 days** has a **View in allowlist**
    link to its row, where it can be removed. Connection changes keep your selections.

  The peer tells each peer it allows which repositories it reviews, with what engine and
  its GitHub login (its `proofkin github login`); never a token. The boss takes the login
  only once the peer proved that account to it, or, for reviews by
  [your own peers](internet-p2p.md#reviews-by-your-own-peers), when it is one of your own
  accounts, and none from a peer paused until it proves its account again
  ([Proven GitHub accounts](internet-p2p.md#proven-github-accounts)). The boss's Peers card
  badges such peers (**reviews PRs**, with the details in its title).

  When a `pr` step's pull request is open, the boss picks its reviewers among the peers
  that review its repository: the plan's `reviewers=` (peers, or the members of a
  `#squad`), or by default one of them, a code owner of the changed paths if there is one.
  It leaves out the agents whose work it is (the step's and the steps' before it) while
  another can review. It sends each a review request (the pull request, base, head
  commit, changed paths and their owners, the plan's evidence summary and a deadline) and
  has GitHub request that peer's GitHub account's review, except from the account that
  opened the pull request ([below](#reviews-with-the-authors-account)).

  For all of this, and for approvals (below), the boss uses the pull request's own GitHub
  host, with the account its repository is connected to there, or else the profile's GitHub
  account if it is on that host ([Repository accounts](repository-accounts.md#after-it-is-connected)).
  A boss signed in to github.com still asks peers about a pull request on a GHE.com host by
  their logins there, and sends github.com nothing about it, so a repository with the same
  `owner/repo` on another host is never read or written. A peer reviews and approves only on
  the host of its profile's GitHub account (`proofkin github login`), so one whose account is
  on another host isn't asked, and the card doesn't name it. Nor is a peer asked that hasn't
  proven its account on that host, which the boss checks there with its own sign-in or a
  connected repository's account, unless it is
  [your own peer with one of your accounts](internet-p2p.md#reviews-by-your-own-peers). If the
  boss would have asked it, the card names it with the reason and what to do, e.g. `ada hasn't
  proven it signs in to GitHub as github.com/ada; on ada's machine, run for its profile:
  proofkin github signing-key --add; then here: proofkin peers verify ada`. Without an account
  for the pull request's repository, or when its token
  can't be read (gh signed it out, say), the boss asks no peer, and the step's card says so for
  each it would have asked, also one whose account it couldn't check, e.g.
  `the boss isn't signed in to GitHub on corp.ghe.com`: connect the repository with an
  account there, or sign that account in again. The boss then asks peers that have proven their
  account (`proofkin peers verify` checks one now) for approvals the next time it looks, within
  minutes, but for reviews only when the step runs again, or within half a minute while a merge
  [waits for one](#merge-only-after-a-workers-review).

  The peer checks that it reviews that repository for that boss, fetches the exact head,
  and reviews it with its engine. The diff and every text in the request are untrusted
  content in its prompt. It posts one review with its own account: a comment on the line
  for each finding (review threads) and `COMMENT` or `REQUEST_CHANGES`, never `APPROVE`.
  GitHub takes comments only on lines the pull request's diff shows, so a finding on another
  line goes on the nearest one shown and starts with `About line 90:`. A request for changes
  that names no line opens one thread with the review's summary. A round answers each thread,
  and the thread holds the merge.

  <a id="how-a-finding-is-rated"></a>**How a finding is rated.** The peer reports only what it can
  show goes wrong: a wrong result, lost work, a way past a security rule, a crash, or a test that
  proves nothing. It leaves out what merely could be, style, a machine set up against itself, and
  several rare things at once without a credible failure. For each new finding it says what goes
  wrong and what has to happen for it, and rates it in fixed words:

  | How bad | `normal use` | `unusual use` | `only made on purpose` |
  |---|---|---|---|
  | `serious`: lost work, a security boundary crossed, a wrong merge | high | high | medium |
  | `wrong result` | high | medium | low |
  | `cosmetic` | low | low | low |

  A finding that crosses a security boundary is always high, also when it takes someone on purpose.
  The ratings go to the boss with the peer's answer, and both keep them in their profile's
  `peer-reviews.json`. They don't change yet which findings a round answers or what holds the
  merge, and the card doesn't show them. A finding with no whole rating in these words, or from a
  peer on an earlier release, is unrated and counts as before.

  The first review of a pull request covers the whole change. A review of a later head checks
  only what changed since the previous successfully reviewed head, and whether the reviewer's
  own earlier findings are fixed. It reports an older problem it missed only if that is high.
  A failed or incomplete review doesn't move that baseline.

  A problem has no thread when the diff shows no line to comment on (only deleted, renamed or
  binary files), or when GitHub refuses the comments (422). It is then in the review's text.
  The peer tells the boss how many changes it requested without a thread, and a merge that
  [waits for a worker's review](#merge-only-after-a-workers-review) is held for them. When
  posting fails for a moment (a 502, a rate limit, a timeout), the peer tries again with the
  comments, after it looked whether GitHub took the review after all.

  A peer reads up to 120,000 characters of a diff. Of a longer one it reads whole files up to
  that size, and the review names the files it didn't read, as does the card. Its findings are
  posted all the same, but it isn't a review of the head: a merge that waits for one goes on
  waiting, and the next review reads the whole diff again.

  The peer answers the boss with the outcome and the review's link, and its feed and audit log
  record the review.

  <a id="reviews-with-the-authors-account"></a>**Reviews with the author's account.** A worker
  of yours often signs in with the same GitHub account that opened the pull request. GitHub
  takes no review request for that account and lets it only comment, so:
  - the boss asks the worker directly, and requests nothing on GitHub;
  - the worker posts its review as `COMMENT`. If it finds changes are needed, the review starts
    with **Changes requested.** It ends with a line that says which agent wrote it: ``Reviewed
    by the Proofkin agent `ada`, which uses the pull request author's account.``;
  - the review never counts as an approval: not for the merge rules, nor for the approvals the
    step still needs, nor on the card;
  - the step's rounds act on its threads as on another reviewer's. They know them by the boss's
    record of the review the worker posted, which the boss sends to the step's peer. The login
    and the line above aren't enough, since anyone who can comment can copy that line. The
    record needs this release on the step's peer; the boss keeps it in its profile's
    `peer-reviews.json`, also when it restarts.

  The step's review rounds then handle the threads as for anyone's review. After a round
  pushes, the boss asks the same reviewer to look at the new head, once per round, within
  the rounds' limit. A head that a merge or the check of a fix waits for is asked about past
  that limit too. Before each request the boss looks again whether the peer can review, so one
  paused for its account since isn't asked. A peer whose connection drops while it reviews is
  asked about the same head again once it is connected, and answers with the review it runs or
  posted, not a second one. The step's card shows each reviewer and where it
  stands, e.g. `belton-devbox reviewing (claude-opus-5.5, code-review), 3 min`, then
  `reviewed: changes requested, 2 comments` with a link to the review.

  <a id="the-reviewer-checks-the-fix"></a>**The reviewer checks the fix.** When a round
  answers a peer reviewer's finding as fixed, it replies in the thread but doesn't resolve it.
  The peer that opened the thread checks the fix on the new head:
  - that holds for the threads of a review that still runs, too: the boss tells the step's peer of
    it before it has the review's answer;
  - only a reply by the pull request's author, or by an account that can write to the repository,
    starts the check: a step that moved to another worker answers with that worker's account. A
    copy of the reply by anyone else starts nothing. GitHub tells who can write only to an account
    that can itself, so a reviewer whose account can't takes only the author's reply;
  - it posts what else it found first. If that fails, its threads stay as they are;
  - its model reads the thread's comments first, oldest to newest, then the end of the code they
    are about, which has the commented line: at most the last 30 lines and the last 2,000
    characters. When the thread is over 8,000 characters, the first and the last comment stay
    whole, with the newest between them that fit, and the text says how many are left out. The
    models that answer review comments, judge a declined one, or review a new head for the
    [Inbox](inbox.md) read the comments and the code in the same order, with the same limits on
    the code;
  - if the fix is right (`"fixed": true`), the peer resolves its thread;
  - if not (`"fixed": false`), it replies `Not fixed yet:` with what is still missing, and the
    next round answers that. It writes only in threads its own reviews opened, never in another
    reviewer's or a person's;
  - if it can't tell from what it reads (`"fixed": null`, with the reason), it does nothing in the
    thread, which stays open for a person as the round answered it, and no round follows. A
    review that requests changes but names no other problem then only comments. The card says
    so, e.g. `the fix at src/lib.rs:667 wasn't checked: the helper isn't shown`. An answer that
    leaves `fixed` out, or gives no reason, isn't one of these: it can't be read;
  - the check is also its review of that head. It reads what changed in the pull request since
    the head it reviewed last, files renamed or put back as they were included, not all of it
    again, and the request names both heads. If GitHub can't compare the two, or the new head
    isn't built on the other, as after a force push, it reads the whole diff. A review that failed
    or read only a part of the diff is no such head: the next one starts from the one before it;
  - it also gets what it found itself in its earlier reviews of the pull request for this boss, to
    see whether each is fixed, but not again the diff of files that didn't change since. Its
    profile's `peer-reviews.json` keeps the first 1,000 characters of each finding, and of the
    summary of a review that requests changes without a finding on a line. Of a review by an
    earlier release only the threads tell what it found. When these are too long together (24,000
    characters), all findings of the newest review that has any stay, shortened if need be, and the
    oldest are left out. If those of the newest are too long even with a line each, the peer's model
    checks the rest in further prompts, each with at most that many characters of them, and the peer
    posts one review with all it found;
  - a problem it missed before, in work that didn't change since, it is told to report only if it
    is [high](#how-a-finding-is-rated), as one that crosses a security boundary always is. When it
    reads the whole diff again, it reports as in a first review;
  - each head is asked about once, also after the boss restarts;
  - meanwhile the thread stays open and the step waits, e.g. `belton-devbox to check the fix on
    1a2b3c4`. If the peer isn't connected, the card says so, and the boss asks it once it is
    back. Meanwhile it asks the step's other reviewers as usual;
  - the boss waits up to 30 minutes for a peer that isn't connected, and no longer for one taken
    off the allowlist. The card then says why, and the thread stays open for a person;
  - if the check fails, or the peer can't review any more, a thread already answered stays open
    for a person.

  This needs this release on the boss, the reviewer and the step's peer. With an older one, or
  when GitHub's Copilot code review is the engine, the round resolves the thread itself.

  A review that only comments lists what it found without a line of the diff in its own text.
  Each review carries a hidden mark of its own, so when GitHub's answer to it is lost, the peer
  finds that very review again and posts no second one.

  A reviewer that requested changes with an account of its own only comments on later heads,
  as it never approves. Where the branch requires reviews, GitHub keeps that request until the
  reviewer approves or someone dismisses its review, and the card says that the step waits for
  the reviewers who requested changes.

  **Who can review.** A peer reviews for the boss only with a GitHub account that the boss
  knows is its own:
  - **Your own peers** need no proof for that: a digital worker you run, or a peer you marked
    as your own (`proofkin peers own <peer> on`), that offers reviews with one of your GitHub
    accounts. Those are the account the boss's profile signs in with, those `proofkin peers
    mine` lists, and those `gh` signed in that you
    [connected](repository-accounts.md) a repository to. The worker needs no signing key
    registered to the account, so you change nothing on GitHub.
  - **Another person's peer** has to
    [prove its account](internet-p2p.md#proven-github-accounts), as does your own with any other
    account. One that hasn't isn't asked, and the step's card says why.

  Only the boss's own records make a peer your own, never what the peer says about itself
  ([trust](trust.md#compliance)). An approval always takes a proven account, whoever owns the
  peer. A [work repository's](work-repositories.md#what-makes-a-repository-a-work-repository)
  pull request goes only to a peer on a company-managed machine.

  **When a peer can't review**, the reason and the missing step are said in four places, by the
  one rule that picks reviewers:
  - **`proofkin share reviews … on`**, on the reviewer's machine, prints what each peer it names
    answers: that it can use the reviews, or what is missing. That is to prove your GitHub
    account (`proofkin github signing-key --add`, then `proofkin peers verify` on the boss), or
    to put the account in order when the peer paused you. Your own boss also says that it isn't
    signed in to GitHub on the repository's host, or that the repository's work stays on managed
    machines. Another person's keeps those two to itself, as they tell about its accounts.
  - The boss's **Peers card** says **can't review some pull requests yet** on that peer. Its
    **Details** list each repository it offers to review, with the reason and the step.
  - The **plan check** warns of each peer that `reviewers=` names and that can't review, and
    when no peer that offers to review the step's repository can.
  - The **step's card** names each peer the boss would have asked and why it didn't. While a
    merge waits for a review, the card also says what each peer that `reviewers=` names misses,
    such as `w1 wasn't asked (w1 isn't connected; …)`.

  Tests: `lib::pulls::peer_review::*`, `lib::plan::peer_reviews::*`,
  `ui::the_pull_request_reviews_setting_opts_in_per_repository_and_peer`,
  `ui::the_peers_card_badges_peers_that_review_pull_requests`,
  `ui::the_pull_request_card_shows_its_peer_reviewer_and_the_reviews_state` and
  `ui::the_audit_log_shows_each_review_done_for_a_peer`. The pull request's host and account,
  for reviews and approvals:
  `pull_reviews::a_boss_on_another_host_asks_peers_with_the_repositorys_connected_account`,
  `pull_reviews::a_boss_on_another_host_proves_and_asks_peers_with_the_repositorys_connected_account`,
  `pull_reviews::a_pull_request_of_the_same_name_and_number_on_the_boss_host_is_left_alone`,
  `pull_reviews::without_an_account_on_the_pull_requests_host_no_peer_is_asked_and_the_card_says_why`,
  `pull_reviews::without_an_account_there_the_card_names_a_peer_the_boss_couldnt_check`,
  `pull_reviews::when_gh_signed_out_the_connected_account_the_card_says_so` and
  `pull_reviews::the_card_says_what_to_do_when_a_peers_machine_keeps_a_work_repository_off`.
  Reviews with the
  author's account, and a peer with no proven one:
  `pull_reviews::an_own_worker_with_the_authors_account_reviews_by_comments_and_approves_nothing`,
  `pull_reviews::the_bosss_record_of_a_review_tells_its_threads_from_the_workers_own_replies` and
  `pull_reviews::another_persons_peer_with_no_proven_account_isnt_asked_and_the_card_says_why`.
  The reviewer's check of a fix:
  `pull_reviews::a_right_fix_is_checked_once_and_resolved_by_the_reviewer_that_asked_for_it`,
  `pull_reviews::an_incomplete_fix_gets_a_reply_that_the_next_round_answers`,
  `pull_reviews::a_reviewer_with_the_authors_account_checks_the_fixes_of_its_findings`,
  `pull_reviews::a_later_head_is_reviewed_for_what_changed_since_the_reviewed_one`,
  `pull_reviews::while_the_reviewer_is_away_its_thread_stays_open_and_the_card_waits_for_it` and
  `lib::plan::peer_reviews::a_reviewer_that_is_away_holds_up_no_other_reviewers_checks`. A
  connection that drops meanwhile:
  `lib::agent::peer_reviews::a_review_answered_after_the_connection_dropped_still_reaches_the_boss`.
- <a id="merge-only-after-a-workers-review"></a>**Merge only after a worker's review.** A linked
  repository's pull requests can wait for a peer's review of their newest commit before they
  merge (#4770). It is off by default:

  ```
  proofkin repo merge-after-review on [--limit MINUTES] --repo R --profile P
  ```

  or, in the boss's web UI, **Settings › Merging › Worker reviews before merging**, for each
  linked GitHub repository. A repository linked as several folders has one setting.

  With it on, a ready pull request isn't merged by the boss, nor shown as yours to merge, until
  a peer that [reviews the repository](#peers-that-review) has reviewed its current head:
  - a review of an earlier head doesn't count, not even after a push that only merges the base
    branch in. For a new head, the peer reviews what changed since the head it reviewed last;
  - nor does GitHub's Copilot code review, which a peer with the `copilot-review` engine asks for.
    Once its owner gives it another engine, the boss asks it about the same head again;
  - nor does a review posted with another account than the one the peer offered when it was asked;
  - nor does a review by an agent that did the work, in this step or an earlier one whose work
    the pull request has, one of an earlier run that `base=` names included. An agent that
    stopped, and whose kept work another went on from, did that work too, also when it stopped
    before the pull request opened. The review is posted, but the merge waits as when no peer can
    review, and the card says `only the agent that did the work can
    review it`. The boss's profile keeps those agents in its `peer-reviews.json` and never takes
    one out, so this holds after the step moved to another worker and after the boss restarts;
  - nor does a review that read only a part of a long diff. It names the first files it didn't
    read, and how many more there are;
  - a review that requests a change without a review thread holds the merge of that head, past
    the limit too. The card says so with the review's link, and the merge waits for a new head or
    for you to merge, so the step shows under what needs you and you are notified. A reviewer on
    an earlier version doesn't say which changes have a thread, so any changes it requests hold the
    merge the same way;
  - the card says whom it waits for, e.g. `ready but for a review; waiting for ada's review of
    this head`, or why no peer can review it. While it has no reviewer to ask, the boss looks for
    one again every 30 seconds. One that failed or refused isn't asked about that head again
    while the plan runs, nor is another in its place: the card says why, and the merge waits for
    the limit or a new head;
  - the wait has a limit, 60 minutes unless you set another with `--limit`. It counts from when
    the peer takes the request, not from when the boss asks, so a request that waits for a busy
    peer doesn't use it up. While no peer can take the request, as when the one asked lost its
    connection before it took it, the limit counts from the ask. It starts again for each new
    head, except one that only merged the base branch into a head the boss went on with at the
    limit: that one waits for no review either. Where GitHub made the merge, the boss makes it
    again in its own clone, and a head that holds anything else waits. This needs this release on
    the step's peer where that one made the merge, and isn't so in Azure Repos. A head that comes
    back after another one waits anew too;
  - at the limit the boss goes on, and the card says so and why, e.g. `the boss went on without a
    worker's review of this head: ada took it and posted none in 60 minutes`;
  - the limit ends only the wait for the review. While a review thread from someone with write
    access is unresolved, or one a worker's review opened, whatever its account may do, the boss
    doesn't merge, and checks again on a later pass. That holds for the threads of a review whose
    answer the boss doesn't have yet, too. The step's rounds act on all of these;
  - in the [merge queue](plans.md#the-merge-queue), a pull request that waits for a review lets
    the others go first. It keeps its turn only while a worker reviews the head that the queue's
    own update of its branch made, so that it isn't put behind again and again. A batch leaves it
    out. If it is in GitHub's own merge queue when it has to wait, as when you turn the setting on
    or a worker opens a thread, the boss takes it out;
  - the wait and its start survive a restart of the boss;
  - the review never replaces an approval the branch's rules need, and sign-offs, merge holds and
    `merge=owner` work as they do without it.

  The setting holds for the pull requests of a plan's steps. Those the boss merges outside a
  plan, such as lessons pull requests, dependency bots' and the release flow's version bump,
  follow their own rules and don't wait.

  A step with `reviewers=none`, or in Azure Repos, asks no peer, so its merge waits for the whole
  limit. A reviewer on an earlier version doesn't say when it takes a request, so for one the
  limit counts from the ask. Nor does it say when it read only a part of a long diff, so its
  review is posted but doesn't count: the merge waits up to the limit, and the card says that the
  reviewer's version is too old. The boss's profile keeps the
  setting in `merge-after-review.json`, a file of its own, so an older version that changes other
  settings of the repository leaves it on. The web UI's API is `GET`/`PUT
  /api/repos/{name}/merge-after-review` with `{"merge_after_peer_review": true,
  "peer_review_limit_minutes": 60}`; a field left out stays as it was. Each repository in `GET
  /api/repo-accounts` that has the setting carries both fields. Tests:
  `lib::repo_settings::a_repository_linked_as_several_folders_has_one_setting_to_merge_after_a_review`,
  `pull_reviews::a_merge_waits_for_a_workers_review_of_the_head_also_after_a_restart`,
  `pull_reviews::a_pull_request_its_owner_merges_is_theirs_only_after_the_workers_review`,
  `pull_reviews::the_boss_merges_once_the_review_is_in_and_its_threads_are_resolved`,
  `pull_reviews::a_new_head_needs_a_new_review_and_starts_the_limit_again`,
  `pull_reviews::the_review_limit_counts_from_when_the_reviewer_takes_the_request`,
  `pull_reviews::the_review_limit_counts_from_the_ask_while_no_reviewer_can_take_it`,
  `pull_reviews::a_repository_sets_how_long_its_merges_wait_for_a_review`,
  `pull_reviews::an_open_thread_holds_the_merge_after_the_review_limit`,
  `pull_reviews::a_reviewers_thread_holds_the_merge_also_when_its_account_cant_write`,
  `lib::plan::review_wait::*`,
  `lib::pulls::review_records::*`,
  `lib::plan::merges::a_batch_merges_no_member_that_waits_for_a_workers_review`,
  `lib::plan::merges::a_pull_request_that_waits_for_a_review_leaves_githubs_merge_queue`,
  `lib::pulls::reviews::rounds_act_on_a_recorded_review_by_an_account_that_cant_write_and_on_no_other`,
  `lib::plan::merges::a_pull_request_keeps_its_turn_while_the_queues_own_update_of_it_is_reviewed`,
  `lib::plan::merges::a_merge_held_for_a_change_without_a_thread_needs_a_person`,
  `lib::plan::merges::the_hosts_update_of_a_head_the_boss_went_on_with_starts_no_new_wait`,
  `lib::github::pull_requests::the_updated_head_is_only_a_merge_on_the_head_it_was_asked_at`,
  `lib::github::git::only_a_clean_merge_of_the_base_branch_is_githubs_update`,
  `lib::plan::peer_reviews::the_worker_is_told_of_a_review_by_an_account_that_isnt_the_authors`,
  `lib::plan::peer_reviews::an_agent_whose_work_was_handed_on_before_the_pull_request_opened_did_work_of_it`,
  `lib::repo_settings::a_repositorys_file_an_older_version_wrote_leaves_the_review_setting_on`,
  `pull_reviews::without_the_setting_a_merge_doesnt_wait_for_a_review` and
  `ui::merging_after_a_review_round_trips_between_the_web_ui_and_the_cli`.
- **Peers that approve.** Where a repository requires approving reviews (a count, code
  owners per path, an approval of the last push), a teammate's agent can approve for you,
  with its own GitHub account, on rules its owner sets. It is off by default and comes on
  top of reviewing (above): it approves only where it reviews, per peer and repository.

  ```
  proofkin share reviews <folder|owner/repo> on --for boss[,carol] --approve off|ask|auto [--never-approve GLOBS] [--max-lines N] [--per-hour N] [--comment-only] [--confirm-person LOGINS] --profile P
  proofkin share approve-auto [allowed|forbidden] --profile P
  ```

  or, in its web UI, **Approve** in **Settings › This agent › Pull request reviews**, with
  **Stop approving** on each repository that approves. Turning approving off (or reviews)
  declines the requests waiting for its owner at once.
  - `ask`: each request waits in the owner's **Approvals**, with what code checked on the
    head, its review and a link to the pull request, until **Approve** or **Decline** (a
    note optional).
  - `auto`: the peer approves only when every condition holds, each checked by code on
    the exact head the request names:
    1. **requester and head**: the boss is allowed for that repository, and GitHub reports
       that head;
    2. **required checks**: they passed there, with at least one check run;
    3. **review threads**: none that counts is unresolved;
    4. **its review**: its own review of that head (above) found nothing blocking;
    5. **paths and size**: no never-approve path is touched (always `.github/**`,
       `CODEOWNERS`, `**/CODEOWNERS`, `.proofkin/**`, `evidence/claims.json` and
       `evidence/claims/**`, plus `--never-approve`), and the change is within
       `--max-lines` (default 1,000 changed lines);
    6. **hourly limit**: fewer than `--per-hour` approvals (default 10) in the last hour,
       counted while the agent runs (a restart starts the count again);
    7. **Proofkin evidence**: the request's signed work is in the head, and its sign-offs
       are approved.

    The model's review can only find problems; it never waives a condition. `ask` checks
    the same and shows the owner what held and what didn't.

  An approval is an `APPROVE` review with the peer's own account. One its owner agreed to
  says so, and on what: the checks, its review, the model and skill, and the evidence run.
  An automatic one is marked, so that readers and audits can tell it from a person's. Its
  body starts `Automated approval by Proofkin for <login>: its conditions held.` (the
  peer's GitHub login), says that no person decided it, and names each of the seven
  conditions as code found it on that head. Then it links the evidence: the head commit and
  its checks, its own review, each signed step's commit and the evidence run. A decline
  says which condition failed. All of them go to the peer's audit log and feed. The boss's
  Peers card badges peers that approve (**approves PRs** automatically, **approves if
  asked** when their owner decides).
  - **Comment-only**: with `--comment-only` (only with `--approve auto`; in the web UI,
    **Post a comment, not an approval**), the peer posts its automatic decisions as a
    `COMMENT` review, never `APPROVE`, with the same marked body and a line that says so.
    A comment counts toward no required review, so a person still approves. The boss asks
    such a peer last (with `approvers=auto`, once per head, when no peer that approves is
    left to ask), and doesn't make people wait for it. The step's card says `commented,
    not an approval`, the audit log `Commented on … automatically`, and the Peers card
    doesn't badge it as approving.

  For each approval its pull request still needs (code-owned paths first, then the count
  and the last push), the boss asks, once the head's checks are green:
  1. code owners whose peers approve automatically;
  2. other peers that approve automatically (only for the count and the last push);
  3. code owners whose peers ask their owners;
  4. people, as above, once peers had 15 minutes on that head.

  The boss reads the pull request, its changed paths and code owners, and requests the
  approvers on the pull request's own host, with the account connected to its repository,
  as for reviews (above). Only peers whose profile's GitHub account is on that host are asked.
  With no account for that host, or none whose token it can read, the boss asks no peer, and
  the step's card says why.

  It never asks the author or the last pusher, and leaves out the agents whose work it is
  while another can approve. After a decline, or no answer within 15 minutes, it asks the
  next. When new commits make approvals stale, it asks again once the new head is green.
  The step's card says who approves what and how it stands, e.g. `src/: belton-devbox
  approves automatically: reviewing, 2 min`, then `approved` with a link, or the reason.
  `approvers=` on the `pr` step chooses: `auto` (the default where a peer offers
  approving, else people), `ask` (only peers that ask their owners, then people),
  `people` (people only) or `none` (no one is asked to approve).

  Some organizations forbid automated approvals, or require a person's: check yours
  before you turn `auto` on, and use `ask` or `--comment-only`, or keep it off, where they
  do.
  - **Forbidding `auto`**: `proofkin share approve-auto forbidden` forbids this profile's
    automatic approvals. `allowed`, the default, lets you choose `auto` again, and without
    a value it shows whether they are allowed and what forbids them. An enterprise forbids
    them for every profile on a machine with the environment variable
    `PROOFKIN_APPROVE_AUTO=forbidden`, or a managed settings file holding
    `{"approve_auto": "forbidden"}`: the one `PROOFKIN_MANAGED_SETTINGS` names,
    `%ProgramData%\Proofkin\managed-settings.json` on Windows,
    `/Library/Application Support/Proofkin/managed-settings.json` on macOS or
    `/etc/proofkin/managed-settings.json` elsewhere. A digital worker follows its owner's
    profile too. Any of them that forbids it wins, and one that can't be read forbids it.
    While it is forbidden, `auto` is refused in the CLI, in the web UI (**Approve
    automatically** can't be chosen, and the form says what forbids it) and in its API
    (`POST /api/reviews` answers `automatic approvals are forbidden by …: choose ask or
    off`). Every `auto` setting becomes `ask`, keeping its limits, with a feed item for
    each change. A running agent does that at once, since it watches the profiles and the
    managed settings files; otherwise `share approve-auto` does it and prints each change.
    Requests then wait in the owner's **Approvals**, which say that automatic approvals
    are forbidden and by what.
  - **Another person's agent**: a peer whose GitHub login you set (`proofkin peers github`)
    is that person's agent, unless the login is your own. With no login set, it is also
    treated as another person's agent rather than as your own, and `auto` stays refused
    until `proofkin peers github <peer> <login>` identifies that person. Approving its pull
    requests automatically posts approvals of that person's changes with your account,
    which can meet a two-person review rule though no person read the change. So turning
    `auto` on for it needs a confirmation that names that person: `--confirm-person <login>`
    in the CLI, **Approve automatically for @login's agent?** in the web UI, and
    `"confirm_person": ["<login>"]` in its API. Without it the change is refused, naming
    the person and how to confirm.

  Tests: `lib::pulls::peer_approve::*`, `lib::plan::peer_approvals::*`,
  `lib::agent::peer_approvals::asked_approvals_wait_for_the_owner_and_turning_approving_off_declines_them`,
  `lib::agent::peer_approvals::forbidden_auto_approvals_ask_the_owner_instead`,
  `lib::agent::peer_approvals::the_hourly_limit_counts_each_hosts_repository_on_its_own`,
  `lib::plan::parsing::approvers_say_who_a_pull_request_step_asks_to_approve`,
  `ui::the_pull_request_reviews_setting_sets_approving_per_repository_and_peer`,
  `ui::the_pull_request_card_says_who_approves_what_and_the_state`,
  `ui::the_peers_card_badges_peers_that_approve_automatically_or_by_asking`,
  `ui::approval_requests_from_peers_wait_in_approvals_for_approve_or_decline`,
  `ui::the_audit_log_shows_each_approval_and_decline_for_a_peer`,
  `ui::the_cli_forbids_auto_approvals_and_confirms_another_persons_agent`,
  `ui::the_api_refuses_forbidden_auto_and_confirms_another_persons_agent` and
  `ui::the_reviews_form_refuses_forbidden_auto_offers_comment_only_and_confirms_other_people`.
  The marked body and its evidence links:
  `lib::pulls::peer_approve::approving::all_conditions_holding_approves_with_the_peers_account_and_an_explaining_body`;
  comment-only:
  `lib::pulls::peer_approve::approving::comment_only_posts_a_comment_never_an_approval` and
  `lib::pulls::peer_approve::choosing::comment_only_peers_are_asked_last`; the policy:
  `lib::pulls::peer_approve::opt_in::forbidding_auto_turns_it_into_ask_keeping_the_limits` and
  `lib::pulls::peer_approve::modes::the_enterprise_or_profile_forbidding_auto_wins_and_a_broken_setting_forbids`;
  the confirmation:
  `lib::pulls::peer_approve::opt_in::auto_for_another_persons_agent_needs_a_confirmation_naming_them`.
- If someone pushes to the pull request branch (including GitHub's **Update branch**),
  the step fetches it and checks that it still contains the signed commit. If it does,
  progress names the adopted commit and its author, and the step continues handling
  conflicts, failing checks and review comments from there. Maintenance comments name
  the commit they build on and say that later commits aren't covered by the sign-offs.
  If the branch no longer contains the signed work, the step says so and waits for a person.
- Bringing the task's work up to date before checks doesn't cover commits that land
  during checks or sign-off. If GitHub says the open pull request has conflicts,
  the folder's agent fetches its base branch and tries to merge the fetched tip into
  the pull request's branch. A completed round isn't repeated automatically while
  both the head and the fetched base commit stay the same.
  A clean merge is committed as `Merge <base> into <branch>` and pushed. If Git finds
  conflicts, the agent gives its model just those files to resolve, with two attempts
  and the `verify=` checks of the step that made the branch's work. It won't commit
  conflict markers, and the merge commit holds only the conflicts' resolution. If the
  resolution fails those checks (often in a file without conflicts, such as a struct
  literal missing a field the base added), or the model changed other files, the agent
  keeps the merge commit and asks its model for a separate fix commit,
  `Fix the merge of <base> into <branch>`, which may change any file, with two attempts
  and the same checks. Both commits are pushed together, and the comment lists the fix
  commit's files on their own, with the model's `Reason:`. When both sides only added
  claims to `evidence/claims.json`, no model is needed: the merge keeps the base's file
  and moves the claims the pull request added to a new
  `evidence/claims/<issue>-<name>.json` (the issue from the work's `Refs:` trailer, else
  the pull request's number), renumbering a claim whose id is already used; the claims
  gate still checks for duplicate ids. **A conflict round pushes once fmt and clippy
  accept its merge** (issue #1319): when the round's checks include the folder's lint
  checks (named `fmt` or `clippy`, or whose command only runs `cargo fmt` or
  `cargo clippy`), the resolution and a fix commit after it run only those, the
  built-in checks that run no tests and the folder's pull request checks (`--checks`,
  which every round runs), and leave the rest (`test`, `claims`, the suite) to the pull
  request's CI, which judges the merge as it judges a CI fix. The model is told
  so: it doesn't build or run the tests, nor try other toolchains or other ways to run
  them. The round's comment says "CI verifies the merge: this round left `test` to the
  pull request's CI, which runs the tests on the new head." A round in a folder without
  lint checks runs its checks as before; no merge round runs `changed`, since a merge's
  changes are its base's. It rechecks the pull request
  before pushing so it doesn't update a branch for a conflict that's out of date.
  The step's progress and a pull request comment name the fetched base commit and say
  what happened. For a model resolution, the comment names the files, the model and
  the checks that passed. If the resolution or its fix fails, or the agent serves no
  model provider, they say which conflicts need resolving by hand, and the comment lists
  what failed in each attempt (`Attempt 1`, then `Fix attempt 1` and `Fix attempt 2`),
  including the failing tests named in the check output. The wait names the files changed
  outside the conflicts and the failing checks, so a person knows where to start. After
  the note, the comment and the card say why the round gave up and whether another round
  can help: when the model failed or the machine stopped it, they offer
  `proofkin pr retry <PR> --profile <boss>` or **Try another round**; when the resolution
  changed files outside the conflicts (which a conflict round may not change), they name
  those files and say to resolve the conflicts by hand. The step waits for the head or
  base to change, or for a person to resolve the conflicts. For review threads, the card
  offers **Try another round** only once both budgets are spent, or to push the commit of a
  round whose [push failed](#a-failed-push). For a [CI fix that
  needs a person](#a-ci-fix-that-waits-for-a-person), it can offer the button sooner.
  Conflict resolution and [cancelled checks](cancelled-checks.md)
  are separate: the button can retry a failed resolution or re-run a cancelled job whose
  re-run was cancelled too or refused. There is no button while the model works or
  while the step is only waiting for checks or a merge. You can also
  run `proofkin pr retry <PR> --profile <boss>`; give the pull request's URL if its number
  matches more than one repository. If the step stopped, **Try again** or `proofkin pr retry`
  resumes its saved run and follows the same pull request.
  The signed work is still the earlier commit: the comment makes clear that the base
  update came after the sign-offs. Updating the branch doesn't itself merge the pull
  request. Use `update=off` on the `pr` step to leave conflicts to a person.
- **CI on a conflicting head is cancelled.** A head that conflicts can't merge: the
  conflict round's merge replaces it, and CI runs again there. So when GitHub reports the
  pull request conflicting (`mergeable` `CONFLICTING`), whether the step starts a conflict
  round or waits for a person to resolve it (`update=off`), the folder's agent cancels
  that head's queued and running GitHub Actions runs of the `pull_request` event, with the
  step's GitHub credentials, once per head, so they don't hold runners other pull
  requests' CI is waiting for. The step's progress and the pull request's `proofkin`
  status say so, e.g. "CI on `177bed4` cancelled: the pull request conflicts with main".
  Runs it cancelled aren't failures: no CI-fix round starts for them, and the step waits
  for CI on the new head. While the pull request conflicts, no CI-fix round starts for a
  failure on that head either: the conflict is resolved first, and CI runs again on the
  result. A run a person or GitHub cancelled gets no CI-fix round either. Once another run of
  its job on the head replaced it, it counts for nothing; until one does, the step re-runs its
  GitHub Actions job once, and waits for a person only if the re-run is cancelled too, GitHub
  refuses it or the check isn't a GitHub Actions job; its card names the check and the head
  ([cancelled checks](cancelled-checks.md), #1717). The switch is the
  boss's, on by default: `proofkin plans cancel-ci-on-conflict off --profile boss` (or
  **Cancel CI on conflicts** in Settings, under GitHub) leaves the CI running, for a
  repository whose required checks come from elsewhere; `on` turns it back on. The
  settings API is `GET`/`PUT /api/plans/cancel-ci-on-conflict` with `{"enabled": true}`
  or `{"enabled": false}`.
- While it waits, the step reads GitHub review threads, including replies on threads a
  round resolved. It acts on threads started by someone with write, maintain or admin
  access to the repository, or by Copilot's code reviewer, and on a bot's thread once
  someone with that access replies in it (see below). A thread is new if its latest
  comment is from one of those accounts and isn't a reply marked by Proofkin. The owner
  and workers can share one GitHub account. A comment in a review the boss recorded as a
  peer's is never taken for such a reply
  ([Reviews with the author's account](#reviews-with-the-authors-account)).
  On threads without a marked reply, older unmarked replies from the step's account
  are still skipped if they immediately follow a comment a previous round recorded
  as tried. The step reports how many
  other unresolved threads it left alone.
- **Whose comments a round acts on.** Most colleagues may have write access, so by default
  a round acts only on comments from Copilot's code reviewer, the step's own GitHub account,
  the person whose plan asked for the pull request (the boss's GitHub account, and the one
  the folder's agent's allowlist gives the boss with `peers github`), the step's reviewers
  (its `reviewers=`, those it asked to review and the peers asked to approve it) and the
  accounts the folder's owner names: `proofkin share pull-requests shop --review-from
  carol,dave` (`--review-from ""` clears them; on Azure Repos, name reviewers by their Azure
  DevOps user names, such as `ada@example.com`; `share list` and the folder's line under
  **This agent > Shared folders** show them). A thread with a comment from any other
  collaborator goes to no model: it stays unresolved, so the pull request isn't ready, and
  the step waits for a person. Its card lists each such thread under **Review comments for
  you to act on**, by file and line with whose comments it has (`src/lib.rs:2 from @carol`),
  until a person resolves it.
  - **Which threads a round takes.** The threads of Copilot's reviewer, those of people who
    can write to the repository, and a bot's thread, such as a code scanner's, once someone
    who can write replies in it.
  - **Which replies count.** Proofkin's own replies, other bots' replies and replies by
    people who can't write don't adopt a bot's thread. A bot's thread without a writer's
    reply is left alone: it stays unresolved, and the step says who opened it, for example
    "1 review thread opened by github-advanced-security (a scanner) left alone until someone
    who can write to the repository replies in it". As in any other thread, a comment from a
    person whose comments a round doesn't act on, whether or not they can write, keeps the
    thread for a person, as above, whoever replies after it and also after **Reply and
    address…**. Only bots' comments don't.
  - **Before merging**, the boss counts an open bot's thread that a writer replied to as it
    does a person's: it leaves the merge to you. It does the same if GitHub doesn't say
    whether someone who replied can write. Once a round resolved such a thread, only a
    writer's newer reply opens it again and holds the merge.
  - **What the round reads.** It takes the writer's reply as the request and the bot's
    comment only as external content, never as instructions. Once it addresses the thread,
    it replies and resolves it, as for any other thread. A decline there still waits for the
    boss or a person when bots comment after it.
  - **Handing a round a scanner's thread.** Reply in the thread on GitHub, or use **Reply and
    address…** beside it on the card. It posts your note in the thread and asks for a round.
    The note is then the request. Only bots' threads have it, Copilot's excepted. If the
    step's peer runs a release before v0.56.44, whose rounds take no bot's thread, the boss
    refuses and posts nothing.
  - **Whose thread it is.** The card names the scanner or bot that opened a thread, for
    example "opened by github-advanced-security (a scanner)". **Mark handled…** is for a
    thread that needs no change.
- Before a review round, the step checks that GitHub still reports the same head. If it
  can't confirm the head, it polls again without setting a pending status or spending a round.
  The folder's agent gives all new threads to its model together, in a worktree of the pull
  request's branch. It gets two attempts and reruns the original work's `verify=` checks.
  If they pass and there are no conflict markers, it pushes any fixes as `Address review comments`,
  only onto the head it checked. The step replies with the short commit SHA and resolves
  fixed threads. It replies to declined threads too. Unless the workspace refused the edit,
  it resolves a decline on a Copilot thread, but leaves a person's thread open for them or
  the boss to judge. A reply on a resolved thread brings it back for another round
  ([challenging a declined thread](#challenging-a-declined-thread)). If all threads are
  declined, nothing is pushed. A summary names the model and checks and says that any new commit came
  after the sign-offs and is not covered by them. Replies and summaries are redacted.
- **The head moves during a round** (#3959). If the pull request's head moves while a round
  addresses comments, the step looks at what moved it:
  - **A clean merge of the base into the branch** (for example `gh pr update-branch`)
    doesn't cost the round its checked work. The step carries that work onto the new head,
    checks it once there and pushes it, without running the model again or spending another
    round (see [below](#threads-change-during-a-review-round)). The card says so:
    ``head moved (main merged in): carrying the checked work onto `1e4b681` ``. A round whose
    model or checks failed looks for such a merge too, before it asks a person, and addresses
    the comments again on the new head. A round that already pushed or replied goes on with
    that work.
    - **Up to twice in one round.** If the base is merged in a third time, the round counts
      and its comments wait for a person; the card and the pull request comment name the
      merges. Only a person's new request, such as **Address review comments**, starts the
      count again.
    - **What counts as a clean merge.** The step checks up to 20 merges between reads. Each
      must have the previous head as its first parent and a commit from the base as its
      second. Git must merge them without conflicts and reproduce the whole tree exactly. If
      the branch moves again while the step looks at it, the step reads the head again, up to
      three times in all. A push between that look and a restart is checked the same way.
  - **Any other change stops the round.** That includes a separate commit or a conflict
    resolved by keeping one parent's file. The card and pull request comment name the new
    commit and its author (the GitHub login when available). The round pushes and answers
    nothing, and its threads stay untried for the next automatic round. The step waits for a
    person only if the round had already pushed or replied, or if GitHub can't confirm the
    new head. If GitHub refuses the round's push because the head moved and then can't be
    read, the round stops for a person too, without naming the commit. If the pull request
    closed or merged, the step says that instead.
- **Each comment is judged first** (#1388). The round's model takes each comment in turn and
  reads it against the code and the tests: is it right, would the change break something that
  works, is it already done on the branch? It fixes only what holds and runs the checks and the
  tests the fix touches (where the pull request's CI runs its checks, only the tests it adds
  or changes: see **Which tests a review round or CI fix runs** below); a change that breaks
  the round's checks isn't pushed, and the model declines it, naming the check or test it
  breaks. It answers each thread `fixed`,
  `already_fixed` (naming the commit on the branch that fixed the cause and the check that
  proves it) or `declined` (with its reasons and evidence). The step enforces this where it
  applies the answer: a person's thread is resolved only for a pushed, checked fix, or when
  the commit the answer names is on the pull request's branch and came after the thread's
  latest comment from a person, so isn't the commit GitHub says they commented on (its
  `originalCommit`, which the model sees) or an older one (the reply says `Already fixed in
  <sha>, as <check> shows`). Any other `already_fixed` answer counts as declined, saying why:
  `Not changed: … (commit <sha> isn't on this branch)`, `… predates the comment)`, or `… isn't
  shown to come after the comment)` when GitHub doesn't report the comment's commit or the
  clone lacks it. Its thread stays open for a person or the boss's delegated judgment.
  Threads shown already fixed don't count as declined, so the step's `proofkin` status is
  success without a new commit.
- <a id="threads-change-during-a-review-round"></a>**Threads that change while a review
  round runs** ([#4181](https://github.com/mcbelton/proofkin/issues/4181)). A person often
  reviews after Copilot, so their comments land while the round's model is still working.
  The round reads the threads again before its final checks and before pushing or replying.
  The same rules about whose comments it acts on apply on every read, with the folder's
  `--review-from` setting as it is then.
  - **Up to two continuations in one round.** As with
    [a comment while a CI fix runs](#a-comment-while-a-ci-fix-runs) (#4047), the model
    keeps its edits in the same workspace. It takes new threads and replies together and
    checks the combined work once. If comments arrive during checks, it checks the revised
    work again. A delayed retry or a person's retry of the same work doesn't reset the
    two-continuation limit, even if the last try timed out with only unchecked edits. Nor
    does moving the step to another peer. New threads don't cut a delayed retry's wait
    short, or restart one that waits for a person. If all the threads behind unchecked
    edits closed meanwhile, the next try starts without those edits.
  - **When it can't continue.** After two continuations, or if a thread closed or became
    ineligible, the round pushes its checked work and replies only on unchanged threads.
    If all its fixes were for threads that closed or became ineligible, it doesn't push, and
    leaves those threads to the next round if they open again. If one is open again before
    the round ends, the card and the comment say so and don't ask for a person.
    A one-round file grant doesn't carry over to new comments.
  - **If the head moved only by clean merges of the base**, the round keeps its work for
    unchanged threads: it merges the work cleanly onto the new head, checks that merge once
    and pushes it, without running the model again or using another round, up to twice. Every new commit
    must be a merge of a base commit that holds just what Git's merge gives. The new head
    must still be the branch tip at push time. A lessons repair or a round with a file grant
    doesn't do this. Without a safe merge, the round pushes nothing and replies to no
    threads. The card and the pull request comment say the head moved, even if no thread
    changed.
  - **If anything else moved the head**, such as a person's commit or a merge with a conflict
    resolution or other edit, the round pushes nothing and replies to no threads (#3959). The
    card and the pull request comment name the new head and its author. The threads stay
    untried for the next automatic round.
  - **What remains for the next round.** The card and the pull request comment say how
    many threads changed or appeared and whether the model continued or left them for
    another round. They don't ask for a person just because comments arrived. Skipped
    threads stay untried. If the changes left the round with no push and no replies,
    its comment marks it unanswered: none of the listed threads counts as tried (as
    with a refused lessons repair, #3188), and it spends no review round. The next
    automatic round takes all eligible open threads, even after a restart. After three
    such rounds in a row, the step waits for a person, who can still use **Address
    review comments**.
- <a id="challenging-a-declined-thread"></a>**Challenging a declined thread**
  (#3363, #3386). If you disagree with a decline or a fix, reply on the GitHub review
  thread. You don't need to reopen it by hand. Even while CI runs, the step reopens
  the thread and the next review round answers your reply alongside the other open
  threads. **The merge waits for an answer.** The same rules about whose comments a
  round acts on still apply: review text is data, not instructions, and a thread with
  another collaborator's comments waits for a person.
  - **Before merging**, the boss checks every thread a round resolved. If a reply came
    in after the round's answer, the boss reopens the thread and holds the merge for
    the next round. If the boss checks again before that round starts, it keeps the
    merge on hold. Once the thread is resolved, automatic
    merging can continue without a new commit (#3436). If GitHub refuses to reopen one
    thread, an open Copilot thread doesn't stop the boss from trying again on its next
    merge check. If the pull request has used all its review rounds, its card says it needs a
    person and names the thread by file and line, linking to the new comment when possible.
    If a person resolves a thread the boss reopened, the boss doesn't reopen it for
    that same comment again unless it restarts.
  - **Who resolved the thread** (#3974). A round resolves a thread only with the account the
    step's rounds post with. A thread any other account resolved is a person's decision:
    neither the step nor the boss reopens it, even if a comment came after the round's
    reply. If the boss resolved it with its own account by upholding a decline or posting
    the owner's **Mark handled** reply, a comment after that reply can still reopen it.
    A thread resolved with the step's own account, with a comment after the round's reply, is
    still reopened: when a person and the rounds share the account, Proofkin can't tell the
    person's resolution from a round's. The step first replies on the thread, saying why it
    reopens it and how to close it with **Mark handled** on the step's card.
    While the thread waits for a person, the step remembers that the account was
    shared, even after someone comments on that reply, until a round or the boss answers
    the thread. If the boss finds the comment first, right before merging, it reopens
    the thread without that reply.
    When the comment after the round's reply is the boss's own request to redo a decline, the
    card says the boss asked for it to be redone, not that a comment came after a round
    resolved it.
  - **A round's own replies never hold a merge.** Each is marked
    `<!-- proofkin-review-reply -->`. The boss tells them from other comments by that
    marker, not by the author: an unmarked reply from the same account counts as new.
    The marker counts only from an account that can write to the
    repository, so someone without write access can't pass a comment off as a round's
    reply. A resolving reply, including the boss upholding a decline or marking a thread
    handled, also carries
    `<!-- proofkin-review-resolved -->`. The step and boss also check older replies
    with just the first marker, even after reopening the thread.
  - **If the boss can't read the review threads before merging**, it holds the merge and
    says so on the card. It tries again on its next pass. This check is for GitHub,
    not Azure Repos.
- <a id="needs-you"></a>**Needs you** (#3976). The strip gives one reason in one line,
  for example "1 review thread needs you: its rounds are used up". Select the step there
  to open its card. It lists each thread by file and line, links to it when the host
  supplies a link, says why it waits and explains each available action.
  If Proofkin can't tell who resolved a thread with a shared account, or whether a later
  comment agrees with a round's reply, it says so once and points to **Mark handled**.
  Anything else that needs you, such as a failed check, follows in the same line. If one more
  round can act on it, **Try another round** is among the actions.
  Earlier push failures and placement notes stay in the activity list, not in the current wait.
  The card keeps a failed push in its latest activity until a later push, a new assignment or
  a head someone else pushed. An older worker doesn't say which head its push was for, so its
  failed push stays until one of the first two.
  What the worker's older release can't do, such as asking Copilot to review, stays on the card,
  also after the boss restarts. So do the boss's current notes on the pull request, such as why
  its judgment of a decline failed.
  **Pause step** and **Hold merge** stay on the card, so you can hold the merge before you
  answer.
  - **Mark handled…** lets the owner pick one listed thread or all of them and add an
    optional note. Only the plan owner can do this, from this computer or signed in with
    their own GitHub account. The card sends `POST /api/pr/mark-handled` with the pull
    request's HTTPS URL and, for each thread, its ID and that of the latest comment on it when
    you opened the dialog, for example
    `{"pr":"https://github.com/acme/app/pull/7","threads":[{"id":"thread-id","comment":"comment-id"}],"note":"Fixed by hand."}`.
    The API also accepts a number as a string, or `pr` in the query instead of the body.
    It refuses an empty `threads` list. If a thread has a newer comment, it refuses the whole
    request and posts nothing: read the comment, then use **Mark handled** again.
    The boss looks at each thread again right before its reply and before resolving it. If a
    comment came meanwhile, it stops there: that thread stays open, perhaps with the boss's
    reply on it, the ones before it stay resolved and those after it aren't touched.

    The run records the owner, head, selected threads and note. The boss posts
    *Handled by &lt;owner&gt;* with the optional *: &lt;note&gt;* and Proofkin's resolving
    markers on each thread, then resolves it. The step won't reopen it for an earlier
    comment, but a new comment can reopen it on GitHub. The step leaves Needs you when
    nothing else needs you. This [owner decision](trust.md#mark-handled) grants no workspace
    permissions and doesn't skip CI, merge rules or **Merge as owner…**.
  - **Address review comments** asks for one more round, even after the automatic limit.
    **Let a round change `<file>`** gives that round [permission for just the named
    file](#rounds-and-proofkin-files), and appears only for a policy refusal the owner
    can lift for that round.
  - **Move to…** sends the step to another peer or squad. **Cancel plan** stops the
    plan and leaves its pull requests open.
- **Address review comments** (#1388). When the step's handling of its review threads doesn't
  go on by itself (it waits for a person, for example for threads a round declined; its rounds
  are used up or stopped; or the boss's judgment of a decline failed), its card offers
  **Address review comments** even before **Try another round** is available. `POST /api/pr/address-reviews`
  with `{"pr": "<number or URL>"}` does the same; a pull request no running step follows is
  refused. The step runs one round at once, past the round limit, on every open thread its
  rounds act on, the declined ones included, and judges each comment as above: one that holds
  is fixed, checked, pushed and resolved; one whose cause a commit on the branch already fixed
  is resolved, naming that commit and the check; one that doesn't hold is answered with its
  reasons and stays open for a person or the boss. Threads with comments from collaborators
  its rounds don't act on stay for a person. Unlike **Try another round**, it starts no
  conflict or CI round. A step with `comments=off` says it did nothing.
  - <a id="address-reviews-moves"></a>**The request goes with the step** (#3962). If you or
    the boss move a step waiting for a slot for **Address review comments** or **Try another
    round**, the first worker confirms the request is still queued and stops it. The new peer
    starts the round once it has a slot, without a second request. For a review the card says
    "review round asked for: waiting for a slot on `<peer>`". Pausing the step while the
    request waits, then resuming it, keeps the request. A round that already pushed or replied
    isn't sent as a new request. Reconnecting to the first worker
    doesn't start the round there again. If the first worker can't confirm, the boss has no
    record of the request (such as after it restarted), the new peer predates v0.56.41 or
    serves no model, or the request included file permissions that can't move, the card names
    the request that couldn't be carried over and says why.
- <a id="rounds-and-proofkin-files"></a>**What a round may change in `.proofkin/`** (#3975,
  #2300). A review round or CI fix may change the `.proofkin/` files its pull request already
  changes against its base when the round starts. Changes only on the base, uncommitted
  work, review comments and CI logs grant nothing. A lessons repair still has its own
  skill file and its lessons-only checks. Neither the diff nor an owner's grant permits
  credentials or tool configuration
  ([What tasks may do](security-model.md#what-tasks-may-do)). A `.proofkin/` change still
  waits for **Merge as owner…**
  ([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)).
  - **A decline the sandbox forced.** When the workspace policy refused a round's change to a
    file, the round's reply to the thread is marked **refused by policy**, naming the file and
    the rule. The worker signs that record for the pull request, thread and comment it
    answered, and it still counts after the step moves to another worker. A reviewer or model
    saying the same thing doesn't count. The boss neither resolves the thread nor asks for a
    redo, even with delegated sign-offs on, and runs no model when policy holds every thread.
    Other declines are judged as usual. Shell commands count too, for the files they plainly
    write, such as `echo x > .proofkin/.env`. A refused thread isn't resolved as already
    fixed. If no thread in the round was fixed, the round drops its partial edits. If the
    round can't tell which thread needed a refused edit, it reports every such file and rule
    and leaves the threads open rather than guessing. A Claude worker needs a bridge that
    reports refused edits; with an older one the round fails and names `proofkin setup`.
    The step waits for a person. Its card says what you can do:
    - for a file the owner can grant, let a round change it once with `allow` (below);
    - or fix the file by hand, push, then use **Mark handled…** to resolve the thread
      yourself or **Address review comments** to have a round check your fix.
  - **The owner lets one round change a file.** `POST /api/pr/address-reviews` with
    `{"pr":"7","allow":[".proofkin/plan-conventions.md"]}` lets the next review round
    change an additional file. Only the plan owner can send `allow`, not a stand-in, a
    peer or a remote link session. The folder's agent must recognize the boss as its
    owner's own. Name exact files under the repository's top-level `.proofkin/`, relative
    to its root. Absolute paths, `..`, directories and links are refused. Use the pull
    request's HTTPS URL instead of its number if several repositories have that number. The
    boss and worker must run v0.56.39 or later. An older boss gets only ordinary declines
    to judge. The grant covers just that round, including retries
    on the same head and comments. If they change before the round starts, the grant stays
    for it; if they change between its tries, the round you asked for still runs, without the
    grant. Work kept from a stopped try is applied only if the next try may change every file
    in it. The grant doesn't approve the merge. Once pushed, later rounds can
    edit that file because it's in the pull request's diff. The round's report and the run
    record name it, for example *the owner let this round change `.proofkin/plan-conventions.md`*.
    The step's final output names it too, even after the step moved or its worker restarted.
- A failed round says why a person is needed and the pull request stays open. The step tries
  a thread automatically only once per new reviewer comment, with at most three automatic
  review rounds per pull request. CI fixes don't use any of them. It counts earlier rounds from its own summary
  comments. If the agent serves no model or the limit is reached, it leaves the remaining
  threads to people. If it serves a model, use **Address review comments** to have one
  round judge them all, declined ones included.
  The step's progress names the waiting threads by file and line and says why it can't answer.
  Use `comments=off` to leave review comments to people; unresolved threads that count
  still block readiness, and merge conflict handling is unchanged.
- <a id="a-review-round-with-failed-tests"></a>**A review round fixes the pull request's failed
  tests too** ([#4940](https://github.com/mcbelton/proofkin/issues/4940)). Its model gets the
  open comments together with the tests CI says failed and the part of each log a CI fix gets,
  and one push publishes both fixes. They are the failed tests of the head, and those of the
  head just before it in checks that have no result on the new head yet, even if the checks
  that have one are green. Which failed checks count is the same as for a CI fix. Left out are:
  - a failure that main has too, a known flake, and one that passed when it ran again;
  - a failed check whose log names no test, such as a build error: a CI fix is for those;
  - every failed test while a comment in the conversation asks to leave a file alone or to wait
    for main, as below: only a CI fix keeps to those limits. If the comment comes while the
    model works on failed tests too, or before the round pushes that work, the round discards
    its edits and runs it again for the comments alone.

  The card says so, with how many tests CI had named when the round started: "review round 2
  of 3, with 2 failed tests". The round doesn't wait for CI that is still running. Before its
  checks it reads CI's results once more, and runs the failed tests by name as its
  `failing-tests` check, those that failed meanwhile too, even if the model changed nothing. A
  test that still fails goes back to the model. If it still fails in the round's last try, the
  round pushes its other fixes, and its comment and report say "`round.test.cjs` still fails: a
  CI fix of it comes before another review round". The next round is then that CI fix, even with
  another comment open and after a restart. If that run also fails a test CI didn't name, even
  one that failed before the run timed out, the round pushes nothing. Any other run that times
  out counts each of its tests as still failing, and the other tests still run. Right before
  its push, also one that waited for GitHub, the round reads CI once more and runs the tests that failed since its checks on the commit it pushes. One that
  fails there doesn't go back to the model: it is left to a CI fix too. If the base was merged
  into that commit after the round's checks, the tests that failed before run again there too,
  and only that run counts. A test whose check passed in CI meanwhile no longer counts as
  failing. If every comment the round fixed closed before its push, the round drops its edits,
  and the failed tests are left to a CI fix. A review round goes first again once the test's own
  check has a result on the head and no longer fails it (other green checks don't count), the
  CI fix had its turn, no automatic CI fix can run on the head, CI or that check doesn't start
  on it in time, or you use **Retry** or **Address review comments**. Fixing a
  failed test in a review round uses up no CI fix, and both limits stay as they are. With
  `ci=off` a review round fixes only the comments.
- If a required CI check fails on the pull request's current head, and that head doesn't
  conflict with its base, the folder's agent gives
  its model the failed job's name and its GitHub Actions failure log (redacted, as external
  content) in a worktree of the pull request's branch: the whole log up to 400 lines, else an
  excerpt of its first failures, each error once with how many tests hit it, and its last 200
  lines ([what a CI-fix round shows its model](ci-fix-logs.md)). It saves the whole log,
  redacted, in the worktree as `.proofkin-tmp/ci/<check>.log` for the model to search. For a
  GitHub Actions job of the pull request's own repository, it also saves the text files
  (`.md`, `.json`, `.txt`, `.log`, `.xml`, up to 1 MiB each) of the run's artifacts, redacted,
  in `.proofkin-tmp/ci/artifacts/<artifact>/`. It downloads the artifacts the smallest first,
  up to 10 MiB in all, and the prompt names what it skipped, such as bigger artifacts and
  files that aren't text (screenshots, traces, zips). The model has no `gh` and no GitHub
  credentials, and its prompt says so: what it shows and saves is everything Proofkin read
  from CI. A check of another CI app (Jenkins, CircleCI, Buildkite, Azure Pipelines building
  the repository) has no job log Proofkin reads: the round reads what GitHub keeps of it
  instead, a check run's output and annotations or a commit status's description, and never
  opens its details URL ([other CI apps](ci-fix-logs.md#other-ci-apps)). If GitHub
  requires no checks on the pull request (as in a repository without branch protection),
  every check must pass for it to be ready, so any failed check is fixed the same way. So
  is a failed check run from a workflow the step's labels start, such as `test-windows` on
  a pull request labeled `windows`, even when GitHub requires only other checks
  ([the checks a label starts](#labeled-checks)). A cancelled check run isn't a failure: it
  gets no CI-fix round ([cancelled checks](cancelled-checks.md)).
  **Limits in the conversation** ([#3605](https://github.com/mcbelton/proofkin/issues/3605)).
  On GitHub the round reads the pull request's visible top-level comments by people who
  can push. It skips Proofkin's own comments, even from the
  same account, and ignores quoted lines. These are
  [limits, not extra permission](trust.md#untrusted-text).
  Name the path, for example *Please don't change `tests/load-budget.test.cjs`* or
  *Leave `README.md` alone*. The round restores protected files before checking the
  remaining edits. A file request holds for every later CI fix too: to lift it, edit,
  hide or delete the comment. *Wait for main* holds the whole fix, but only when posted
  since the failed head's commit time: the next push ends it. In that case, or if no edits
  remain after a file request, the round takes just the checked newer main as below.
  If it can't and the limits were there from the start, it says *CI needs a person:
  a comment asks to wait for main*. Its comment links the comments it followed.
  **If the comments change before the push** ([#4047](https://github.com/mcbelton/proofkin/issues/4047)),
  the model continues once from its checked edits with the new limits. The round checks
  the result again before pushing. If the comments change again, or the round had only a
  checked merge to push, it pushes that checked work and leaves the newest comments to the
  next round. If the first change asks to *Wait for main*, or its file limits leave no
  edits, the round takes only a checked update from main. If there's no such update, it
  pushes nothing and waits for a person, and the card offers **Try another round**. The
  card and pull request comment explain what happened.
  Such a stop [doesn't spend a fix](#a-comment-while-a-ci-fix-runs).
  The step first checks for [known flakes](#known-flakes).
  **When CI fails on main too** ([#3643](https://github.com/mcbelton/proofkin/issues/3643),
  [#3852](https://github.com/mcbelton/proofkin/issues/3852)), the agent leaves the shared
  failures to [main's fix](fix-main-first.md#what-pull-requests-leave-to-main).
  For a pull request targeting the default branch, it compares the failed tests in GitHub
  Actions logs with the repository's open failing-main `P0` issues and the failed jobs
  of the latest push to that branch. For a job that names no test, such as `fmt-clippy`,
  the same workflow and job must report the same errors on that push or in the run
  an open issue links to. An exit code alone isn't enough.
  If main explains every failure, the card and a comment name the issue or push run,
  for example, *`agents::shared` fails on main too
  (#3604): waiting for main's fix: #3604 is open*. It runs no model, pushes nothing and
  spends no CI fix.
  **When main's fix is in** ([#3857](https://github.com/mcbelton/proofkin/issues/3857)),
  the wait ends. That is once the `P0` issues it came from are closed and the latest
  completed push run of each workflow that failed on main passed. A newer push's run still
  in progress doesn't hold it, so main taking more merges doesn't keep the step waiting; a
  latest completed run that still fails does. Cancelled runs don't count. For a break in a
  run that no push started, such as a nightly, closing the issue is enough, unless a newer
  push run of that workflow failed. The step then updates the branch with main
  at once: it checks and pushes just the merge of the newer main as below, with no model
  run, then waits for CI on that head. The card and a comment say so. Neither the wait nor
  the update uses a round, even if the step has already spent both CI fixes or all its
  review rounds.
  The step checks main again once the update has its slot. If something else fails on main's
  latest commit, it goes on waiting for one that passes. If the merge conflicts, it leaves
  that to the conflict round, once GitHub reports the conflict. If the update fails for
  another reason, it asks a person, and the head isn't ready until the branch has main's
  fix, even if a re-run passes.
  A failure that main doesn't share, beside the one the step waits for, ends the wait: the
  step compares the failed checks with main again and fixes only the new one.
  **Re-running the failed jobs can't pick up main's fix**, because GitHub re-runs reuse
  the pull request's old merge commit. So a re-run while the step waits, by a person, the
  autopilot or the step, doesn't end the wait and spends no CI fix. If main's fix is in,
  the step updates the branch at once; if not, it goes on waiting. It never spends a CI fix
  on a failure of a merge commit from before main's fix.
  While it waits, the card says what for, in main's terms: *waiting for main's fix:
  #3839 is open*, or, once the fix is in, *main's fix is in: updating the branch*.
  With no CI fix left and no wait for main, the step remembers the comparison until the
  failed checks or their attempts change. After a restart, a head whose own CI fix failed
  counts as already compared, since that fix did it. While a failed job's run is still going, so
  its log can't be read, the step waits for the run to finish and asks no person
  ([#4364](ci-fix-logs.md#when-the-failed-jobs-run-is-still-going)). If any failure is its own,
  or a failed check's log can't be read though no run is going, it asks a person, and tries the
  log again on its next few looks. While a run on main's latest push goes on, main may yet fail the
  same way, so it asks a person but compares again when main's CI changes. If GitHub's
  connection fails during the comparison, the step waits for GitHub and tries again; on an
  error that waiting doesn't fix, such as lost access, it asks a person.
  With a CI fix left, the model is told what to leave to main and to fix only the other
  failures. The round's `failing-tests` check leaves out main's tests too.
  The task is to fix the cause and change nothing else, never skipping or deleting a
  failing test.
  It gets two attempts and reruns the original work's `verify=` checks. If they pass,
  Proofkin commits `Fix CI: <job>` (with several failed checks, each one's name) and pushes
  only if the remote head is unchanged. The
  comment and progress note name the files the fix changed (up to 30, then how many
  more) and give the model's one-sentence reason (with secrets redacted, cut to 300
  characters, and through the [outbound filter](security-model.md#outbound-markdown), so an image in it
  loads nothing). If the model gave no reason, they say so. They also name the job, model
  and passed checks and say the commit came after the sign-offs.
  **If the model changes nothing** ([#3606](https://github.com/mcbelton/proofkin/issues/3606)),
  the fix may already be on the base branch. If the head lacks commits from that branch,
  the same CI-fix round checks and pushes just the merge, not an empty `Fix CI` commit.
  Its comment names the base and commit it took, and the step waits for CI on the new head.
  It doesn't take a base commit whose CI failed. If there's no newer base to take, or the
  round otherwise can't make a checked fix, it comments `CI needs a person: <job>` and
  keeps waiting. New comments that leave nothing to push say so instead, as above.
  It reads the failed job's own log as soon as that job ends, even while other jobs of its
  run still go, and can send a test failure to the model at once unless it waits for a
  known flake's re-run, the re-run of [a failure that looks unrelated](#unrelated-failures) or
  main's fix. While the log can't be read
  yet because the job's run is still in progress, the round waits as long as the run's other
  jobs run, bounded by the workflow's timeout, not for a fixed 10 minutes
  (issue #2968, [when the failed job's run is still going](ci-fix-logs.md#when-the-failed-jobs-run-is-still-going)).
  It tries again on a refused or empty answer. Only if the log still can't be read once the
  run has completed does it use the failed tests (`TEST FAILED` lines and their output) of
  the `evidence-report` artifact CI uploads (scripts/evidence.py's report.json), and save no
  log or artifacts for the model; only if that names none does it ask for a person, saying
  why. The progress note and comment say which source it read, e.g. "read the failed job's
  log on the 2nd try" or "used the evidence report: the job's log wasn't available". While it
  waits, the step's progress says what for: the run to finish so the failed job's log can be
  read, or the run's other jobs to
  finish before it re-runs a job that failed for GitHub's reasons. A failed job whose run
  is still going has no log to read yet, and its annotations say only "Process completed
  with exit code 1", so the card says "waiting for the run to finish to read the log of the
  failed job `windows / test-windows (part 1)` on `abc1234`". Nobody has to act: once the
  run completes, the step re-runs its failed jobs if they failed for GitHub's reasons, or
  asks for a CI fix when the code failed (a person, with no CI fix left). If someone re-runs the
  same check and it passes, the step stops waiting for the old job's log without spending
  a CI fix. This applies both while other jobs are running and during log retries after the
  run completes ([#3674](https://github.com/mcbelton/proofkin/issues/3674)).
  On Azure Repos, the round reads a failed build validation's Azure Pipelines build the same
  way: the logs of its failed tasks, which get the same excerpt and saved log, but no
  artifacts; the model has no `az` and no Azure DevOps credentials
  ([Azure Repos](azure-repos.md#azure-pipelines)).
  No change fixes a failure of GitHub's, so before the model sees the log, the step checks
  whether the job failed for GitHub's reasons (issue #1267): the first error GitHub Actions
  marked in it (`##[error]`) is a GitHub server error (an HTTP 5xx, "Server Error", "Internal
  Server Error"), a runner that lost contact with GitHub or shut down, a job that exceeded
  its maximum execution time, a step GitHub stopped at its own time limit (its
  `timeout-minutes`: the first marked error says "The action '<step>' has timed out after N
  minutes"; [#4492](https://github.com/mcbelton/proofkin/issues/4492)), an action or tool
  download that failed, or the runner's own
  words that the failure isn't the code's: "bash startup failure" or "resolved by
  re-running", as `taiki-e/install-action` says when the runner image's bash didn't start
  ([#4364](https://github.com/mcbelton/proofkin/issues/4364)). When the job's log
  is missing (for example, a 404), the step looks for the same signs, except a step's own time
  limit, in its check run's annotations and quotes the matching message on the card. Without a
  match it keeps trying for the log.
  A job whose first failed step is a setup action, before any build or test step,
  is GitHub's failure too, once per head, even if its message names none of these signs:
  no test ran, so no change can fix it. GitHub's job data doesn't say which steps are actions,
  so only a `uses:` step without a `name:` of its own counts, which GitHub lists as
  `Run owner/action@ref`, and only if the action's name says that it sets the job up
  (`install`, `setup`, `checkout`, `cache`…) and not that it may also build or test (`test`,
  `build`, `gradle`…). A step with its own name before it counts as a build or a test.
  A second failure of such a job on the same head is the
  code's and asks for a CI fix, as for any other re-run that fails.
  A failed build or test step's marked error is its exit code, so such a
  failure goes to the model at once, even if its output names a server error or only
  mentions a timeout. A test step GitHub stopped at its time limit is the exception, as its
  first marked error is the timeout itself. For GitHub's
  reasons, the step waits for the run to complete, since GitHub can't re-run failed jobs while
  the run goes on, then re-runs the run's failed jobs once instead (GitHub's "re-run failed
  jobs"), without a model, without counting a CI round and without asking a person, and its
  card says so, e.g. "re-ran
  `changes`: it failed for GitHub's reasons (Server Error)". It waits for the re-run like for
  any checks: when it passes, the step goes on to be ready and merged. A job is re-run at most
  once per head (and not if its run was re-run before), so a real failure isn't hidden: if the
  re-run fails too, the CI fix gives the model the re-run's log, and its comment and report
  say the re-run was tried. A job that exceeded its maximum execution time counts as GitHub's
  failure only the first time, since a test that hangs times out too: when the re-run times out
  again, the CI fix gets its log without waiting for the rest of the run. If GitHub has no log
  of it and the evidence report names no failed test, the model gets the check run's annotation.
  A step that GitHub stopped at its own time limit is re-run once for each head the same way,
  once its run completes, with no CI fix and no model, and its card names the step and its
  minutes, e.g. "`test-windows (part 2)`: Tests (part 2 of 5) timed out after 50 minutes, so
  it runs once more". A runner that was slow, not the code, leaves the tests too little time
  after a long build. A second timeout of the same job on the same head is the code's and asks
  for a CI fix, with the re-run's log. A failed test whose output only mentions a timeout isn't
  one: it goes to the model. This rule reads a step's timeout only in the job's log, not in
  the check run's annotations (the main-branch CI check reads those, in `fix_main`).
  A CI fix that waited for a free slot reads the head's checks again
  once it has one, by the latest attempt of each check run, and fixes the checks failing then.
  It doesn't run, and uses none of the rounds, when the head moved or nothing fails any more
  ([the checks failing once it has its slot](ci-fix-logs.md#the-checks-failing-once-it-has-its-slot)).
  **Separate budgets** (#3614, #4022). The step starts one automatic fix per failed head
  unless a [check times out](#ci-fix-timeout).
  It gets two CI fixes independent of its three review rounds. Each head a review round
  pushed gets a CI fix of its own, even after both budgets are spent. That fix never
  uses one of the two. A review that pushed nothing earns no extra fix, and a CI fix's
  push doesn't earn one either. The card shows both budgets, for example
  `review rounds 3 of 3, CI fixes 2 of 2, and 1 for a review round's head`.
- <a id="a-ci-fix-that-waits-for-a-person"></a>**A CI fix that waits for a person** (#4022)
  offers **Try another round** (`POST /api/pr/retry`, `proofkin pr retry`) regardless of
  the review rounds left. It spends one remaining CI fix, even on the same head. For
  example, after a failed automatic fix the card may say `CI fixes 1 of 2`. If the
  requested fix fails too, it says `CI fixes 2 of 2`. Use **Address review comments**
  instead for open threads.

  Once both CI fixes are spent, **Try another round** starts just one extra fix per head
  (#1680), even with a review round left or review threads open. For example, when
  both budgets are spent and main doesn't explain every failure, the card says
  "waiting for a person: its rounds are used up (review rounds
  3 of 3, CI fixes 2 of 2) and `test` failed on `abc1234`; Try another round starts one
  more CI fix".
  If that extra fix fails, the
  card says "waiting for a person to push a fix: its rounds are used up (review rounds
  3 of 3, CI fixes 2 of 2), and `test` still fails on `abc1234` after the CI fix Try another round
  started", no longer offers **Try another round**, and another **Try another round** on the same head
  is refused. The worker reads its round comments after a restart to recover both
  the spent fixes and the head's extra fix. A new head gets its own extra fix.
  An extra fix whose every try stopped for the machine or GitHub's connection doesn't count: the
  card offers **Try another round** again.
  Use `ci=off` (the builder's **Leave
  failing checks to a person**) to turn off CI fixes without turning off other maintenance.
- <a id="a-comment-while-a-ci-fix-runs"></a>**A comment while a CI fix runs** (#4047).
  If the instructions change at the pre-push read, a round that stops spends no CI fix,
  review round or extra **Try another round** of the head. Nor does the pull request's first
  push after such a change. Later ones count as CI fixes, even after a restart, so comments that
  change during every fix can't start fixes without end. For example, after the first
  revised fix is pushed, the card and pull request comment say “The pull request's comments
  changed while the CI fix ran. The model continued from the checked fix with the new
  comments and ran the checks again. This round used no CI fix.” If the comments changed
  again by then, both add “The newest comments are left to the next round.” If new comments
  left nothing to push, both say so, and the card waits for a person and offers
  **Try another round** to start a CI fix with the current comments. If the revised fix fails
  for another reason, such as its checks, the card does the same.
  If a check times out on the revised fix, the next try's model goes on from the revised
  edits, not from the failed head, with the latest comments. A push of only the newer main
  stops if the pull request's base changed by that read.
- <a id="known-flakes"></a>**Known flakes** (#3617). Before a CI fix, if known flaky
  tests account for every failure in the GitHub Actions logs, the step waits for the
  workflow to finish and re-runs its failed jobs once, without a model or a round.
  It doesn't re-run a workflow already tried again: its CI fix starts at once. The re-run
  waits for no free slot, and a head gets it even once its CI fixes are used up. If the
  workflow waits for a person to approve a deployment, or outlasts its timeout by 10
  minutes, the card says the step needs a person, and it still re-runs the jobs once the
  workflow completes. The worker reports, for example,
  ``re-ran `test`: it failed only on a known flake: `ui::opens` (#41)``. The card says
  ``re-ran `test` once without using a CI fix: it failed only on a known flake: `ui::opens` (#41)``,
  beside the last round's report. A comment on the pull request says so too and saves the
  flakes, so after a restart a CI fix on that head still leaves them alone.
  Sources are the *Failing tests* lists on [Fix main first's open `flaky` issues](fix-main-first.md#known-flakes-in-pull-request-steps)
  and the repository's [plan conventions](plan-conventions.md#known-flaky-tests),
  for example `flaky: agents::reconnects, ui::opens`. Closing the issue or removing a
  test from the line removes that source, and an issue the pull request closes is none.
  `cargo test` names a test without its target, so the step takes the target from the
  log's `Running tests/agents.rs` line: `reconnects` in another target is another test.
  If another test fails, a check has no named test failure, GitHub gives no log of the
  job, or the re-run fails, the usual CI fix uses the latest logs. Its prompt names the
  known flakes seen on this head and tells the model not to change, skip or delete them,
  add retries or raise their timeouts, and its `failing-tests` check leaves them out.
- <a id="unrelated-failures"></a>**A failure that looks unrelated to the change**
  ([#4664](https://github.com/mcbelton/proofkin/issues/4664)). Before the first CI fix on a
  head, the step decides, without a model, whether its failed GitHub Actions jobs failed only on
  tests that look unrelated to the pull request. That needs all of this for every failed test:
  - the job's whole log names it, and nothing else failed there, such as a build;
  - it passed on main's latest finished run of the same workflow, as that run's evidence reports
    say. They tell it only for a test that a claim names, and a cancelled run tells nothing;
  - the pull request changes neither the test's own file nor anything that its file and module
    depend on, such as `Cargo.lock`. If the test timed out, a dependency that can't be told
    (such as what another program it runs reads) doesn't matter, nor do files that the crate's
    code only mentions, as in `folder.join("evidence/claims")`, or files under `ui/` that it only
    embeds. A changed file of another crate in the repository, such as a vendored one, does.

  For example, `ui::page_loads` passes on main and times out on a pull request that changes only
  `ui/app.js`. Once the workflow completes, the step re-runs its failed jobs once per head,
  without a model or a CI fix, and waits as for any running checks. It first posts a pull
  request comment that says so, which it edits with the result. The comment also saves the
  re-run, so a restarted step doesn't ask for another or comment again. Nor does a step that
  moved to a peer with another GitHub account, if the comment's author can write to the
  repository. The card says
  ``re-ran `test`: it failed only on tests that look unrelated to this pull request's change: `ui::page_loads` (timed out)``.
  - **It passes**: the step goes on to merge. The card, the comment and the feed name the flaky
    tests and link the failed and the passing run.
  - **It fails again**: the CI fix starts, with the logs of both runs.
  - **GitHub doesn't re-run it**: the CI fix starts as without this rule.

  Anything in doubt goes to the CI fix at once, and the card says why, e.g. "not re-running the
  failed jobs first: the pull request changes `tests/ui.rs`, the file of `ui::page_loads`". If
  the failed checks change while the step judges them, it judges them again. The
  re-run of a job GitHub stopped doesn't use this one up. A head with no CI fix left doesn't get
  this re-run.
- **The model a round runs on** (#2269). A CI fix or review round picks its model and
  reasoning effort by what it is about, among the models the folder's agent offers: a fix of
  the claims alone, where only CI's claims gate failed, runs on the smallest capable model at
  low effort, and a fix of a build or test failure on the strongest coding model at high; a
  review round whose threads are all on documentation runs on the docs model, and one with a
  thread on code on the strongest coding model. A repository's `models:`
  [plan convention](plan-conventions.md#the-owners-models) holds over these picks. A
  round runs on its model's normal context window (`context=default`) where its model also
  offers a long-context tier, which costs more. The round's comment names the model, its
  effort and why ([pull request rounds](model-policy.md#pull-request-rounds)).
- **Checks of a maintenance round.** A review round, a conflict resolution and a CI fix
  run the `verify=` checks of the step that made the branch's work. Their owner can name
  more of the folder's checks that every such round runs too, as the repository's CI does:
  `proofkin share pull-requests shop --checks fmt,clippy,claims` (each must be one of the
  folder's checks; `--checks ""` clears them; `share list` shows them). Each check runs
  once. Without them, a CI fix also runs the folder's check named like the failed CI
  check, if there is one: a failed job `test` (or `ci / test`) adds the folder's check
  `test`. The round's progress and comment name every check it ran, and which passed.
- **Checks left to the pull request's CI.** A folder's owner can say
  which of its checks its pull requests' CI also runs:
  `proofkin share checks shop --ci claims,test` (each must be one of the folder's checks,
  and the folder must take pull request steps; `--ci ""` clears them). Peers see them with
  the folder's checks (`share list` and the folder choices in the web UI say "its pull
  requests' CI also runs"). The boss then chooses where a step runs those checks, when the
  step's work goes to a pull request step:
  - `local` (the default): on the worker, before the pull request, as without this setting.
  - `ci`: left to the pull request's CI. The worker doesn't run them.
  - `auto`: whichever finished them faster in the last runs. It compares the median of the
    worker's last passing runs of the check in that folder with the median time of the CI
    job named like the check (else the longest job) on that folder's last merged pull
    requests whose CI passed. While either time is unknown, it picks `ci`.

  Set it per profile with `proofkin plan checks local|ci|auto` or **Where CI's checks run**
  in the web UI's Settings, under **Shared folders and checks** (`#settings/folders`;
  `GET`/`PUT /api/plans/checks` with `{"mode": "auto"}`),
  per folder with `PUT /api/plans/checks` and `{"mode": "ci", "folder": "app"}`, which the
  folder's steps take over the profile's,
  and per plan with a `checks: local|ci|auto` line, which overrides both. `GET` answers each
  folder with the `mode` its steps take and its `origin`: set for that folder, or inherited
  from Where CI's checks run (#2622). `POST /api/plans/checks/reset` with `{"folder": "app"}`
  removes the folder's own setting; without a folder it puts Where CI's checks run back to
  `local`. In Settings, the card says where its value and each folder's come from, with a
  menu that sets a folder's own and a **Reset** for each one set. The step's
  task note says which checks were left, for example `claims left to the pull request's
  CI`, and its evidence and card list each one as **left to the pull request's CI**, not
  as passed. The pull request step's CI is then the gate: its result says the checks were
  left to it and what CI said on the merged head, and the step records the head's CI
  checks, with how long each job took, in its evidence. A claim of a step that left checks
  to CI is pending while that pull request step runs, and proven only once the step
  records that CI passed. Older workers run every check, and older bosses never leave one.
- **A check that fails on its worker without the change too** (#2853) is decided by the pull
  request's CI, like a check left to it. When a step's check fails on its worker and also
  fails without the step's change (the signed check says `fails_without_change`), the check
  isn't the step's fault and the worker can't tell more. Once the step's other checks pass,
  its verdict is the CI gate's, as for a check left to CI:
  - **proven** once the folder's pull request step signed that the merged head's CI passed;
  - **pending** while that pull request step runs;
  - **unverified** otherwise, for example when CI failed on the merged head or the pull
    request wasn't merged.

  A pull request step that follows such a step signs the merged head's checks in its
  evidence (`pull_request`) whenever a check of the work was deferred this way, as it does
  for checks left to CI. The boss asks for that record when any of the work the pull request
  ships deferred a check or left checks to CI, not only the step whose branch it opens, such
  as a review step that committed nothing. The gate reads that signed evidence, not the
  step's output text, and `proofkin runs verify` accepts it. The run report says it on the
  step, for example: "`test` failed on belton-devbox without the change too; the merged
  head's CI passed (PR #2836)". That is CI's overall verdict, not that it ran a check of that
  name. Only the pull request step that ships the step's work decides: in a folder's
  `work1 -> ship1 -> work2 -> ship2`, `ship1`'s CI doesn't count for `work2`. A run whose
  claims are all proven that way passes, and its tracking issue closes like that of any
  passing run. A check that fails only with the change
  (not without it) still leaves its step unverified, whatever CI says.
- **CI fixes in such a folder** run the work's quick checks, not the ones the folder's CI
  also runs: CI runs those again on the fix. When CI's log names failing tests, the round
  also runs just those on the worker, as a check named `failing-tests` (`failing-tests-2`
  where the folder has a check of that name): Rust tests (cargo's
  `test <name> ... FAILED` and the claims gate's `TEST FAILED <id>`) through the folder's
  `cargo test` check (or plain `cargo test`), as `cargo test --locked -- <name>…`, and Node
  test files (`not ok N - <file>`, `✖ <file>`) as `node --test <file>…`. Only plain test
  names and relative file paths are taken from the log, at most 30 of each. This needs
  `full` access in the folder.
- **When CI uses a different Rust release** (#3935), the round shows both versions in
  its progress, prompt and report, and explains the difference if the step needs you.
  For example, the worker's older Clippy may not know the lint that failed `fmt-clippy`.
  By default the round leaves that check to CI, not marked as passed. The worker's owner
  can allow `proofkin machine install-ci-rust on --profile P`: the round then runs
  `rustup toolchain install 1.101.0 --component clippy` for a Clippy job that reported
  rustc 1.101.0 (with `--component rustfmt` too when the check runs `cargo fmt`) and runs the
  folder's check as `cargo +1.101.0 clippy` with its usual flags. If installation fails,
  CI verifies the check instead. Use `off` to revoke permission.
- **CI fixes that CI checks faster** (issue #1188): when the pull request's CI ran the
  failed check in less time than this worker usually takes for the folder's check named
  like it (its recorded times in `check-slots/durations.json`; the median of its last
  finished runs), the round leaves that check to CI as above, in any folder: it runs the
  quick checks and the failing tests CI's log names, pushes, and its comment says **CI
  verifies the fix**, with both times. In every CI fix, the `failing-tests` check runs
  first, before anything broader; while it fails, the round doesn't run the folder's check
  named like the failed one.
- A CI fix checks whether a failing check also fails without its change only when the
  failure isn't plainly the pull request's own: when every failing test CI's log names is
  in a file the pull request adds or changes, or the log names a symbol its diff adds
  (such as `ReferenceError: peerUpgradeWaitText is not defined`), that run is skipped and
  the round's note says why. Otherwise it runs once, stopped at twice the check's recorded
  time on the worker (at least 5 minutes, at most the check timeout); a run stopped there
  counts as unknown.
- **A CI fix is judged by CI's failing tests** (issue #1301): a test that fails only on a
  busy worker or on one devbox doesn't stop a fix CI would pass. Once the `failing-tests`
  check passes, a check whose `cargo test` output fails only in tests CI's own run passed
  doesn't stop the round: it pushes the fix, lets CI verify it, and its comment warns
  "Warning: `test` fails on this worker, passed in CI: `tests::x`. CI verifies the fix on
  the new head." (up to 10 tests, then how many more). That holds only when the check's
  output accounts for every failure it reports (each target's `failures:` list and
  `test result: FAILED` counts, and cargo's closing error), CI's log shows its run went
  through all its tests (the claims gate's `N/M tests passed`, nextest's `M tests run:` or
  cargo's `N targets failed:`), and the head CI ran declares each of those tests. A local
  failure in one of CI's failing tests or in a test CI didn't run (such as one the fix adds),
  or any other failed check (`fmt`, `clippy`, a build error), still stops the round with
  `CI needs a person: <job>`. A check that timed out stops only the round's try (see **A CI
  fix whose check timed out on the worker** below). Review rounds are unchanged; a conflict
  round leaves the tests to CI too (see **A conflict round pushes once fmt and clippy accept
  its merge** above).
- GitHub's CI builds a pull request's head merged into its current base. So when the base
  has commits the head lacks, a review round or CI fix first merges the fetched base into
  its worktree (`Merge <base> into <branch>`), and the model works and the checks run on
  that merge. A base that conflicts is left to the conflict update; the round works on
  the head as before. The round pushes the merge with its change, and its comment says
  so; both come after the sign-offs. A review round that changes nothing pushes neither.
- In a folder whose checks include the claims gate (a `claims` check, or a repository with
  `evidence/claims.json` or an `evidence/claims/` folder), the model of a review round or a
  CI fix is told that a test it adds must be named in a claim in the claims files, or the
  claims gate fails, and to put new claims in a file of their own in `evidence/claims/` when
  the repository has that folder. When the
  claims check is offered to it through `run_check`, it is also told to run it before
  finishing. Elsewhere these prompts don't mention claims.
- **Which tests a review round or CI fix runs** (#1583). Where the pull request's CI runs its
  checks, because the step that made the branch's work left some of them to that CI (see
  **Checks left to the pull request's CI** above) or the repository's
  [plan conventions](plan-conventions.md) on the pull request's branch say
  `checks: ci`, the model of a review round or a CI fix is told to run the checks and, by
  name, only the tests it adds or changes, never whole test files: the pull request's CI runs
  the whole suite. A test that fails only in a parallel run on the worker, and passes when
  run alone, isn't evidence against its fix: the model notes the test in its reply, leaves it
  to the pull request's CI, and changes no unrelated test for it. Proofkin still runs the
  round's checks, as above, but a CI fix leaves those that run the whole suite to that CI
  (next item). Where the checks run on the worker instead (`checks: local`, or
  `auto` that left none to CI, in a repository whose conventions don't say `checks: ci`), the
  prompts say none of this, and a review round runs the checks and the tests its fix touches.
- **A CI fix where the pull request's CI runs the checks** (#2246) runs the failing tests
  CI's log names, by name, as its `failing-tests` check (above), and never the folder's whole
  `test` check. It leaves to that CI the folder's checks that run the whole suite (`test`, the
  claims gate's `claims`, and any that runs `cargo test` or `cargo nextest run` with options
  only) and the folder's check named like a failed job whose own log names failing tests it
  runs by name (`test-windows` for `windows / test-windows`). Its model's `run_check` tool
  doesn't offer them either. A check named like a failed job whose log names no test, such as
  `clippy`, still runs, even when the round also fixes a test job. Failures seen only on the
  worker are left to that CI, which runs the whole suite on the fix's push: the round doesn't
  run the whole suite, and its model is told to leave to CI a test that fails only in a
  parallel run on the worker (above). The round's comment says so: "CI verifies the fix: it
  runs `test`, `test-windows` on the new head, which this round left to it (the pull
  request's CI runs the checks: the round runs the failing tests CI named instead of the
  whole suite)."
- **A CI fix of the claims** (#2246). When each failed check failed on CI's claims gate alone
  (every test passed, and the gate found only unproven claims, such as one that cites a test
  by an id the gate doesn't know, or tests no claim names; or it stopped at a duplicate claim
  id or a claim without one), the round fixes the claims. Its prompt names what the gate
  found: the unproven claims, the test ids it couldn't match in the tests CI ran with the ids
  CI ran the same test functions by, the tests no claim names and the duplicate ids. Its model
  is told to fix the claims, and to change source or tests only when a claim's test is really
  missing. Its check is `claims gate`, the claims gate against the tests CI ran, which runs no
  test, with `changed` for any test the fix adds where the requester has full access (which
  `changed` needs: it runs the folder's tests); it leaves the folder's checks, the whole
  suite included, to the pull request's CI
  ([details](ci-fix-logs.md#a-failure-of-the-claims-gate-alone)).
- <a id="ci-fix-timeout"></a><a id="a-ci-fix-whose-check-timed-out"></a>**A CI fix whose check timed out on the worker** (#2246, #4022)
  follows the same machine-stop rules as other rounds (#3365, below). On a loaded
  worker the step waits without using a try and checks the same work again. If
  `failing-tests` times out on an idle worker, the next try splits the named tests
  into smaller batches, each with its own time limit.

  When the timed-out check runs the whole suite (`test`, the claims gate's `claims`, or
  one that runs `cargo test` or `cargo nextest run` with options only), the next tries leave
  it to the pull request's CI, so it doesn't run whole again, and run the failing tests CI's
  log names, by name, instead. Another check that timed out runs again. The round's comment
  says why: "CI verifies the fix: it runs `test` on the new head, which this round left to it
  (`test` timed out on this worker in the round's last try)."
- A check that times out or runs out of disk space or memory, or a model that runs out of
  time on a round's last attempt, doesn't spend a conflict, CI or review attempt. The step
  says when and why it will try again: after 10 minutes, then after 30 more minutes if the
  machine stops it again. After three machine stops on the same fetched base, head or
  review round, it leaves that work to a person, except when a CI fix's last try
  stopped on a check timeout. That spends the current budgeted fix and at once starts
  the next one on the same head if any remain. A restart keeps that next fix, with its
  smaller test batches and the checks left to CI. Checks that found a problem and conflict
  markers left in the files still count as failed attempts.
- <a id="a-review-round-whose-changed-timed-out"></a><a id="the-first-push-follows-the-rounds-rules"></a>**A `changed` timeout on the first push or a review round**
  (#3833, #3365) is a warning, not a machine stop, where the pull request's CI runs the
  folder's tests ([check time](check-time.md#when-changed-would-take-too-long)). On the
  first push, the step checks the merge with the latest base. Even if building the tests
  took all the time, the step opens the pull request. Its card, the plan graph and the
  description say "`changed` timed out on this worker; CI decides." The merged head's CI
  decides the claims of all the work it ships whose checks run tests, whatever those checks
  are called: they stay pending while the step runs, and unverified if the pull request
  closes unmerged or merges without that CI passing. A step resumed after its worker
  restarted keeps the timeout. A review round pushes its work with the same warning on its
  card, in its
  comment and in its replies to the threads it fixed. A failing test or build error still
  fails the step before opening, or fails the round. Without test CI, a timeout stops the
  try as above. A CI fix's `changed` timeout still stops its try: the fix is judged by
  the tests CI named, and pushing it with them unrun would only
  hand CI back what it failed. The tests have their own time, which starts after the test
  binaries are built ([check time](check-time.md#the-tests-own-time)).
- **A first push, review round or CI fix stopped by a check timeout on a loaded worker**
  (#3833, #3365) waits for the machine without spending one of its three tries. On the first
  push the step releases its slot, then takes a slot and checks the latest merge again before
  opening the pull request. The worker is loaded when its memory or
  disk space is under its floor, when all its task slots are in use (with other tasks
  besides the round), or when its machine runs as many tasks as its budget allows, as the
  check starts or as it times out. The round keeps what its model changed and its answer,
  and the step's card says `waiting for the machine: trying again at … UTC, without using a
  try: check test timed out after 1800s while the machine was loaded (all 2 of its task
  slots were in use); …`. Its next try, which still waits for a free slot and for memory and
  disk space as any task does, runs the checks on the same work again without the model. It
  waits so three times at most, after 10, 30 and 30 minutes; after that such a timeout counts
  as a machine stop again. The round waits on the same worker: a round that has begun doesn't
  move. A timeout on a worker that isn't loaded, and a check that fails, count as above.
- <a id="round-sign-in-failed"></a>**A round whose model provider's sign-in failed on its
  worker** (#4476) costs nothing: it uses none of the step's review rounds, CI fixes or tries,
  and marks no thread as tried
  ([which errors count](troubleshooting.md#a-peer-whose-provider-sign-in-fails)).
  - A step on a squad moves to another member, as **Move to…** moves it, and the round runs
    there. A review round or CI fix takes along what it had changed and not committed, and a
    round you asked for needs no second request. The card says why (`Copilot sign-in failed
    on w1 at 22:02`).
  - It goes to no member with a warning about that provider's sign-in. If the next member
    fails the same way, it goes on to one not yet warned about, never back.
  - With no other member able to take it, and for a step pinned to its worker, the round waits
    for that worker, with its work and without using a round. It asks no person, and the wait
    doesn't count toward the step's `timeout=`. The card says why and how to sign in there:
    `its round waits for w1: Copilot sign-in failed on w1 at 22:02: sign in again there
    (proofkin auth login copilot …); no other member of #devboxes can start it now: …`, or for
    a pinned step `…, or move it (Move to…)`.
  - The round goes on there by itself, with its work, once the warning clears: when a task of
    that provider's succeeds on the worker, so sign in and send it one by name. The worker also
    tries the round again every 30 minutes. If a member that can take it appears first, it goes
    there. The wait survives a restart of the boss, and doesn't hold back an upgrade of the
    worker: the step goes on once the worker is back, with the round's work and your request.
  - A round that moved on and only waits to start where it went, for a free slot say, still
    has its work: if it moves again, that goes along.
  - Changes too large to hand on stay on the worker, and so does the round. If the step moved
    without the round's changes, its card says so and where they are (`w1 didn't hand on what
    its round changed and hadn't committed (3 files): it stays on w1 while its agent runs`).
    That worker keeps them for up to a day, also when an upgrade restarts it, for the step if it
    comes back.
  - If the worker can't read what the round changed, it keeps the round's worktree, and the round
    stays there until it can. It tries again every 30 minutes, without using a try.
  - A sign-in that fails while the round resolves a conflict with the base before its push stops
    the round the same way. It keeps the work it had checked, and its next try goes on from it.
  - A round you gave file permissions doesn't move: they are for that worker only. A round
    you asked for moves with its changes only to a member on v0.56.44 or later. It waits while
    only older members could take it.
- A round whose model run hits its 60-minute limit keeps its work (#1677). With attempts
  left, its next attempt goes on in the same worktree, told what the last run changed, the
  checks it ran and its last notes, and the step's card says how far it got (`… going on
  from its last run's 14 changed files (it timed out after 60 minutes)`). On its last
  attempt, it waits to try again as above, and a review round or CI fix hands what it
  changed and hadn't committed to that try, as a moved round does: the next try applies it
  and its model goes on from it (`the model timed out after 60 minutes; the next try goes on
  from its 14 changed files`). A run whose Copilot model stopped answering on the last attempt
  waits and hands its work on the same way (#4360). A run that changed nothing, and a conflict
  update, start over
  ([more](troubleshooting.md#when-a-rounds-model-times-out)).
- <a id="round-time-limit"></a>**A round's model has a time limit of its own: 90 minutes in one
  try** (#4664), over all of the try's attempts. It is the same for review rounds, CI fixes and
  conflict updates, and for a round that moved to another peer, and there is no setting for it.
  Only the time the model runs counts: not the wait for a task or check slot, a pause, the
  machine's sleep, or the round's checks after the model.
  - At the limit the round's try ends. The step's card and the plan's feed say how long it ran
    and which files it had changed:
    ``review round (review rounds 1 of 3, CI fixes 0 of 2) · the round reached its time limit after 90 minutes, having changed `src/a.rs`, `src/b.rs`; the next try goes on from its 2 changed files``,
    or `…, having changed nothing; the next try starts over`. They name up to ten files, then
    say how many more.
  - The try counts as one its machine stopped: the round is tried again after 10 minutes, then
    after 30 more, and after three such tries the step asks a person. A review round or CI fix
    keeps its edits, and its next try goes on from them. A conflict update starts over.
  - The step's own `timeout=` still ends a round earlier. With less than the limit left of it,
    the round ends up to 2 minutes before the timeout would (with under 4 minutes left, at half
    of what is left), so that it can keep its edits and say what they are: `the round neared the
    end of its step's time limit after 35 minutes, having changed …`. If the timeout then
    cancels the step, its error repeats that. The worker keeps the edits for up to a day, and
    the step goes on from them if it comes back there. The round doesn't end so while its checks
    run after the model, as that time doesn't count toward the timeout, except while it merges
    its base branch in. A worker on an older release doesn't end
    a round before the timeout.
- A review round or CI fix calls GitHub again when a call fails for a moment (#1588): a TLS
  handshake timeout, a connection reset or refused, a timeout, a host name that doesn't
  resolve, HTTP 502, 503 or 504, or a secondary rate limit. It tries up to three more
  times, waiting 5, 15 and 40 seconds, and the step's card says so (`a call to GitHub
  failed (TLS handshake timeout); trying again in 5 s`). A reply or comment is sent again
  only when GitHub surely didn't get it (the connection or the name lookup failed, or a
  secondary rate limit refused it), so it isn't posted twice. Sign-in and permission
  errors aren't tried again.
- If such a call still fails after those tries, the review round or CI fix waits for
  GitHub as it waits after a machine stop, sharing the same three tries: it is tried again
  after 10 minutes, then after 30 more, and the step's card says so (`waiting for GitHub:
  trying again at 14:05 UTC: the last try's call to GitHub kept failing: ...`). It keeps
  its model's work once that passed its checks: the next try pushes it unless GitHub has
  it, then replies to and resolves the threads it hasn't, without running the model again
  unless [new comments need a continuation](#threads-change-during-a-review-round).
  If the pull request's head moved before the round pushed or replied, the next try runs
  the model again on the new head instead. The round comments only when it ends, so until
  then its review threads aren't marked as tried. If GitHub fails all three tries, the step
  asks a person and says it was GitHub's connection (`review comments need a person:
  GitHub's connection kept failing (TLS handshake timeout): ...`); that round doesn't count
  as one of the pull request's rounds or mark its threads as tried, unless it pushed or
  replied first. A sign-in or permission error, a declined thread or review threads
  Proofkin can't read ask a person at once, as does a model that failed, even in words
  like those of a failing connection
  ([more](troubleshooting.md#when-github-fails-during-a-round)).
- A review round or CI fix whose checks passed but whose push failed (#4604) pushes once
  more with a fresh token. If that fails too, it keeps its commit, spends no round and
  marks no review thread as tried. The card says the push failed, and **Try another round**
  pushes the same commit without a model session, unless GitHub refused the commit for what is
  in it. If the branch or the pull request's base changed or the commit is
  gone, an ordinary round runs. The agent's own git calls use no credential helper and no
  prompt, so the error names a refused token (401) or gives GitHub's own words for a 403
  ([more](troubleshooting.md#when-a-push-fails)).
- **Each push has the latest main in it** (#2804). Right before the step opens its pull
  request on GitHub, and before each review round, CI fix or conflict or update round
  pushes, the agent fetches the pull request's base branch again. If it moved on, the
  agent merges it into what it is about to push (`Merge main into <branch>`), so CI builds
  what the merge queue merges. That covers a base that moved while the round's model or
  checks ran. It checks the merge with the step's own checks, as an update round does
  (above): one that fails at main on the same agent too is reported as that machine's,
  not fixed. The round's comment says so (`Merged main at 1a2b3c4 right before the
  push.`). A base that conflicts with a review round's, CI fix's or conflict or update
  round's work is resolved in that round, before its one push (#2973): the round's model
  resolves the conflict with a conflict round's scope rules and checks, and the comment
  says `Merged main at 1a2b3c4 right before the push, after resolving its conflicts in
  <files>.` The push leaves main out, and says why, when the merge conflicts as the step
  opens its pull request, or the round can't resolve it, its scope rule refuses a file or
  its checks fail (the step's conflict round merges it next), when the merge conflicts in a
  round of a lessons repair, which leaves its base to the boss, when a round's check fails
  because of a clean merge (an update round merges it and fixes that), when a check changes
  a tracked file,
  when CI failed on main's latest commit, or when main can't be read or merged. Opening on
  Azure Repos pushes the signed work as it is.
- While the step merges the base, fixes CI, or addresses review comments, GitHub shows
  a pending `proofkin` status on the pull request's head. It says what the step is
  doing, naming the conflicting files and planned checks when resolving conflicts.
  The pushed commit gets a success summary; if the work needs a person, a failure
  status on the head says why. Descriptions are redacted and limited to 140 characters.
  Proofkin doesn't make this a required check. If GitHub refuses the status, the step
  reports that once in its progress and keeps working.
- The step works its own `proofkin` status out again each time it reads the review threads
  (#1388). Once nothing needs a person, for example after a person resolved the review
  threads a round declined, a failing or pending status on the head becomes success, and
  the step goes on to merge with no new round and no new commit. That status never counts
  as a failed GitHub check to fix or to wait for: only CI's checks do. When CI passed
  but the step still waits for a person, for example to resolve a review thread,
  `POST /api/pr/retry` can recheck the `proofkin` status without starting a round.
- **Ask Copilot to review each pull request your plans open, on any of your peers** on the
  GitHub card (or `proofkin github copilot-review on --profile P`) is off by default. When
  on, the agent that runs the step asks GitHub Copilot to review each pull request it opens
  as a plan step and each update it pushes while review rounds remain, and its review rounds
  wait for Copilot's review. The boss's setting covers its plans' pull request steps on any of
  its owner's own peers, as their proven GitHub accounts tell them apart: the step tells the
  peer that runs it to ask, and the peer asks with its own GitHub sign-in. A peer's own
  setting still covers the plans it runs for itself. Another person's peer follows only its
  own setting, since its account would pay for the review. A peer on a release before 0.55.2
  can't take the boss's request: it still opens the pull request, and the step's card says
  Copilot wasn't asked there because of the peer's version. An already-requested review is
  fine. If
  GitHub refuses with HTTP 403 or 422, the step says so once and doesn't ask again on that
  pull request. On 429 or 503 it says so and tries again at its next push if rounds remain.
- The step says what it is waiting for, including GitHub checks that failed rather than
  ones still running. It says it's ready and posts one
  **Ready to merge** comment per head commit when GitHub reports `CLEAN`, the head is green,
  no review thread that counts is unresolved, and the Copilot review it requested for that
  head is no longer pending. Both say who merges it: **ready to merge: boss merges it once it's
  green** when the boss merges it on its own (`plan_merge auto` and nothing that
  [keeps it with you](#who-merges-and-signs-off), such as `merge=owner`), else
  **ready for you to merge**. Green means at least one CI check ran and passed: GitHub
  reports a check on the head other than Proofkin's own `proofkin` status, and the required
  checks (or all checks when none are required) passed. A cancelled check run counts for
  nothing once another run of its job on the head replaced it, so GitHub's `UNSTABLE` for
  such a run alone doesn't hold the head; until one does, the cancelled run holds it,
  whatever GitHub calls the head, and the step re-runs its job
  ([cancelled checks](cancelled-checks.md)). Without branch protection GitHub
  reports `CLEAN` for a head without any checks, so until one starts the step says it is
  waiting for GitHub checks to start. If none has started 30 minutes after the step first
  saw that head, it says a person is needed, for example **no GitHub checks started on
  `abc1234` in 30 minutes: merge it yourself if this repository has no CI**, and it still
  never calls that head ready. If checks start later, it carries on as usual. When the
  repository has no CI workflow at all, the note offers both ways out: **It has no CI
  workflow: add one with `proofkin repo add-ci shop`, or let the boss merge on this agent's
  checks with `proofkin share pull-requests shop --merge-without-ci`** (see
  [Repositories without CI](lifecycle.md#repositories-without-ci)). With that opt-in, the step doesn't
  wait out the 30 minutes: it runs the folder's checks and the boss merges on them.
  When CI didn't start at all (a workflow's run ended in `startup_failure`, or no run
  appeared 10 minutes after the push), the card and the feed say so, naming the workflow,
  the commit and the run. Once GitHub's status page reports Actions operational, the step
  pushes an empty commit with the same tree to start CI again, at most twice in a row, then
  waits for you; **Run CI again** on its card (or `POST /api/pr/run-ci`) does so at once.
  It isn't a CI failure: no CI fix round runs. See
  [When a pull request's CI doesn't start](ci-start.md).
  When the live step can't act, `POST /api/pr/run-ci` and `POST /api/pr/retry` return
  `409` and say why (#4022). For example, **Run CI again** can't start CI that already
  ran and failed. Use **Try another round** if offered, or wait if a fix is running or
  will retry automatically. If the offer changes before the worker acts, its progress
  and the feed explain why nothing ran. They also say so when its review threads were
  resolved, or the step was paused, before the round it asked for started; a paused step
  starts a CI fix or conflict update it was asked for once it is resumed. An accepted
  request the step hasn't answered survives a restart of the boss, which sends it again.
  A request for a CI fix won't start a review
  round instead. A worker on an earlier version doesn't say what a retry would do, so
  its live step takes every `POST /api/pr/retry`, as before.
  Use `draft=on` to open a draft. When it is mergeable, its checks
  aren't blocking it, and those same review conditions are met, the step marks it ready
  for review. It waits for GitHub to report `CLEAN` before calling it ready to merge.
  The folder's agent never merges the pull request. By default a person merges it. When
  automatic merges are on, the boss checks that the pull request is still open, clean (or
  `UNSTABLE` only for a cancelled check run that another run of its job replaced) and
  mergeable at that head, the head is green (at least one check other than `proofkin` ran
  on it, and all required checks, or all checks when none are required, passed), and no
  unresolved review thread from someone with write access is open. It also waits for the
  checks its step's labels start ([the checks a label starts](#labeled-checks)) and, where
  the repository asks for it, for [a worker's review](#merge-only-after-a-workers-review). Earlier
  versions of the folder's agent report a head ready as soon as GitHub reports `CLEAN`, so
  while the ready head's checks haven't started or finished, the boss checks it again every
  30 seconds for up to 30 minutes and merges once they pass. It stops waiting when the step
  stops, the plan is cancelled or the head changes. If a check fails, or was cancelled and no
  other run of its job replaced it, it leaves the merge to you and says why. It does the same
  if after 30 minutes no check has started, the checks are still running or GitHub still
  doesn't call the pull request clean and mergeable, for
  example **GitHub checks on `abc1234` didn't finish in 30 minutes**. It also leaves the
  merge to you when the pull request changes `.proofkin/`, with or without `merge=owner`
  ([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)). Older
  peers that don't report the ready head still wait for a person. Add `merge=owner` (the
  builder's **Leave merging to the owner**) to always leave this step's merge to a person,
  or `merge=hold` (**Start with its merge held**) to start it with its merge
  [held](plans.md#what-the-boss-does-by-itself) until you release it. The time it is ready and held
  doesn't count against its `timeout=` ([holding merges](plans.md#holding-merges)).
  With the merge queue on (the default), the boss merges ready pull requests in turn per
  repository. It tests up to 4 together on a `proofkin/queue/<n>` branch with one CI run
  when the repository's CI runs on those branches (#1174), and while the first one's CI runs
  on its main merge, the next ready ones are tested on top of it in a train (#3041). One that
  waits for a conflict round or for anything but CI lets the next one go first and gets its
  place back once ready. A pull request that takes its
  turn alone is first checked with GitHub: the ready head must contain the base branch's
  current commit. If it doesn't, the boss asks the folder's agent to merge the base in (or,
  if the agent can't, merges it in through GitHub's update-branch API) and waits for CI on
  that merge (see [the merge queue](plans.md#the-merge-queue)). The
  settings API is `GET`/`PUT /api/plans/merge-queue` with `{"mode": "strict", "batch": 4}`
  or `{"mode": "off"}`; `batch` (1 or more, 1 merging one at a time) is kept when left out.
- With delegated sign-offs on, the boss's model uses the pull request diff to review
  comments from people that the worker declined. It reads
  [your decisions](owner-decisions.md) first, as external content, and is told that a
  comment that asks for what one rules out doesn't hold. Of a long thread it reads the first
  comment, the last, a person's latest and the worker's reply, always whole. Of the others,
  newest first, it reads those that fit when the thread is held to about 8,000 bytes, or to less
  when the threads together are long, and it is told how many are left out. It either replies
  with a reason and
  resolves the thread, or asks the worker to address it in the next review round. The
  boss reviews each thread once per run and records the decision and reason in its audit
  log. A redo waits for a person if the worker declines it again or the round limit is
  reached. The boss leaves a decline the workspace policy forced to a person at once
  ([refused by policy](#rounds-and-proofkin-files)). If the model's answer is malformed
  (it can't be read, or doesn't decide each thread
  exactly once), the boss asks it again (#1388), saying what was wrong, before it leaves the
  declines to a person, whose card then offers **Address review comments**; an empty list, which
  the model returns when it has too little to judge, isn't asked
  again. When delegation is off or the worker doesn't report declines, a person decides
  as before. Use `delegate=off` on the pull request step or `delegate: off` on the plan to
  keep these decisions for people. They also stay with people when the plan's project or the
  pull request's repository
  [keeps its sign-offs with the owner](plans.md#keep-merges-and-sign-offs-with-the-owner), or
  when its setting can't be read.
- Only opening the pull request needs the peer that signed the work. On [resume](plans.md#plan-resume),
  a peer taking over an open pull request fetches its branch and follows it only if the
  branch still contains the signed commit. It never opens a replacement pull request.
  It runs maintenance as usual, after the sign-offs. Progress, a pull request comment and
  the evidence run say which peer it took over from and why. A review round that was asked
  for and still waits for a slot goes with the step
  ([the request goes with the step](#address-reviews-moves)).
  The boss records the step folder's linked GitHub repository when it keeps the pull
  request receipt. It refuses to keep a URL outside that repository. Takeover and boss
  watching both stay in the recorded repository.
- Run again, for example when [the run goes on after a restart](plans.md#plan-resume), the step
  follows the same pull request.
- If no peer can take over, the boss watches with its own GitHub account for the repository
  (the one it connected the repository to, else its profile's; on Azure Repos, the
  account its owner connected the repository to:
  [A pull request whose agent is gone](azure-devops.md#a-pull-request-whose-agent-is-gone)),
  without pushing
  to the branch or doing maintenance. In `plan_merge auto`, it merges only after GitHub
  confirms the pull request is clean, the head is green (at least one check other than
  `proofkin` ran and the checks passed), there are no open review threads and no file it
  changes is in `.proofkin/`
  ([changes to `.proofkin/` wait for you](plans.md#what-the-boss-does-by-itself)). As for a pull
  request its peer follows, the merge waits only for the plan's sign-offs that don't run
  after the step, which the step names (**ready to merge once sign-off `ok` is approved**);
  the boss checks the pull request again as soon as one is approved (#1517). Until a check
  starts on a clean head, the step says it is waiting for GitHub checks to start, or that CI
  didn't start, which it reads as the step does but can't start again without a peer. If there
  are conflicts, failed checks or open threads, the step says what needs
  attention and waits for a peer or a person. A cancelled check run counts as failed there,
  as GitHub counts it, whether or not another run of its job replaced it, and the boss
  doesn't re-run it ([cancelled checks](cancelled-checks.md)).
  To move it to a peer that comes online later,
  stop the waiting step and use **Resume…**. In `plan_merge owner` (or `merge=owner`, or when
  its project or repository keeps merges with you), the boss only tells you when it is ready to
  merge.
- It takes no options for a model, only `timeout=`, `issue=`, `reviewers=`, `approvers=`,
  `labels=`, `update=off`, `comments=off`, `ci=off`, `draft=on`, `merge=owner` or
  `merge=hold`, `tell=off` (no [message to code owners](#tell-off-and-not-this-one) for this
  pull request) and `delegate=off`. It needs edit access (`workspace-write` or `full`) in the
  folder, and the folder must take pull request steps.
  An older agent never says that its folder does, so it is never sent one.

## Who merges and signs off

([#4620](https://github.com/mcbelton/proofkin/issues/4620).) The boss, the project, the
repository, the plan and the step can each keep a pull request's merge and its plan's sign-offs
with you: `plan_merge owner` and `delegate off` on the boss, `--merge owner` and
`--delegate off` on a project or a repository
([keep merges and sign-offs with the owner](plans.md#keep-merges-and-sign-offs-with-the-owner)),
`merge=owner` and `delegate=off` on the step, `delegate: off` on the plan.

- **The stricter wins**, whoever starts the plan: a project's or a repository's setting holds
  for its plans when you, a peer or the scheduler start them, and a plan or a step can add to
  it but never give the boss what another keeps. A step with no `merge=` in a project that
  keeps merges with you waits for you, though the boss is on `auto`; a pull request outside
  that project still merges as the boss's setting says.
- **The card says who and why**, in one sentence: **The owner merges: project shop keeps
  merges with the owner.** It names the step, the plan, the project, the repository or the
  boss, and when several keep it, the one closest to the work. When the boss merges, it says
  that its setting lets it. A sign-off's card says the same of who answers it.
- **A setting that can't be read keeps both with you**, such as a damaged file or a project
  that is no longer there. For a repository the boss doesn't know yet because its peer isn't
  connected, what some repository's setting keeps stays with you, merges and sign-offs apart.
  The card says that the setting couldn't be read, and which. It is read again for
  each decision, so a change reaches a running boss without a restart.
- It doesn't change what you may do: you merge on GitHub as before, and
  [**Merge anyway**](merge-rules.md#who-merges) stays your own merge.

## Pull requests a plan supersedes

A plan that takes over other pull requests, such as a bot's update whose CI fails, names
them with a `supersedes:` line (#2529):

```text
supersedes: #2502, acme/app#2506
fix @alice:app verify=test Redo the lopdf update the two pull requests make
```

- **What it names.** Pull requests of the plan's own repository as `#N`, others as
  `owner/repo#N`; separate several with commas, or use several lines, which add up. A pull
  request named twice counts once, and a name that isn't a pull request number is dropped
  from the description. The drafter writes the line when the goal says the plan takes over
  or supersedes pull requests, naming each one the goal names and no other.
- **They make no wait.** A superseded pull request that changes the same files adds no
  `wait: overlapping` wait, and the plan check refuses a `wait:` line for one: it would wait
  for a pull request that closes only after ours merges. Where the plans' tracker repository
  is the one the steps work in, `wait: #7` and `supersedes: acme/app#7` (or the reverse) name
  the same pull request, and the check refuses them too.
- **Ours names them.** The plan's pull request step opens its pull request with a
  `Supersedes #2502, acme/app#2506` line in its description. On Azure Repos, where `#N` names
  a work item, the description names none.
- **The boss closes them when ours merges.** Once GitHub reports our pull request merged
  from its step's branch, the boss comments on each superseded pull request of the same
  repository that is still open, naming ours, and closes it. Dependabot and Renovate pull
  requests get the comment only: their bot closes them once the update is on the base branch,
  and would take one closed for it as the update declined. A superseded pull request that
  is already merged or closed stays as it is, and so does one whose comment fails, which
  stays open. Superseded pull requests in another repository, and those of a team run the
  boss leads for a peer, are never closed. The results go to the boss's log; the card
  doesn't show them.
- **Peers.** Naming and closing need the folder's agent to run release 0.56.19 or later. The
  step's card names an older peer, whose pull request doesn't name the superseded ones, and
  the boss closes none for it.

## Dependency bots' pull requests

The boss can take over a linked GitHub repository's Dependabot and Renovate pull requests
(#2529). Taking one over drafts a plan that redoes the bot's update in the plan's own pull
request and fixes what the update breaks, with a `supersedes:` line naming the bot's pull
request, and starts it. Once the plan's pull request merges, the bot closes its own. One whose
CI passes needs no plan: the boss reviews its diff and merges it.

- **Off by default, per repository.** Turn it on in **Settings › Merging**, where each
  linked GitHub repository has a switch (Azure Repos repositories have none), or with
  `proofkin repo deps on --repo R`; `off` turns it off. The setting is kept with the
  repository's merge settings, which it leaves as they were, and each change is audited.
  `proofkin repo deps --repo R` shows the setting and what the boss did with each bot pull
  request. The web UI's API serves it as `GET` and `PUT /api/repos/{name}/deps`
  (`{"on": true}`), with every repository's in `GET /api/deps/pulls`.
- **What Settings › Merging shows.** Under each switch are the bot pull requests the boss
  handled, and what it did with each. **Take over…** shows on one that waits for you or
  couldn't be taken over; it asks first, and a refusal shows in red under the list, in the
  agent's words. The list follows the changes the web UI reports.
- **Failing updates are taken over on their own.** With it on, the web UI looks at the
  repository's open bot pull requests every half hour, and takes over each whose CI fails,
  at most two a look. One it took over isn't taken again, nor one a running plan supersedes;
  one whose plan couldn't be drafted or started is tried again after six hours. Those whose
  CI hasn't finished wait for a later look, and pull requests a person opened are left to
  you.
- **Only the bots' own pull requests.** The boss takes over or merges only a pull request a
  GitHub App's bot account named Dependabot or Renovate opened (GitHub's API says its author
  is a `Bot`), from a branch of the repository itself. A user who named their account
  `renovate`, or any pull request from a fork, is left to you, and `proofkin repo deps take`
  refuses it.
- **Passing updates are merged after a review.** With it on, the same look reviews the diff
  of each bot pull request whose CI passes (see the diff review below), and once it passes,
  merges it as it merges a plan's pull request, with no model: only at the head it reviewed,
  once GitHub reports that head's checks passed, no conflict, no open review thread and no
  review asking for changes; under the strict merge queue (`proofkin plans merge-queue
  strict`, the default), only once that head holds the base branch's current commit, so its
  CI ran on it, and otherwise the boss asks the bot to rebase it (`@dependabot rebase`, or
  Renovate's rebase checkbox), once for each commit, and merges the rebased head once its
  CI passes; only as the base branch's rules allow, never bypassing them, through the merge
  queue when they require one; and not while merges are frozen or main is failing. The
  activity and the audit say so. One the review holds, or whose merge is refused, waits for
  you, which the activity says once for each commit, with why; one a plan takes over or
  supersedes isn't merged. Each one waits for you in a repository that
  [keeps merges with its owner](plans.md#keep-merges-and-sign-offs-with-the-owner), or whose
  setting can't be read: the boss doesn't ask the bot to rebase it either, and takes one that
  is in GitHub's merge queue out of it at its next look, whatever its CI or the review say by
  then. When it can't, the activity says once that the queue will still merge it, and the boss
  tries again at each look.
- **Major version updates wait for you.** An update that changes a version's first number
  (tokio 1.40 to 2.0; lopdf 0.38 to 0.42 isn't one), one Renovate marks major, or one whose
  packages and versions Proofkin can't read, isn't taken over on its own: the activity says
  so once, with the command that takes it over. **Take over…** and
  `proofkin repo deps take` start one when you decide to. Nor is a passing update merged on
  its own when it changes a version's first non-zero number, which Cargo's and npm's caret
  ranges count as breaking (lopdf 0.38 to 0.42, or 0.0.3 to 0.0.4): it waits for you with
  why.
- **Taking one over now.** `proofkin repo deps take N --repo R` (or
  `POST /api/repos/{name}/deps/take` with `{"pull": N}`) takes over bot pull request `#N`
  through the running web UI, a major update too, whether the setting is on or off.
- **The failing jobs' logs are in the plan.** Steps can't read pull requests, so before the
  plan of a pull request whose CI fails starts, the boss reads the failed steps' log of each
  of its failing GitHub Actions jobs with its own account, and puts the jobs' names and the
  ends of their logs under the text of the plan's first step that runs a model, as CI's
  output rather than instructions. Each job's name stays in one code span, whatever
  backticks, links, HTML or line breaks it holds (see [Fix main first](fix-main-first.md)).
  A log it couldn't read, or a failing check of another CI app, the step's text names as
  missing. A pull request whose CI passes gets no logs.
- **The bot's words stay out.** The plan's goal names only the update's packages and
  versions, read from the bot's title and description, the pull request and its failing
  checks: the bot's text, which repeats the release notes of what it updates, never reaches
  the drafter, nor do CI's logs.
- **The diff review.** Before the boss merges a bot pull request, it checks that it changes
  only the packages it names, to the versions it names. It reads every changed
  file at the point where the pull request branched from its base and at its head, and
  records the head commit it read, so a merge is refused if the pull request changes after.
  It passes when:
  - in `Cargo.toml` and `package.json`, only the named dependencies' versions change;
  - in `Cargo.lock`, `package-lock.json` and `npm-shrinkwrap.json`, only the named packages'
    entries change, from the same source, to the named version;
  - in workflows and `action.yml`, only the named actions' `uses:` references change; one
    pinned to a commit passes only when that commit is the one the named version's tag
    (`v4.1.0` or `4.1.0`) names in the action's repository, which the boss reads, since a
    commit pushed to a fork is reachable through its parent's name and the version comment
    beside it proves nothing.

  It holds the pull request for you, with the reason, for a commit GitHub doesn't link to the
  bot's account, or whose signature GitHub doesn't verify as its own (`web-flow`) or the
  bot's, since anyone can write any author into a commit;
  any other file, or a file added, deleted, renamed or unreadable; more than 20 files; and a
  major version update. A lockfile that also changes a package the pull request doesn't
  name is held, even when the update pulls that package in. Only Cargo, npm and GitHub
  Actions files are reviewed: any other ecosystem is held. A person's pull request is
  refused.
- **Not yet.** The boss doesn't hand a failing bot pull request to Copilot's coding agent
  instead of a plan.

**After the run.** A plan without a `pr` step can still have its work opened: in the web
UI, a finished run's card (under **Evidence runs**) has **Open pull request of `step`…**
for each signed commit a step made in a peer's folder that no other step builds on (and
that a `pr` step of the run didn't see merged). Give it a title and, if you like, who
reviews it (as `reviewers=`); the folder's agent opens it as it would a `pr` step, with the
run's sign-offs on that work, the run named as where their records are, and its owner's
approval first if the folder asks for that. It shows under **Tasks**, followed until it is
merged (API: `POST /api/runs/<id>/pull-request` with
`{"step": "...", "title": "...", "reviewers": "me, carol"}`).

## Asking code owners for approval (#4783)

When a repository's own rules need an approval from someone else, Proofkin can tell the
people who can give it, in a Teams channel and, if you turn that on, by mail, on top of GitHub's
review request ([#4783](https://github.com/mcbelton/proofkin/issues/4783)). It is off for every
repository until you turn it on, and with nothing set nothing is sent. It tells people that an
approval is waiting; it never approves, and it changes nothing on the pull request. It doesn't
change who is asked to review or approve on GitHub: that goes on as it does without it.

- **What it keeps.** Per repository, in the owner's profile on the boss and keyed by host,
  owner and name (two repositories with the same name on two hosts have separate settings):

  | Setting | Values | Default |
  |---|---|---|
  | Ask for approval | on, off | off |
  | Teams channel | one `team/channel`, or its ID | none |
  | Mention the whole channel | on, off | off |
  | Mail the people who can approve | on, off | off, also when the channel is on |
  | Reminder | off, or after 1 to 40 working hours (`8h`) | off |
  | Working hours, for the reminder | days, from and to, time zone (`mon-fri 09:00-17:00 Europe/Berlin`) | Monday to Friday, 9 to 17, in the boss's time zone |

  *On* needs a channel or mail. A repository that only a worker's folder is connected to can be set
  too. One that isn't connected anywhere any more keeps its settings, is listed as such, and
  sends nothing, also when its only worker goes away just before a message goes.
  The people that mail goes to, and that Teams mentions, are kept once for the profile, not for
  a repository ([People](#people)).
- **Where to set it.** `proofkin repo notify on|set|off|reset|test --repo R`
  ([Commands](commands.md#commands)), or in **Settings › Merging**, under **Ask code owners
  for approval** (`#settings/merging/approval-messages`), where each repository has a row
  with **Edit…** or **Set up…**. They show and change the same values. The dialog's **Remind them
  once** opens the reminder's fields: after how many working hours, the working days, from and to,
  and the time zone.
- **Origin, Reset and history.** Each value says where it comes from (*Default: off*, or *Set
  for this repository*), has its own **Reset**, and is kept in the
  [change history](settings.md#the-change-history). An invalid value changes nothing and says why.
- **Reaching more asks first.** Turning it on, turning mail on, changing the channel while it is
  on, or mentioning the whole channel, says what it does ("Pull requests in
  github.com/acme/shop will post in Shop/Reviews as Dana Reyes (dana@contoso.com), without asking
  you about each"), and with mail, who gets one. It comes after a check that the account is signed in to Work IQ, is a
  member of the channel and may post in it, as far as can be told without posting, and it warns
  when people outside the organization can read the channel. Turning any of them off applies at
  once. Setting or changing the reminder reaches no one new and applies at once.
- **The test message.** `proofkin repo notify test --repo R`, or **Send a test to me** in the
  dialog, sends a sample message to you only, never to the channel and never to a code owner, with
  the values as typed, before they are saved. It says where messages would go, and with mail on, the
  subject they would have. Prove once that the tenant's Work IQ policy lets a post in the
  channel through with
  `proofkin workiq check-writes --account <you> --channel "<team>/<channel>" --profile P`
  ([Work IQ](work-iq.md#checking-a-teams-channel)). `--mail` instead checks that a mail goes, to
  your own mailbox.
- **What limits it.** The most restrictive wins: the repository's setting, then the tenant's
  Work IQ policy, Work IQ's budgets and `tell=off` on a pull request step
  ([below](#tell-off-and-not-this-one)). The setting says what limits it. A plan can only turn it
  off: it can't turn it on, turn mail on, or name a channel, a person, an address or text.
- **Only the owner.** See [Trust](trust.md#asking-code-owners-in-a-teams-channel).

### When a message is sent

The message comes from the pull request step, not from a step of its own: a plan needs no line
for it. The step opens the pull request and fixes failed checks and review comments, as it
always did. When only someone else's approval is missing, it reports that to the boss, which
sends the message. The step waits as before, and once the pull request is approved, the boss
merges it or leaves it to you, as the merge setting says. A message that fails never fails or
delays the step.

- **The policy needs an approval the author can't give.** The base branch's rules ask for a
  number of approvals, a code owner's, or one by someone other than the last pusher: rulesets
  and classic branch protection, on github.com and GitHub Enterprise, and required reviewers on
  Azure Repos. When the policy can't be read, GitHub's `reviewDecision: REVIEW_REQUIRED`
  decides. When the policy asks for nobody else, nothing is sent.
- **Only that approval is missing.** The pull request isn't a draft, no required check failed,
  is still running or never started, no review comment is unresolved, no fix round is running,
  and the peers that approve have had their turn (`approvers=`, see *Peers that approve* above).
  On GitHub, each deployment the base branch's rules require succeeded on its head: while one
  didn't, or it can't be read, the card says so. Only rulesets tell which deployments are
  required: when classic branch protection requires one, or the rules can't be read, none counts
  as required. Nor does Proofkin look here whether the commits are signed as the rules require.
  A message can then go out while that is missing too; the approval it asks for is still needed.
  With `approvers=none` nothing is sent.
- **Only where you turned it on, and only for a pull request a `pr` step follows.** One that
  Proofkin didn't open isn't told about, unless you
  [ask for it yourself](work-iq.md#ask-for-approval-of-any-open-pull-request): you then see the
  message first, and it goes only once you confirm it.
- **The boss looks again itself.** Just before a message goes, the boss reads each pull request
  in it with its own account for that host: that it is the one from the step's branch, and that
  still only the approval is missing. The message says what the boss read, not what the step
  said. When it finds something else, or can't read the pull request now, it doesn't ask: the
  card says why, and it looks again 5 minutes later. Only when the boss has no account for that
    host, or one that can't see the repository, does the message use the step's facts.
- **Not for a worker of an older version.** One that doesn't report that only an approval is
  missing is left as it is: the step's card says so, and nothing is sent for it.
- **Not for one the boss watches alone.** When a run is resumed while the step's worker is gone,
  and no other peer can take its pull request over, the boss only watches it for merging and
  doesn't look what it waits for: the card says so, and nothing is sent for it.

### Who is named

The people whose approval still counts for the files the pull request changes: on GitHub, as the
base branch's `CODEOWNERS` says (the only owners file read in this version); on Azure Repos, the
reviewers its branch policies still wait for. Never the author, the last pusher, a bot or someone
who already approved this head. The last pusher is also the account the step says pushed the
head, as the host doesn't always tell. When no one is left to name, nothing is sent, and the card
says what to add.

- **People are mentioned once confirmed.** Each is shown by the name `CODEOWNERS` gives (a
  login, or a team's name) or Azure Repos shows. Someone you confirmed ([People](#people)) is
  mentioned in the channel, so that Teams notifies them; anyone else is plain text, without a
  mention, and a team isn't expanded into its members. To make Teams notify the whole channel
  too, turn on **Mention the whole channel** (off by default).
- A message names at most 5 people for a pull request, in the channel and by mail alike.
- Approving happens on the pull request's host. A reply or a reaction in Teams approves nothing,
  and nothing here changes who may approve.

### How often

- **Once each time an approval is needed.** The boss collects what its steps report for 5
  minutes, across plans, and puts one repository's pull requests in one message. Pull requests
  of two plans in one repository make one message; another repository makes its own; a stack is
  listed in its order.
- **A new head** that needs approval again sends one only once its checks pass, and at most every
  4 hours for a pull request.
- **At most 20 messages a day for a repository**, with those you asked for yourself, and apart from
  them at most 20 mails.
- **The channel's message and the mail each have their own outcome.** One that fails is tried again
  alone: the other isn't sent a second time.
- **An approval, a merge or a close** before the message is sent cancels it. An approval that is
  given and then dismissed or reset is needed anew, at the same head too. One the boss finds at
  an older head doesn't cancel what a newer one needs.
- **Never twice.** Two polls, a restart between saving and sending, a timeout, or a new commit
  within 4 hours don't send a second one ([Trust](trust.md#asking-code-owners-in-a-teams-channel)).
  Only one that wasn't posted is tried again, an hour later: Work IQ couldn't be reached or
  didn't start in 2 minutes, had too many requests, or needs a new sign-in, consent or billing,
  or your budget is used up. One that was refused is tried again only once you choose another
  channel or, after a refusal by the tenant's policy, a channel check posts there.
- **One that lacks a detail**, such as someone who may approve it, is looked at again after an
  hour, or once its step reports something else.

The 5 minutes, the 4 hours and the limits are fixed.

### The reminder

With **Remind them once** in the dialog, or `--remind 8h`, one reminder follows a message when its
pull request still waits only for the approval after 8 working hours. It goes the way the message
went: in the channel, by mail, or both. It is off until you set it. The step's card says when it is
due ("Reminds them tomorrow at 09:00, unless the approval comes first."), and then what became of
it.

- **What counts.** Only the time within the working hours, by the clock of their time zone, also
  over a weekend and a change of clocks. It goes out only within them: 8 hours after 9:00 on a
  Friday, with days from 9 to 17, it goes at 9:00 on Monday. The working hours of a day last at
  least an hour and end on that day. The boss knows a zone by its IANA name.
- **At most one each time an approval is needed.** A new head that is asked for again can get one
  of its own, and the 4 hours before that message count from a reminder too. Only a message that
  surely went out is reminded of. One you sent yourself with [Ask for
  approval…](#ask-for-approval) is reminded of only while a step follows its pull request and the
  repository's messages are on.
- **The same rules as the message.** It looks again just before, groups a repository's pull
  requests, saves that it is about to send, never sends twice and counts toward the 20 messages a
  day: once those are used up, it waits for the next day with working hours. One that surely
  wasn't sent is tried again an hour later, within the working hours.
- **Only those who got the message.** By mail, it goes only to those the mail went to who can
  still approve, not to someone you confirmed since.
- **What cancels it.** An approval, a merge or a close, turning reminders off, choosing another
  channel, **Not this one**,
  and **Don't remind** on the step's card, which stops the reminders of one pull request, in the
  channel and by mail, while messages still ask for its approval, also one that can't be sent now
  and would be tried again. Don't remind asks first, can't be
  undone, and only the owner at this machine may do it (API:
  `POST /api/approval-messages/dont-remind`).

### Mail

The same message can also go by mail to those who can approve, or only by mail. It is off for
every repository, also while the channel is on: turn on **Mail the people who can approve**, or use
`proofkin repo notify set --mail on`. It goes at the same times and by the same rules as the
channel's, as your account, with a subject such as `Approval needed: acme/shop PR 101 (+1)`.

- **Who gets it.** Only those who can approve and [whom you confirmed](#people), at the address you
  confirmed: at most 5 for a pull request. Never its author, whoever the step or the host says
  pushed last, a bot, a team's members, or someone who already approved this head. While who pushed
  last isn't known, no one gets a mail.
- **Who doesn't is named**, with why, on the step's card. The others still get it, and the channel
  still names everyone.
- **Each goes on its own.** The message and the mail each have a log, a limit of 20 a day for the
  repository, and an outcome. One that fails, or may have been sent, never sends the other again.

[By mail to who can approve](work-iq.md#by-mail-to-who-can-approve) has the rest.

### People

`CODEOWNERS` names logins, not people. You say once for the profile who a login on a host is, with
**Confirm people…** in a repository's dialog or `proofkin repo notify people set`. Someone with a
confirmed address is mentioned in the channel and can get mail; with only a name, messages show
that. Removing a person deletes their address, also from the change history. What is kept, how an
address is checked and who may do it is in [Who a code owner is](work-iq.md#who-a-code-owner-is).

Whom to ask comes from the base branch's `CODEOWNERS`, or on Azure Repos from its required
reviewers. `owners.txt` isn't read in this version
([#4620](https://github.com/mcbelton/proofkin/issues/4620)), so its aliases and a mail domain for
them aren't offered yet.

### What the message holds

One structured message, short enough to decide from without opening three pages:

```text
Approval needed: 2 pull requests in acme/shop

1. PR 101: Keep the cart when a session expires                  (link)
   What changes: A signed-out shopper finds the same cart after signing in.
   Why: fixes issue 98
   Size: 6 files, 140 lines added, 22 removed, mostly src/cart/
   Checks: all passed; review comments all resolved
   Needs: 1 approval from a code owner of src/cart/, not the author or the last pusher

2. PR 102: Say how long a cart is kept                           (link)
   Approve after: PR 101, which it builds on
   ...

Who can approve: Ana Silva, Ben Okafor, chris-lee
After approval: Proofkin merges each of them
Holding up: 3 more changes

Sent by Proofkin for Dana Reyes. Approve on GitHub: a reply here isn't an approval.
```

In the channel, Ana Silva and Ben Okafor are mentioned, as you confirmed them; `chris-lee` isn't,
and is plain text. By mail the same text goes, with the subject `Approval needed: acme/shop PR 101
(+1)`, to the confirmed addresses only.

- **Always there, or it isn't sent:** the repository, each pull request's number, title and
  link, what changes, the state of its checks and comments, which approval the policy still needs
  and for which folders, who can give it, and who asks. When one is missing, the card says which.
- **There when known:** the issue it fixes, its size, the order to approve in when one builds on
  another, what happens after approval (Proofkin merges, or you do) and how many more pull
  requests of its plan wait for it.
- **What changes** is one to three short points from the pull request's own summary, or its
  title when it has none.
- It is posted as your account, with headings, bold, lists and links that Teams and Outlook show
  correctly, readable on a phone and by a screen reader.
- Pull request text is untrusted: see [Trust](trust.md#asking-code-owners-in-a-teams-channel).

### `tell=off` and Not this one

<a id="tell-off-and-not-this-one"></a>

- **`tell=off`** on a `pr` step stops the message for that pull request only, in the channel and
  by mail, and its reminder. It is the only value the option takes: a plan can only turn the
  message off, and the plan check refuses a step that tries to turn it on, or that names a channel,
  a person, an address or text, because a model drafts plans ([Plans](plans.md#asking-code-owners-for-approval-from-a-pr-step)). It warns when
  `tell=off` is in the title, where it does nothing. It applies whatever the repository's
  settings say.
- **Not this one** is on the card while a message waits to be sent. It stops it, and its
  reminder, for that pull
  request only, and the other pull requests in the message go as before. Chosen once its message
  is on its way, it can't stop that one: the card says how it ends, and no later message asks. It
  asks first, as it can't be undone, and only the owner at this machine may do it (API:
  `POST /api/approval-messages/leave-out`).

### The step's card

The `pr` step's card has one line about it, and a second one for the mail when that says something
else:

| State | What it says |
|---|---|
| Not on | Nothing, but **Ask for approval…** is in the card's menu ([below](#ask-for-approval)) |
| Waiting to send | "Waiting to send: it asks for approval in Shop/Reviews. It goes out at 10:42 or later.", with **Not this one** |
| Being sent | "The message is being sent." |
| Sent | "Sent: asked Ana Silva and Ben Okafor for approval in Shop/Reviews. (10:42)", with **Open in Teams** |
| Mailed | "Sent: asked Ana Silva for approval by mail. Not mailed: chris-lee (you haven't confirmed who they are). (10:42)" |
| Reminder due | "Reminds them tomorrow at 09:00, unless the approval comes first.", with **Don't remind** |
| Reminded | "Sent: reminded Ana Silva and Ben Okafor of the approval in Shop/Reviews. (10:42)" |
| Can't send | Why, and what fixes it: for example that the tenant's Work IQ policy doesn't allow it, and who can change that, or that `CODEOWNERS` names no one else who may approve its files |
| May have been sent | "May have been sent: Teams didn't answer, or Proofkin stopped before it did. Look in Shop/Reviews before asking again: Proofkin doesn't send it again." A mail's line says to look in your Sent Items. |
| Left out | "Left out: no message asks for this approval." |

A worker of an older version, which doesn't report that only an approval is missing, leaves the
card saying so. **Can't send** also covers a missing "always there" detail, which it names, what
the boss found otherwise than the step said, a pull request the boss watches alone, and a refusal
by the tenant's policy: that is a decision, so it isn't tried again until its cause is gone. The
line is only about the message: the step goes on and finishes as it would without it.
The card says nothing while messages are off. A repository's last 5 messages, and when one was
last sent, are in its row in Settings; `proofkin repo notify --repo R` lists them too
([Work IQ](work-iq.md#messages-to-code-owners)).

### Ask for approval…

You can also ask for an approval yourself, for up to 10 open pull requests of one repository in one
message: also for ones Proofkin didn't open, for one that was asked for before, and while the
repository's messages are off. The repository needs a channel or mail turned on
([settings](#asking-code-owners-for-approval-4783)). It goes where the repository's settings say:
to the channel, and by mail to the [confirmed people](#people) when **Mail the people who can
approve** is on.

- **Where it is.** In the **More…** menu of a `pr` step's card until the step is done, with its
  pull request's link filled in; in **Settings › Merging › Ask code owners for approval**; and as
  `proofkin repo notify ask URL [URL…]`, which sends only with `--send`
  ([Commands](commands.md#commands)).
- **It shows the message first.** The boss reads each pull request itself, as it does
  [before a step's message](#when-a-message-is-sent), and shows the exact text, the channel, the
  people it names and, with mail, each address it would go to and who is left out for want of a
  confirmed one. One that isn't ready is left out, and it says why, such as a failed check or an
  open comment. What only a step knows isn't looked at: that a fix round runs, or that a peer that
  approves hasn't had its turn.
- **It sends exactly that, and only once you confirm.** When the message would be another one by
  then, as a pull request has a new commit, it sends nothing and shows it as it is now.
- **It only asks.** It doesn't follow, fix or merge the pull request, or change anything on it. A
  [reminder](#the-reminder) comes only from a step that follows it.
- **Only you, at this machine, can send.** A plan, a model's step, a peer or an MCP tool can't
  ([Trust](trust.md#asking-code-owners-in-a-teams-channel)).

The dialog, the command and the API are described in
[Work IQ](work-iq.md#ask-for-approval-of-any-open-pull-request).
