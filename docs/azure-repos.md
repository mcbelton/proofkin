# Azure Repos

Pull request steps work the same way on Azure Repos as on GitHub (issue #1396, parts 2 and 3). A
folder's linked repository is on Azure Repos when its remote is: `https://dev.azure.com/<org>/
<project>/_git/<repo>`, an organization's `https://<org>.visualstudio.com/...`, or their ssh
forms (see [Repository accounts](repository-accounts.md)). Its account is the one the folder's
owner connected the repository to: an `az login` account or an Azure DevOps token. Everything
goes through the Azure CLI (`az repos`, and `az devops invoke` for Azure DevOps' REST API where
`az repos` has no command), with its `azure-devops` extension. [Azure DevOps](azure-devops.md)
says which permissions that account needs. A repository on Azure Repos is a
[work repository](work-repositories.md): its folder goes only to members on company-managed
machines, so a machine that is personal, or whose agent can't tell (Linux, say) until its owner
runs `proofkin agent device managed`, doesn't clone it.

## A pull request step

The folder's agent does what it does on GitHub:

- It pushes the task branch with the repository's account: git gets the token as an HTTP
  header, never in a URL or the clone's configuration.
- It opens the pull request (`az repos pr create`) from the task branch into the repository's
  branch, with the step's title and description (who asked, the sign-offs, the commit's
  proof), as a draft if the step says so. An earlier try's pull request from the same commit
  (`az repos pr list`) is followed instead of opening another.
