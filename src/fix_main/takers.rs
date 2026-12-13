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
//! - **Taken over**: an agent that hasn't acted on the issue for [`TAKE_OVER_AFTER`] (it
//!   stopped, or Fix main first is off there) may be taken over by another, whose take comment
//!   says so. The one taken over sees it at its next refresh, and leaves the issue to the new one.
//! - **At the same moment**: agents that take an issue at once each read its comments again.
//!   The first take holds it ([`holder`]); the others delete their take comment and leave it for
//!   an hour at least, and their feed and audit log don't say they took it.
//!
//! Only comments of the account this agent comments with count: anyone may comment on the issues
//! of a public repository.

use std::time::Duration;

use anyhow::Result;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::github::Comment;
use super::{Intake, TAKE_OVER_AFTER, key, now_ms, will_do};
use crate::audit::FixMainEvent;

/// How the marker line ending a take comment starts: the endpoint id of the agent that took the
/// issue follows, then when it last acted on it (Unix milliseconds), so each refresh changes it.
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

/// The marker line of a take comment of agent `me`, which acted on the issue at `now_ms`.
fn marker(me: &EndpointId, now_ms: u64) -> String {
    format!("{MARKER}{me} {now_ms} -->")
}

/// The agent the marker line that ends comment `body` names, if it ends with one.
fn taker(body: &str) -> Option<EndpointId> {
    let last = body.lines().rev().find(|line| !line.trim().is_empty())?;
    let named = last.trim().strip_prefix(MARKER)?.strip_suffix("-->")?;
    named.split_whitespace().next()?.parse().ok()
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
    };
    if now_ms.saturating_sub(held.updated_ms) >= ms(TAKE_OVER_AFTER) {
        Claim::Idle(other)
    } else {
        Claim::Other(other)
    }
}

impl Intake<'_> {
    /// Who acts on issue `number` of `repo`, as its comments say now.
    pub(super) async fn claim(&self, repo: &str, number: u64) -> Result<Claim> {
        let comments = self.gh.comments(repo, number).await?;
        let now = now_ms();
        Ok(claim(&marks(comments, self.gh.login(), now), &self.me, now))
    }

    /// Whether this agent leaves issue `number` of `repo` to the agent that took it, which had
    /// acted on it within [`TAKE_OVER_AFTER`] at the last look: it doesn't ask GitHub again
    /// before.
    pub(super) fn left(&self, repo: &str, number: u64) -> bool {
        self.state
            .repos
            .get(&key(repo))
            .and_then(|issues| issues.others.get(&number))
            .is_some_and(|other| now_ms().saturating_sub(other.acted_ms) < ms(TAKE_OVER_AFTER))
    }

    /// Leaves issue `number` of `repo`, titled `title`, to `other`, which took it: this agent
    /// keeps who, and forgets what it took of it. The feed hears it once.
    pub(super) fn leave(
        &mut self,
        repo: &str,
        number: u64,
        title: &str,
        other: TakenByOther,
    ) -> Result<()> {
        let issues = self.state.repos.entry(key(repo)).or_default();
        let was = issues.issues.remove(&number);
        let before = issues.others.insert(number, other.clone());
        self.save()?;
        let issue = format!("{repo}#{number} ({})", crate::runs::one_line(title));
        let name = self.name_of(&other.by);
        let text = match was {
            // It acted on the issue until the other took it over.
            Some(taken) if taken.acted_ms.is_some() => format!(
                "Fix main first: {name} took P0 issue {issue} over, so this agent no longer acts \
                 on it{}",
                taken.plan.map_or_else(String::new, |plan| format!(
                    "; plan {}, which it started for the issue, goes on until you stop it",
                    plan.plan
                ))
            ),
            None if before.is_some_and(|before| before.by == other.by) => return Ok(()),
            _ => format!("Fix main first: leaving P0 issue {issue} to {name}, which took it first"),
        };
        self.boss.tell("info", &text);
        Ok(())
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
    /// one, for an hour at least; else its take holds, and the feed and the audit log say so.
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
            None => "Proofkin's boss took this issue (Fix main first)".to_owned(),
            Some(other) => format!(
                "Proofkin's boss took this issue over (Fix main first) from agent `{}`, which \
                 hadn't acted on it for {}",
                other.by.fmt_short(),
                idle_words(other, now)
            ),
        };
        let body = format!("{said}: {}\n\n{}", will_do(&taken), marker(&self.me, now));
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
                self.leave(repo, number, &taken.title, other)?;
                self.gh.delete_comment(repo, comment).await
            }
            Claim::Mine(_) | Claim::Free => {
                self.change(repo, number, |t| t.acted_ms = Some(now))?;
                self.announce(repo, number, over.as_ref(), now);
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
    /// posts its take comment if it couldn't before, and refreshes its marker every [`REFRESH`].
    /// False once another agent holds the issue: it is left to that one.
    pub(super) async fn holds(&mut self, repo: &str, number: u64) -> Result<bool> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(false);
        };
        let due = taken
            .acted_ms
            .is_none_or(|at| now_ms().saturating_sub(at) >= ms(REFRESH));
        // A closed issue needs no one, and one taken before the markers has none to refresh.
        if !taken.open || (taken.commented && (taken.comment.is_none() || !due)) {
            return Ok(true);
        }
        let now = now_ms();
        match self.claim(repo, number).await? {
            Claim::Other(other) => self.leave(repo, number, &taken.title, other)?,
            // The agent that took the issue over from this one went idle too.
            Claim::Idle(other) => self.post_take(repo, number, Some(other)).await?,
            Claim::Free if !taken.commented => self.post_take(repo, number, None).await?,
            // Its marker can't be read any more: it goes on, posting no second take comment.
            Claim::Free => self.change(repo, number, |t| t.acted_ms = Some(now))?,
            Claim::Mine(mark) => {
                if taken.commented {
                    let body = remarked(&mark.body, &marker(&self.me, now));
                    self.gh.edit_comment(repo, mark.comment, &body).await?;
                }
                self.change(repo, number, |t| {
                    t.commented = true;
                    t.comment = Some(mark.comment);
                    t.acted_ms = Some(now);
                })?;
                if taken.acted_ms.is_none() {
                    // Its take comment was posted, but not kept here, or not read again since:
                    // its take holds only now.
                    self.announce(repo, number, None, now);
                }
            }
        }
        Ok(self.taken(repo, number).is_some())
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
            body: format!("Proofkin's boss took this issue\n\n{}", marker(&by, 1)),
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
    /// when its last line is a marker naming an endpoint id; its refresh keeps its words.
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
            marker(&by, 9)
        );
        let comments = vec![
            comment(1, "mallory", took.clone()),
            comment(2, "Alice", format!("{took}\nThanks!")),
            comment(3, "alice", format!("{MARKER}not-an-id 9 -->")),
            comment(4, "Alice", took.clone()),
        ];
        let found = marks(comments, "alice", 5 * MINUTE);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].comment, found[0].by), (4, by));
        assert_eq!(
            (found[0].created_ms, found[0].updated_ms),
            (MINUTE, 5 * MINUTE)
        );
        let refreshed = remarked(&took, &marker(&by, 10));
        assert_eq!(
            refreshed,
            format!("Proofkin's boss took this issue: it re-runs.\n\n{MARKER}{by} 10 -->")
        );
        assert_eq!(taker(&refreshed), Some(by));
    }
}
