# Azure Repos

Pull request steps work the same way on Azure Repos as on GitHub (issue #1396, part 2). A
folder's linked repository is on Azure Repos when its remote is: `https://dev.azure.com/<org>/
<project>/_git/<repo>`, an organization's `https://<org>.visualstudio.com/...`, or their ssh
forms (see [Repository accounts](repository-accounts.md)). Its account is the one the folder's
owner connected the repository to: an `az login` account or an Azure DevOps token. Everything
goes through the Azure CLI (`az repos`, and `az devops invoke` for Azure DevOps' REST API where
`az repos` has no command), with its `azure-devops` extension. [Azure DevOps](azure-devops.md)
says which permissions that account needs.

## A pull request step

The folder's agent does what it does on GitHub:

- It pushes the task branch with the repository's account: git gets the token as an HTTP
  header, never in a URL or the clone's configuration.
- It opens the pull request (`az repos pr create`) from the task branch into the repository's
  branch, with the step's title and description (who asked, the sign-offs, the commit's
  proof), as a draft if the step says so. An earlier try's pull request from the same commit
  (`az repos pr list`) is followed instead of opening another. Azure DevOps keeps 4000
  characters of a description: a longer one is cut, and says so.
- It asks the step's reviewers (`az repos pr reviewer add`), and follows the pull request
  (`az repos pr show`) until it completes or is abandoned: GitHub's `MERGED` and `CLOSED`.
- It merges the base in when Azure DevOps reports conflicts, and marks a draft ready
  (`az repos pr update --draft false`). Its maintenance comments are threads closed at once, so
  they leave nothing to resolve.

The titles, descriptions and comments Proofkin writes reach az in files (`--title=@<file>`,
`--in-file`), never on its command line.

## Review rounds

A review round works as it does on GitHub. It reads the pull request's comment threads
(`az devops invoke`, Azure DevOps' `pullRequestThreads`): an active thread with a person's
comment is a review thread, on the file and line it was left on; Azure DevOps' own threads,
such as votes and pushes, aren't. Like on GitHub, a round acts only on the threads of the people
chosen for it; on Azure Repos the folder's owner names them by their Azure DevOps user names
(`proofkin share pull-requests app --review-from ada@example.com`), and threads with anyone
else's comments wait for a person. It answers each thread in the thread, marked as Proofkin's
own reply, resolves a thread it fixed (status `fixed`), and leaves one it declined active for a
person: the next round doesn't answer it again, and the boss doesn't merge while it is open.

## Branch policies

Once Azure DevOps can merge the pull request, the step reads its branch policies' evaluations
(`az repos pr policy list`): required reviewers, a minimum number of reviewers, build
validation and the rest. Only blocking policies count, as when Azure DevOps completes a pull
request; optional, disabled and not applicable ones hold nothing.

- While a blocking policy still evaluates the pull request (a build queued or running, a build
  whose result expired, a reviewer yet to approve), the step waits for Azure DevOps' branch
  policies to pass, and doesn't report it ready to merge.
- Once one rejected it (a failed build, a reviewer who rejected it), the step waits for a
  person, who fixes what it rejected or changes their vote.

## The boss's merge

The boss merges a ready pull request on Azure Repos with the account its owner connected the
repository to: it checks that the pull request is active, at the ready head, from the step's
branch, not a draft, mergeable and without an open thread, and that every blocking branch
policy passed. It asks again while one still evaluates it, as long as it waits for checks on
GitHub, and leaves the pull request to its owner once one rejected it, or when they didn't
pass in time. It then completes the pull request at that head with a merge commit, which Azure
DevOps refuses if the head moved; it never bypasses a policy. Its merge record, and its comment
on the pull request, name the Azure DevOps account.

## Not yet

- Azure Pipelines come in part 3. Until then a repository on Azure Repos counts as one without
  CI: the boss merges only on the checks the folder's agent ran on the head merged with its base
  ([Repositories without CI](../README.md#repositories-without-ci), #1153), once the branch
  policies, build validation among them, pass. A failed build waits for a person: the rounds
  that fix a failed check come with Azure Pipelines.
- The boss builds merge-queue batches, follows a pull request whose peer is gone, and reviews
  declined comments only on GitHub. Copilot reviews only GitHub's pull requests.
- A step's `reviewers=` takes GitHub logins and peers: name Azure DevOps reviewers whose threads
  the rounds act on with `--review-from`.
- [Connect a repository](connect-repository.md) takes Azure DevOps repositories: it connects
  one to an az login account or an Azure DevOps token, clones it on your digital workers and
  takes it through the same stages as a GitHub repository.
