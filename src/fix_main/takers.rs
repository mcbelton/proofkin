//! Which of the owner's agents acts on a `P0` issue (#2347). The owner's agents share the
//! owner's GitHub account, and each boss that links a repository looks at its `P0` issues, so
//! the comment that takes an issue ends with a hidden marker naming the agent by its endpoint
//! id ([`marker`]). Before an agent takes an issue, it reads the issue's comments:
//!
//! - **Taken by another agent**: it leaves the issue to that agent, keeping who took it
//!   ([`TakenByOther`]), while that agent acts on it. It posts no take comment there, nor a
//!   second one on an issue it took itself, also once its own marker can't be read.
//! - **Still acting**: the agent that took an open issue refreshes its marker every
//!   [`REFRESH`], so the others see it still acts on it, while its plan runs for hours too.
//! - **What it found**: the marker also says what the agent that took the issue found (`real`,
//!   `flaky` or `urgent`), once it knows, from its next refresh on. An agent that left the issue
//!   reads its comments at each look until it knows (see [`Intake::follow`]): once a **Real**
//!   verdict comment or a marker says the issue is real, it holds the repository's merges too,
//!   as the agent that took it does (#2435, see [`super::hold`]).
//! - **Taken over**: an agent that hasn't acted on the issue for [`TAKE_OVER_AFTER`] (it
//!   stopped, or Fix main first is off there) may be taken over by another, whose take comment
//!   says so. The one taken over sees it at its next refresh, and leaves the issue to the new one,
//!   still holding merges if it found the issue real.
//! - **At the same moment**: agents that take an issue at once each read its comments again.
//!   The first take holds it ([`holder`]); the others delete their take comment and leave it for
//!   an hour at least, and their feed and audit log don't say they took it.
//! - **Before acting**: GitHub's lists of comments may lag behind a comment just posted, so
//!   agents that took an issue at once may each read their own take holding it. Each reads the
//!   comments again right before each act it can't take back (re-running the failed jobs, the
//!   verdict comment, a plan's start, see [`Intake::still_holds`]) and when it refreshes its
//!   marker: one whose take lost the race ([`lost`]) deletes its take comment then, and leaves
//!   the issue to the other.
//! - **Taken before the markers**: an older release's take comment has no marker, and its
//!   `fix-main.json` no take comment's id, so the others would find the issue free. Its agent
//!   reads the comments at its next look all the same and, unless another agent holds the issue,
//!   adds its marker once: to that take comment, else in a take comment it posts
//!   ([`Intake::mark`]).
//!
//! Only comments of the account this agent comments with count: anyone may comment on the issues
//! of a public repository.

use std::time::Duration;

use anyhow::Result;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::github::{Comment, OpenIssue};
use super::{Intake, REAL, TAKE_OVER_AFTER, Taken, Verdict, key, now_ms, will_do};
use crate::audit::FixMainEvent;

/// How a take comment starts; a take-over's goes on with " over".
const TOOK: &str = "Proofkin's boss took this issue";

/// How the marker line ending a take comment starts: the endpoint id of the agent that took the
/// issue follows, then when it last acted on it (Unix milliseconds), so each refresh changes it,
/// then what it found the issue to be, once it knows.
const MARKER: &str = "<!-- proofkin-fix-main-taken-by: ";

/// How often the agent that took an open issue refreshes its marker: well within
/// [`TAKE_OVER_AFTER`], with looks every [`super::TICK`] and plans drafted between them.
const REFRESH: Duration = Duration::from_secs(TAKE_OVER_AFTER.as_secs() / 3);

/// How much sooner than [`TAKE_OVER_AFTER`] after the last act of the agent that holds an issue
/// GitHub may date the take that takes it over (see [`holder`]): the clock of the agent that
/// takes it over may run ahead of GitHub's.
const SKEW: Duration = Duration::from_secs(5 * 60);

/// An open `P0` issue another agent of the owner took, as its take comment says: this agent
/// leaves it to that one while it acts on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakenByOther {
    /// The agent that took it, by its endpoint id.
    pub by: EndpointId,
    /// When it last acted on the issue, as GitHub dates its take comment (Unix milliseconds).
    pub acted_ms: u64,
    /// What the triage found, once a verdict comment or a marker said it (see [`found`]): a
    /// real break holds this agent's merges too (see [`super::hold`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// The issue's page, for the Health card.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
}

