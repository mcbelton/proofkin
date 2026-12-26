# When a pull request's CI doesn't start

A pull request step waits for its head's CI before it calls the pull request ready to merge.
Sometimes GitHub never starts that CI: during a GitHub Actions incident a workflow run can
end in `startup_failure` before any job runs. Such a run leaves no check on the head, which
looks exactly like CI that hasn't started yet, and GitHub won't re-run it. Proofkin tells the
two apart and starts CI again with an empty commit (#1367).

## How the step tells

While GitHub reports no CI check on the head, the step reads the head's check suites
(`GET /repos/{owner}/{repo}/commits/{sha}/check-suites`). CI didn't start when:

- a GitHub Actions suite on the head ended in `startup_failure`, or
- 10 minutes after the step first saw the head, no GitHub Actions suite appeared on it, and
  the repository has workflows in `.github/workflows`. A repository without workflows has no
  CI to start: the step says so after 30 minutes, as before.

The step's card and the boss's feed then say so: which workflow, which commit and a link to
the run (only the commit when the account's token can't read the repository's Actions runs),
for example **CI didn't start on `9834022`: the `ci` workflow's run ended in
startup_failure (https://github.com/acme/app/actions/runs/47899859233)**. If GitHub's status
page (githubstatus.com) reports an open incident for Actions, they name it too.

The boss watching a pull request without a peer reads the same check suites and says the
same, but nobody holds the branch there to start CI again: push a commit to it yourself.

## Starting CI again

The agent that holds the branch (the step's folder agent) pushes one empty commit, with the
head's tree and a message that says why, so GitHub sends the pull request a new event and
starts its CI. The feed says it pushed it. Then the step waits for checks to start on the new
head, as after any push.

- **On its own**, only once GitHub's status page reports Actions operational with no open
  incident. While it doesn't, the card says it waits for that. If the status page can't be
  read, the step doesn't push on its own: the card says it couldn't read the page, and it
  tries again at each poll. A GitHub Enterprise Server host has no status page Proofkin reads,
  so there the step doesn't wait for one.
- **At most twice in a row.** The step counts the empty commits it pushed on the heads they
  made: if CI doesn't start on the second either, it pushes no more and waits for you,
  saying so. A push of any other commit (yours, or a review or CI round's) starts the count
  again. The count outlives a restart of the folder's agent, such as an upgrade's (#2898):
  the step, sent again, counts the empty commits at the head of the pull request's branch, so
  one that waited for you still waits. Until it can read them back, it starts no CI on its
  own and says why; it reads them again at its next look.
- **Run CI again** on the step's card, or `POST /api/pr/run-ci` with `{"pr": "1363"}` (a
  number or the pull request's URL), pushes the empty commit at once, whatever the status
  page says and however many the step pushed. It counts as one of the two.
  The step must have confirmed that CI didn't start. Otherwise the API returns `409`
  and says why. If CI ran and failed and the step needs a person, use **Try another
  round** instead. If CI starts between your request and the step's next look, the
  step reports that in its progress and pushes nothing.

None of this is a CI failure: no CI fix round runs and no attempt is spent.

## On Azure Repos

On Azure Repos, a pull request's CI is its blocking build validations (see
[Azure Repos](azure-repos.md#azure-pipelines)). A build validation didn't run on the head when
Azure DevOps couldn't queue its build (`broken`), when its last build's result expired, or when
it is queued only by hand, said at once; or when no build of it was queued 10 minutes after
the step first saw the head. The card and the feed name each one and why, for example **CI
didn't start on `9834022`: Azure Pipelines didn't run its build validation `Build (CI)` (its
last build's result expired)**. The step queues them again
(`az repos pr policy queue`, by their evaluations), without a commit, and gives what it queued
the same 10 minutes to start, at most twice in a row on a head, and
**Run CI again** queues them at once. A queue leaves no commit, so the step notes how many it
queued on the head in the folder's clone (`refs/notes/proofkin-ci-queued`), for each pull
request with that head apart: a restart of the
folder's agent doesn't start the count again. Azure DevOps has no status page Proofkin reads, so the
step doesn't wait for one.