- The description starts with the one the plan wrote, else the repository's template
  ([What the description starts with](pull-request-steps.md), #4643). Templates are read from the
  repository's default branch, in `.azuredevops`, `.vsts`, `docs` and the root, whatever the case
  of their names: first the one for the branch the pull request goes into
  (`pull_request_template/branches/<branch>.md` or `.txt`, by the branch's whole name, else the
  nearest level above it that has one: `release/october`, then `release`, for
  `release/october/week1`), then the default one (`pull_request_template.md` or `.txt`). With
  only others in `pull_request_template`, none is used, and the step's record says so.
- In the description the plan wrote, every work item mention (`#12`, `AB#12`) is posted as code,
  so that it links and completes no work item
  ([What the description starts with](pull-request-steps.md), #4643).
- Azure DevOps keeps 4000 characters of a description. A longer one is cut before Proofkin's
  part, which stays whole, with a note there, and leaves 800 characters for what that part gets
  later. Proofkin's part alone, when too long, is cut at its end, and says so.
- While the pull request is open, it fills in the head commit and its build validations' result
  in Proofkin's part, and leaves the rest as people wrote it
  ([What changes in the description later](pull-request-steps.md), #4643). It reads the
  description with its length (`az repos pr show --query`) and writes nothing when az printed
  less than all of it.
- It asks the step's reviewers (`az repos pr reviewer add`): Azure DevOps users its
  `reviewers=` names by email, optional ones, or required ones with a `!` after the email, which
  it then makes required through Azure DevOps' REST API. It tags the pull request with its
  labels (`labels=`, then the repository's `pr_labels:`), through Azure DevOps' pull request
  labels API ([Reviewers and tags](azure-devops.md#reviewers-and-tags)). It follows the pull
  request (`az repos pr show`) until it completes or is abandoned: GitHub's `MERGED` and
  `CLOSED`.
- Of a run tracked in Azure Boards, it links the pull request to the step's Task, or to the
  run's work item (`az repos pr work-item add`), so a branch policy that checks for linked work
  items passes, and again if the link goes missing: it checks the link
  (`az repos pr work-item list`) while that policy hasn't approved the pull request, and
  otherwise every 10 minutes
  ([Linking pull requests to their Tasks](azure-devops.md#linking-pull-requests-to-their-tasks)).
- It merges the base in when Azure DevOps reports conflicts, and marks a draft ready
  (`az repos pr update --draft false`). Its maintenance comments are threads closed at once, so
  they leave nothing to resolve.

A pull request's ID is unique in its organization only. Wherever Proofkin reads a pull request
with `az repos pr show` (pull request steps, and the Inbox's reviews, approvals and follows), it
checks that the pull request is in the organization, project and repository it expects, not by
the repository's name alone, so another project's repository of the same name can't be
mistaken for it. A pull request in another one, or whose project Azure DevOps doesn't report,
is refused, saying where it is instead.

The titles, descriptions and comments Proofkin writes reach az in files (`--title=@<file>`,
`--in-file`), never on its command line.

## Review rounds

A review round works as it does on GitHub. It reads the pull request's comment threads
(`az devops invoke`, Azure DevOps' `pullRequestThreads`): an active thread with a person's
comment is a review thread, on the file and line it was left on; Azure DevOps' own threads,
such as votes and pushes, aren't. Like on GitHub, a round acts only on the threads of the people
chosen for it: on Azure Repos, the Azure DevOps users the step's `reviewers=` names, and those
the folder's owner names by their Azure DevOps user names
(`proofkin share pull-requests app --review-from ada@example.com`); threads with anyone
else's comments wait for a person. It answers each thread in the thread, marked as Proofkin's
own reply, resolves a thread it fixed (status `fixed`), and leaves one it declined active for a
person: the next round doesn't answer it again, and the boss doesn't merge while it is open.

## Branch policies

The step reads the pull request's branch policies' evaluations (`az repos pr policy list`):
required reviewers, a minimum number of reviewers, build validation and the rest. Only blocking
policies count, as when Azure DevOps completes a pull request; optional, disabled and not
applicable ones hold nothing.

- While a blocking policy still evaluates the pull request (a build queued or running, a build
  whose result expired, a reviewer yet to approve), the step names what it still needs, such
  as *build validation `CI` is still running* or *1 of 2 approving reviews still needed*, and
  doesn't report it ready to merge. A policy it can't name keeps the words "waiting for Azure
  DevOps' branch policies to pass".
- Once one rejected it (a failed build, a reviewer who rejected it), the step waits for a
  person, who fixes what it rejected or changes their vote.
- A **Check for comment resolution** policy keeps the pull request waiting while a thread is
  active, and the step names its threads with links. A thread the boss declined waits for its
  author to resolve it.

[Merge rules](merge-rules.md#azure-repos-branch-policies) lists how each policy is named.
The boss never bypasses a policy, and you can still bypass one in Azure DevOps yourself.

## Azure Pipelines

A pull request's blocking build validations, the Azure Pipelines runs its branch policies
queue, are its CI (issue #1396, part 3), as GitHub's checks are a GitHub pull request's:

- CI started on the head once each of them has a build for it; it is pending while one is
  queued or running, failing once one failed, and passing once each passed. The step's card
  says so, and the step reports the pull request ready only once they all passed.
- A failed build is a failed check: a CI round fixes it (`Build (CI)`, its kind and the name
  its policy gives it), as it fixes a failed GitHub Actions job. The round reads the logs of the
  build's failed tasks, as its timeline lists them (through `az devops invoke`, since
  `az pipelines` has no command for a build's logs; a job that failed without a failed task
  gives its own log), each line after its task's name, redacted. As of a GitHub Actions job's
  log, it shows the model the whole log or the same excerpt of it, and saves the whole log in
  its worktree for the model to search ([what the model sees of the log](ci-fix-logs.md)); it
  reads no artifacts of the build. The model has no `az` and no Azure DevOps credentials, and
  its prompt says so. The round asks again on an error, or while the timeline names no failed
  task's log, up to 5 times over 10 minutes, and says which it read ("read the failed build's
  log"). Unlike a GitHub Actions job, a build isn't re-run for its host's reasons: a failure
  goes to the model.
- A build validation that didn't run on the head is CI that didn't start, as on GitHub
  ([When a pull request's CI doesn't start](ci-start.md)): at once when Azure DevOps couldn't
  queue its build (`broken`), when its last build's result expired, or when it is queued only
  by hand; and when no build of it was queued 10 minutes after the step first saw the head.
  The step's card and the boss's feed name each such build and why. The step queues them again
  (`az repos pr policy queue`, by their evaluations), without a commit, at most twice in a row
  on a head; then it waits for you. **Run CI again** queues them at once.
- A pull request no build validation applies to has no CI: as in a GitHub repository without
  workflows, the boss merges it only on the checks the folder's agent ran on the head merged
  with its base, when the folder lets it
  (`proofkin share pull-requests <folder> --merge-without-ci`,
  [Repositories without CI](lifecycle.md#repositories-without-ci), #1153).
- Once the pull request merged, the step reads its blocking build validations' builds
  (`az repos pr policy list`, then `az pipelines build show` for each) and records them in its
  signed evidence as the merged head's CI checks
  ([The builds in a merged pull request's evidence](azure-devops.md#the-builds-in-a-merged-pull-requests-evidence)).

## The boss's merge

The boss merges a ready pull request on Azure Repos with the account its owner connected the
repository to: it checks that the pull request is active, at the ready head, from the step's
branch, not a draft, mergeable and without an open thread, and that every blocking branch
policy passed, each build validation on a build of the head. It asks again while one still
evaluates it, as long as it waits for checks on GitHub, and leaves the pull request to its owner
once one rejected it, or when they didn't pass in time. In the merge queue, the pull request is
behind when its base branch moved on from the commit its builds merged it with (without CI: the
one the folder's checks ran on). It then completes the pull request at that head with the
first merge type the branch's **Limit merge types** policy allows (a merge commit without such
a policy; when it allows none, the boss leaves the merge to its owner and says why), which
Azure DevOps refuses if the head moved; it never bypasses a policy. Its merge
record, and its comment on the pull request, name the Azure DevOps account. It never completes
on its own a pull request that changes `.proofkin/`: it reads the files the ready head changes
first, and leaves such a pull request to its owner
([The boss's merge](azure-devops.md#the-bosss-merge)).

With the same account, the boss also
([The boss's merge queue and fallbacks](azure-devops.md#the-bosss-merge-queue-and-fallbacks)):

- tests ready pull requests together on a batch branch, `proofkin/queue/<n>`, of merge commits
  Azure DevOps makes (its merges API, through `az devops invoke`; then its refs API makes the
  branch), runs the pipeline of each required build validation of the base branch there
  (`az pipelines build queue`, `az pipelines build show`), and completes them in order once the
  builds pass;
- merges the base into a queued pull request's branch when its agent doesn't (a merge commit
  Azure DevOps makes, the branch moved to it from the ready head only);
- follows and merges a pull request whose folder's agent is gone, once its policies pass on a
  head that contains the signed work (Azure DevOps' commit diff, `diffs/commits`);
- reviews the threads a round declined, with a diff it makes from the files the commit diff
  names and their text before and after (its items API), compared by `git diff`.

## Connect a repository

[Connect a repository](connect-repository.md) takes Azure DevOps repositories: it connects one
to an az login account or an Azure DevOps token, clones it on your digital workers and takes it
through the same stages as a GitHub repository. Its CI stage finds the repository's Azure
Pipelines: its pipeline YAML, and the pipelines az lists for it. On a default branch without a
build validation, it offers a starter pipeline that runs the folder's checks, and adds it on
your OK: Git's pushes API commits its YAML, `az pipelines create` makes the pipeline and
`az repos policy build create` its build validation
([A starter pipeline](azure-devops.md#a-starter-pipeline-for-a-branch-without-build-validation)).

## Not yet

- Copilot reviews only GitHub's pull requests.
- New repository and From an idea's **A new repository** make GitHub repositories only.