/// A take comment: one that ends with a marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mark {
    pub(super) comment: u64,
    body: String,
    /// The agent its marker names.
    by: EndpointId,
    /// When GitHub says it was posted, and last changed (Unix milliseconds).
    created_ms: u64,
    pub(super) updated_ms: u64,
}

/// Who acts on an issue, for this agent (see [`claim`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Claim {
    /// No agent: this one takes it.
    Free,
    /// This agent, with this take comment.
    Mine(Mark),
    /// Another agent, which acted on it within [`TAKE_OVER_AFTER`]: it is left to that one.
    Other(TakenByOther),
    /// Another agent, which hasn't acted on it for [`TAKE_OVER_AFTER`]: this one takes it over.
    Idle(TakenByOther),
}

fn ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The marker line of a take comment of agent `me`, which acted on the issue at `now_ms`, and
/// found it `verdict`, once it knows.
fn marker(me: &EndpointId, now_ms: u64, verdict: Option<Verdict>) -> String {
    let found = verdict.map(|v| format!(" {}", word(v))).unwrap_or_default();
    format!("{MARKER}{me} {now_ms}{found} -->")
}

/// A verdict as a marker says it: its name in `fix-main.json`.
fn word(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Real => "real",
        Verdict::Flaky => "flaky",
        Verdict::Urgent => "urgent",
        Verdict::Recovered => "recovered",
        Verdict::GithubFailure => "github_failure",
    }
}

/// The agent the marker line that ends comment `body` names, if it ends with one, and what that
/// agent's triage found, once the marker says it.
fn marked(body: &str) -> Option<(EndpointId, Option<Verdict>)> {
    let last = body.lines().rev().find(|line| !line.trim().is_empty())?;
    let named = last.trim().strip_prefix(MARKER)?.strip_suffix("-->")?;
    let mut words = named.split_whitespace();
    let by = words.next()?.parse().ok()?;
    // When it last acted comes first.
    let found = words.nth(1).and_then(|said| {
        [
            Verdict::Real,
            Verdict::Flaky,
            Verdict::Urgent,
            Verdict::Recovered,
            Verdict::GithubFailure,
        ]
        .into_iter()
        .find(|verdict| word(*verdict) == said)
    });
    Some((by, found))
}

/// The agent the marker line that ends comment `body` names, if it ends with one.
fn taker(body: &str) -> Option<EndpointId> {
    marked(body).map(|(by, _)| by)
}

/// What the triage of an issue found, as its `comments` (oldest first) of `login`, the account
/// this agent comments with, say: real once a verdict comment says **Real** or a marker says
/// `real`, whichever agent posted it, since a real break stays one while its issue is open;
/// else what the last marker that says what its agent found says. None while none says.
fn found(comments: &[Comment], login: &str) -> Option<Verdict> {
    let mut said = None;
    for comment in comments
        .iter()
        .filter(|comment| comment.author.eq_ignore_ascii_case(login))
    {
        let marked = marked(&comment.body).and_then(|(_, found)| found);
        if comment.body.trim_start().starts_with(REAL) || marked == Some(Verdict::Real) {
            return Some(Verdict::Real);
        }
        said = marked.or(said);
    }
    said
}

/// Take comment `body` with marker line `marker` in place of its own.
fn remarked(body: &str, marker: &str) -> String {
    let text = body
        .trim_end()
        .rsplit_once('\n')
        .map_or("", |(text, _)| text)
        .trim_end();
    format!("{text}\n\n{marker}")
}

/// The take comments among `comments`, oldest first: those of `login`, the account this agent
/// comments with, that end with a marker. A comment GitHub doesn't date counts as changed at
/// `now_ms`.
fn marks(comments: Vec<Comment>, login: &str, now_ms: u64) -> Vec<Mark> {
    comments
        .into_iter()
        .filter(|comment| comment.author.eq_ignore_ascii_case(login))
        .filter_map(|comment| {
            let created_ms = comment.created_ms.unwrap_or(now_ms);
            Some(Mark {
                by: taker(&comment.body)?,
                comment: comment.id,
                body: comment.body,
                created_ms,
                updated_ms: comment.updated_ms.unwrap_or(now_ms).max(created_ms),
            })
        })
        .collect()
}

/// The take that holds the issue whose take comments are `marks` (oldest first), if any. The
/// first holds it, until a take of another agent that GitHub dates [`TAKE_OVER_AFTER`] (less
/// [`SKEW`]) after the holder's last act takes it over. Another agent's take dated sooner lost a
/// race or came too soon, and holds nothing; a later take of the holder's counts as its act.
fn holder(marks: &[Mark]) -> Option<Mark> {
    let after = ms(TAKE_OVER_AFTER).saturating_sub(ms(SKEW));
    marks.iter().fold(None, |held, mark| match held {
        None => Some(mark.clone()),
        Some(held) if held.by == mark.by => Some(Mark {
            updated_ms: held.updated_ms.max(mark.updated_ms),
            ..mark.clone()
        }),
        Some(held) if mark.created_ms >= held.updated_ms.saturating_add(after) => {
            Some(mark.clone())
        }
        held => held,
    })
}

/// Who acts on the issue whose take comments are `marks`, for agent `me` at `now_ms`.
fn claim(marks: &[Mark], me: &EndpointId, now_ms: u64) -> Claim {
    let Some(held) = holder(marks) else {
        return Claim::Free;
    };
    if held.by == *me {
        return Claim::Mine(held);
    }
    let other = TakenByOther {
        by: held.by,
        acted_ms: held.updated_ms,
        verdict: None,
        url: String::new(),
    };
    if now_ms.saturating_sub(held.updated_ms) >= ms(TAKE_OVER_AFTER) {
        Claim::Idle(other)
    } else {
        Claim::Other(other)
    }
}

/// Whether take comment `comment` of agent `me` lost a race to another agent's take, as the take
/// comments `marks` (oldest first) say: it still names `me`, and another agent's take held the
/// issue when it was posted, so it never held it. One that `marks` miss lost too: GitHub's lists
/// may lag behind a comment just posted, while one that held the issue until another agent took
/// it over is an hour old at least.
fn lost(marks: &[Mark], comment: u64, me: &EndpointId) -> bool {
    match marks.iter().position(|mark| mark.comment == comment) {
        Some(at) => marks[at].by == *me && holder(&marks[..=at]).is_some_and(|held| held.by != *me),
        None => true,
    }
}

/// Whether `taken` was taken before the markers: its take comment is posted, and its id unknown.
fn unmarked(taken: &Taken) -> bool {
    taken.commented && taken.comment.is_none()
}

impl Intake<'_> {
    /// Who acts on issue `number` of `repo`, as its comments say now; another agent comes with
    /// what the issue's triage found, once the comments say it (see [`found`]).
    pub(super) async fn claim(&self, repo: &str, number: u64) -> Result<Claim> {
        let comments = self.gh.comments(repo, number).await?;
        Ok(self.claim_of(&comments).0)
    }

    /// Who acts on the issue whose comments are `comments`, as [`Intake::claim`] says, and its
    /// take comments (see [`marks`]).
    fn claim_of(&self, comments: &[Comment]) -> (Claim, Vec<Mark>) {
        let now = now_ms();
        let login = self.gh.login();
        let verdict = found(comments, login);
        let marks = marks(comments.to_vec(), login, now);
        let said = match claim(&marks, &self.me, now) {
            Claim::Other(other) => Claim::Other(TakenByOther { verdict, ..other }),
            Claim::Idle(other) => Claim::Idle(TakenByOther { verdict, ..other }),
            said => said,
        };
        (said, marks)
    }

    /// Whether this agent leaves issue `number` of `repo` to the agent that took it, which had
    /// acted on it within [`TAKE_OVER_AFTER`] at the last look: it doesn't ask GitHub again
    /// before who acts on it (see [`Intake::follow`]).
    pub(super) fn left(&self, repo: &str, number: u64) -> bool {
        self.state
            .repos
            .get(&key(repo))
            .and_then(|issues| issues.others.get(&number))
            .is_some_and(|other| now_ms().saturating_sub(other.acted_ms) < ms(TAKE_OVER_AFTER))
    }

    /// Reads issue `issue` of `repo`, which this agent leaves to the agent that took it (see
    /// [`Intake::left`]), at each look until it knows what that agent's triage found, as its
    /// **Real** comment or its refreshed marker says (see [`found`]): once the issue is real,
    /// this agent holds the merges of `repo` too (see [`super::hold`]), and the feed hears it
    /// once.
    pub(super) async fn follow(&mut self, repo: &str, issue: &OpenIssue) -> Result<()> {
        let unknown = self
            .state
            .repos
            .get(&key(repo))
            .and_then(|issues| issues.others.get(&issue.number))
            .is_some_and(|other| other.verdict.is_none());
        if !unknown {
            return Ok(());
        }
        let (Claim::Other(read) | Claim::Idle(read)) = self.claim(repo, issue.number).await? else {
            return Ok(());
        };
        let Some(verdict) = read.verdict else {
            return Ok(());
        };
        let Some(other) = self
            .state
            .repos
            .get_mut(&key(repo))
            .and_then(|issues| issues.others.get_mut(&issue.number))
        else {
            return Ok(());
        };
        other.verdict = Some(verdict);
        other.url.clone_from(&issue.url);
        let by = other.by;
        self.save()?;
        if verdict == Verdict::Real {
            let title = crate::runs::one_line(&issue.title);
            let said = format!("{repo}#{} ({title})", issue.number);
            self.tell_held(repo, &said, &self.name_of(&by));
        }
        Ok(())
    }

    /// Leaves issue `number` of `repo`, titled `title`, whose page is `url`, to `other`, which
    /// took it, `first` when its take came before this agent's (see [`lost`]): this agent keeps
    /// who, and what the issue's triage found as far as it knows, and forgets what it took of it.
    /// The feed hears it once, and once the issue is known real: this agent holds the merges of
    /// `repo` too (see [`super::hold`]).
    pub(super) fn leave(
        &mut self,
        repo: &str,
        number: u64,
        title: &str,
        url: &str,
        other: TakenByOther,
        first: bool,
    ) -> Result<()> {
        let issues = self.state.repos.entry(key(repo)).or_default();
        let was = issues.issues.remove(&number);
        let before = issues.others.remove(&number);
        // A real break stays one while its issue is open, whoever found it.
        let verdict = other
            .verdict
            .or(was.as_ref().and_then(|taken| taken.verdict))
            .or(before.as_ref().and_then(|before| before.verdict));
        let other = TakenByOther {
            verdict,
            url: url.to_owned(),
            ..other
        };
        issues.others.insert(number, other.clone());
        self.save()?;
        let issue = format!("{repo}#{number} ({})", crate::runs::one_line(title));
        let name = self.name_of(&other.by);
        let known = before.as_ref().and_then(|before| before.verdict);
        let leaving =
            format!("Fix main first: leaving P0 issue {issue} to {name}, which took it first");
        let text = match was {
            // It acted on the issue until the other took it over, or until it read that the
            // other's take came first.
            Some(taken) if taken.acted_ms.is_some() => {
                let plan = taken.plan.map_or_else(String::new, |plan| {
                    let which = if plan.followed {
                        "works on the issue"
                    } else {
                        "it started for the issue"
                    };
                    format!(
                        "; plan {}, which {which}, goes on until you stop it",
                        plan.plan
                    )
                });
                Some(if first {
                    format!("{leaving}{plan}")
                } else {
                    format!(
                        "Fix main first: {name} took P0 issue {issue} over, so this agent no \
                         longer acts on it{plan}"
                    )
                })
            }
            None if before.is_some_and(|before| before.by == other.by) => None,
            _ => Some(leaving),
        };
        if let Some(text) = text {
            self.boss.tell("info", &text);
        }
        if verdict == Some(Verdict::Real) && known != Some(Verdict::Real) {
            self.tell_held(repo, &issue, &name);
        }
        Ok(())
    }

    /// Says in the feed that issue `issue` of `repo`, which agent `name` acts on, is a real break
    /// of main: this agent holds the merges of `repo` too, until the issue closes.
    fn tell_held(&self, repo: &str, issue: &str, name: &str) {
        self.boss.tell(
            "info",
            &format!(
                "Fix main first: P0 issue {issue}, which {name} acts on, is a real break of main, \
                 so this agent merges no other pull request of {repo} until it closes"
            ),
        );
    }

    /// The name of agent `id` on this agent's allowlist, else its short endpoint id.
    fn name_of(&self, id: &EndpointId) -> String {
        self.profile
            .trust()
            .ok()
            .and_then(|trust| trust.get(id).map(|peer| peer.name.clone()))
            .unwrap_or_else(|| format!("agent {}", id.fmt_short()))
    }

    /// Posts the comment that this agent took issue `number` of `repo`, or took it over from
    /// `over`, with what it will do and its marker. Then it reads the comments again: when
    /// another agent took the issue first, it deletes its comment and leaves the issue to that
    /// one, for an hour at least; else its take holds, and the feed and the audit log say so,
    /// unless they said it when the agent took the issue before the markers (see
    /// [`Intake::mark`]).
    pub(super) async fn post_take(
        &mut self,
        repo: &str,
        number: u64,
        over: Option<TakenByOther>,
    ) -> Result<()> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(());
        };
        let now = now_ms();
        let said = match &over {
            None => format!("{TOOK} (Fix main first)"),
            Some(other) => format!(
                "{TOOK} over (Fix main first) from agent `{}`, which hadn't acted on it for {}",
                other.by.fmt_short(),
                idle_words(other, now)
            ),
        };
        let line = marker(&self.me, now, taken.verdict);
        let body = format!("{said}: {}\n\n{line}", will_do(&taken));
        let comment = self.gh.post_comment(repo, number, &body).await?;
        self.change(repo, number, |t| {
            t.commented = true;
            t.comment = Some(comment);
        })?;
        match self.claim(repo, number).await? {
            Claim::Other(other) | Claim::Idle(other) => {
                // Also when GitHub dates this take too soon to take the issue over, as when
                // this agent's clock runs ahead: it doesn't try again within the hour.
                let other = TakenByOther {
                    acted_ms: other.acted_ms.max(now),
                    ..other
                };
                self.leave(repo, number, &taken.title, &taken.url, other, false)?;
                self.gh.delete_comment(repo, comment).await
            }
            Claim::Mine(_) | Claim::Free => {
                self.change(repo, number, |t| t.acted_ms = Some(now))?;
                if over.is_some() || !unmarked(&taken) {
                    self.announce(repo, number, over.as_ref(), now);
                }
                Ok(())
            }
        }
    }

    /// Says in the feed and the audit log that this agent took issue `number` of `repo`, or
    /// took it over at `now_ms` from `over`.
    fn announce(&self, repo: &str, number: u64, over: Option<&TakenByOther>, now_ms: u64) {
        let Some(taken) = self.taken(repo, number) else {
            return;
        };
        let issue = format!("{repo}#{number} ({})", crate::runs::one_line(&taken.title));
        let will = will_do(&taken);
        let text = match over {
            None => format!("Fix main first: took P0 issue {issue}: {will}"),
            Some(other) => format!(
                "Fix main first: took P0 issue {issue} over from {}, which hadn't acted on it for \
                 {}: {will}",
                self.name_of(&other.by),
                idle_words(other, now_ms)
            ),
        };
        self.boss.tell("info", &text);
        self.audit(FixMainEvent::Taken, repo, number, None);
    }

    /// Whether this agent acts on taken issue `number` of `repo` now. While the issue is open, it
    /// posts its take comment if it couldn't before, marks one taken before the markers (see
    /// [`Intake::mark`]), and refreshes its marker every [`REFRESH`], which says what it found
    /// the issue to be once it knows. False once another agent holds the issue: it is left to
    /// that one, and this agent's take comment is deleted if it lost a race (see [`lost`]).
    pub(super) async fn holds(&mut self, repo: &str, number: u64) -> Result<bool> {
        self.hold(repo, number, false).await
    }

    /// [`Intake::holds`], right before this agent does what it can't take back for taken issue
    /// `number` of `repo`: re-running the failed jobs, the verdict comment, a plan's start. It
    /// reads the issue's comments again however lately it did, also once the issue closed or
    /// lost its `P0`: of agents whose takes GitHub listed late, only the one that holds the issue
    /// acts.
    pub(super) async fn still_holds(&mut self, repo: &str, number: u64) -> Result<bool> {
        self.hold(repo, number, true).await
    }

    /// [`Intake::holds`], or [`Intake::still_holds`] when `acting`.
    async fn hold(&mut self, repo: &str, number: u64, acting: bool) -> Result<bool> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(false);
        };
        let due = taken
            .acted_ms
            .is_none_or(|at| now_ms().saturating_sub(at) >= ms(REFRESH));
        // A closed issue needs no one, and a take this agent showed lately needs no refresh;
        // but before acting, this agent reads who holds the issue all the same.
        let quiet = !taken.open || (taken.commented && !due);
        if quiet && !acting {
            return Ok(true);
        }
        let now = now_ms();
        let comments = self.gh.comments(repo, number).await?;
        let (claim, marks) = self.claim_of(&comments);
        let lost = taken.comment.filter(|own| lost(&marks, *own, &self.me));
        match claim {
            Claim::Other(other) => self.lose(repo, number, &taken, other, lost).await?,
            _ if quiet => {}
            // The agent that took the issue over from this one went idle too, or the one whose
            // take this one's lost to.
            Claim::Idle(other) => {
                if let Some(comment) = lost {
                    self.delete(repo, comment).await?;
                }
                self.post_take(repo, number, Some(other)).await?;
            }
            Claim::Free if !taken.commented => self.post_take(repo, number, None).await?,
            Claim::Free if unmarked(&taken) => {
                self.mark(repo, number, &taken, &comments, now).await?;
            }
            // Its marker can't be read any more: it goes on, posting no second take comment.
            Claim::Free => self.change(repo, number, |t| t.acted_ms = Some(now))?,
            Claim::Mine(mark) => {
                if taken.commented {
                    let line = marker(&self.me, now, taken.verdict);
                    let body = remarked(&mark.body, &line);
                    self.gh.edit_comment(repo, mark.comment, &body).await?;
                }
                self.change(repo, number, |t| {
                    t.commented = true;
                    t.comment = Some(mark.comment);
                    t.acted_ms = Some(now);
                })?;
                if taken.acted_ms.is_none() && !unmarked(&taken) {
                    // Its take comment was posted, but not kept here, or not read again since:
                    // its take holds only now.
                    self.announce(repo, number, None, now);
                }
            }
        }
        Ok(self.taken(repo, number).is_some())
    }

    /// Leaves taken issue `number` of `repo` to `other`, which holds it (see [`Intake::leave`]).
    /// This agent's take comment `lost`, which lost a race to that agent's take (see [`lost`]),
    /// is deleted first: one take comment stays.
    async fn lose(
        &mut self,
        repo: &str,
        number: u64,
        taken: &Taken,
        other: TakenByOther,
        lost: Option<u64>,
    ) -> Result<()> {
        if let Some(comment) = lost {
            self.delete(repo, comment).await?;
        }
        self.leave(
            repo,
            number,
            &taken.title,
            &taken.url,
            other,
            lost.is_some(),
        )
    }

    /// Deletes comment `id` of `repo`'s issues, this agent's take comment: one gone already is
    /// as good.
    async fn delete(&self, repo: &str, id: u64) -> Result<()> {
        match self.gh.delete_comment(repo, id).await {
            Err(e) if !format!("{e:#}").contains("(HTTP 404)") => Err(e),
            _ => Ok(()),
        }
    }

    /// Marks the take of issue `number` of `repo`, `taken` before the markers, which no other
    /// agent holds, as its `comments` say: this agent's marker ends its take comment, the first
    /// of its account that has none, else a take comment it posts (see [`Intake::post_take`]).
    /// The feed and the audit log said the take when the agent took the issue.
    async fn mark(
        &mut self,
        repo: &str,
        number: u64,
        taken: &Taken,
        comments: &[Comment],
        now: u64,
    ) -> Result<()> {
        let login = self.gh.login();
        let took = comments.iter().find(|comment| {
            comment.author.eq_ignore_ascii_case(login)
                && comment.body.trim_start().starts_with(TOOK)
                && taker(&comment.body).is_none()
        });
        let Some(took) = took else {
            return self.post_take(repo, number, None).await;
        };
        let line = marker(&self.me, now, taken.verdict);
        let body = format!("{}\n\n{line}", took.body.trim_end());
        self.gh.edit_comment(repo, took.id, &body).await?;
        self.change(repo, number, |t| {
            t.comment = Some(took.id);
            t.acted_ms = Some(now);
        })
    }
}

/// How long `other` hadn't acted on an issue at `now_ms`, in words.
fn idle_words(other: &TakenByOther, now_ms: u64) -> String {
    crate::pulls::duration_words(Duration::from_millis(now_ms.saturating_sub(other.acted_ms)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60 * 1000;

    fn agent() -> EndpointId {
        iroh::SecretKey::generate().public()
    }

    fn mark(comment: u64, by: EndpointId, created_min: u64, updated_min: u64) -> Mark {
        Mark {
            comment,
            body: format!(
                "Proofkin's boss took this issue\n\n{}",
                marker(&by, 1, None)
            ),
            by,
            created_ms: created_min * MINUTE,
            updated_ms: updated_min * MINUTE,
        }
    }

    /// Issue #2347: two agents that take an issue at the same moment agree the first take holds
    /// it, while its agent keeps acting on it. Another agent's take dated an hour after the
    /// holder's last act takes it over, and the one before it may take it back an hour after
    /// that agent's last act.
    #[test]
    fn the_first_take_holds_an_issue_until_its_agent_is_idle_for_an_hour() {
        let (first, second, me) = (agent(), agent(), agent());
        let race = [mark(1, first, 0, 40), mark(2, second, 0, 0)];
        assert_eq!(holder(&race).map(|m| m.comment), Some(1));
        assert_eq!(
            claim(&race, &second, 50 * MINUTE),
            Claim::Other(TakenByOther {
                by: first,
                acted_ms: 40 * MINUTE,
                verdict: None,
                url: String::new(),
            })
        );
        assert_eq!(
            claim(&race, &first, 50 * MINUTE),
            Claim::Mine(race[0].clone())
        );
        assert!(matches!(claim(&race, &me, 100 * MINUTE), Claim::Idle(_)));
        assert_eq!(claim(&[], &me, 0), Claim::Free);

        let over = [mark(1, first, 0, 40), mark(3, me, 100, 130)];
        assert_eq!(holder(&over).map(|m| m.by), Some(me));
        let back = [
            mark(1, first, 0, 40),
            mark(3, me, 100, 130),
            mark(4, first, 190, 190),
        ];
        assert_eq!(holder(&back).map(|m| m.comment), Some(4));
        let early = [mark(1, first, 0, 40), mark(3, me, 90, 90)];
        assert_eq!(holder(&early).map(|m| m.by), Some(first));
    }

    /// Issue #2347: a take comment counts only from the account this agent comments with, and
    /// when its last line is a marker naming an endpoint id; its refresh keeps its words. Issue
    /// #2435: once the agent knows what the issue is, its refreshed marker says so too. A marker
    /// that says `real`, or a **Real** verdict comment, of that account makes the issue real,
    /// whatever later markers say; another account's say nothing.
    #[test]
    fn only_a_marker_ending_a_comment_of_the_agents_own_account_counts() {
        let by = agent();
        let comment = |id: u64, author: &str, body: String| Comment {
            id,
            author: author.to_owned(),
            body,
            created_ms: Some(MINUTE),
            updated_ms: None,
        };
        let took = format!(
            "Proofkin's boss took this issue: it re-runs.\n\n{}",
            marker(&by, 9, None)
        );
        let comments = vec![
            comment(1, "mallory", took.clone()),
            comment(2, "Alice", format!("{took}\nThanks!")),
            comment(3, "alice", format!("{MARKER}not-an-id 9 -->")),
            comment(4, "Alice", took.clone()),
        ];
        assert_eq!(found(&comments, "alice"), None);
        let marked = marks(comments, "alice", 5 * MINUTE);
        assert_eq!(marked.len(), 1, "{marked:?}");
        assert_eq!((marked[0].comment, marked[0].by), (4, by));
        assert_eq!(
            (marked[0].created_ms, marked[0].updated_ms),
            (MINUTE, 5 * MINUTE)
        );
        let refreshed = remarked(&took, &marker(&by, 10, None));
        assert_eq!(
            refreshed,
            format!("Proofkin's boss took this issue: it re-runs.\n\n{MARKER}{by} 10 -->")
        );
        assert_eq!(taker(&refreshed), Some(by));

        let real = remarked(&took, &marker(&by, 11, Some(Verdict::Real)));
        assert_eq!(
            real,
            format!("Proofkin's boss took this issue: it re-runs.\n\n{MARKER}{by} 11 real -->")
        );
        assert_eq!(taker(&real), Some(by));
        let urgent = remarked(&took, &marker(&by, 12, Some(Verdict::Urgent)));
        let said = format!("{REAL}the re-run of the failed jobs of run 100 failed again");
        let verdict = |comments: Vec<(&str, &String)>| {
            let comments: Vec<Comment> = (1..)
                .zip(comments)
                .map(|(id, (author, body))| comment(id, author, body.clone()))
                .collect();
            found(&comments, "alice")
        };
        assert_eq!(verdict(vec![("alice", &urgent)]), Some(Verdict::Urgent));
        assert_eq!(
            verdict(vec![("Alice", &real), ("alice", &urgent)]),
            Some(Verdict::Real)
        );
        assert_eq!(
            verdict(vec![("alice", &refreshed), ("Alice", &said)]),
            Some(Verdict::Real)
        );
        assert_eq!(verdict(vec![("mallory", &real), ("mallory", &said)]), None);
    }
}
