//! An approval request a peer is sent and its answer, and who a pull request step's
//! approvals are asked of.

use super::*;

/// Who a pull request step's missing approvals are asked of (`approvers=` on a `pr` step).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approvers {
    /// Peers that approve automatically, then code owners' peers that ask their owners, then
    /// people (the default; just people where no peer offers it).
    #[default]
    Auto,
    /// Only peers that ask their owners, then people.
    Ask,
    /// Only people: no peer is asked.
    People,
    /// No one: neither peers nor people are asked.
    #[serde(rename = "none")]
    Nobody,
}

impl Approvers {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "auto" => Some(Self::Auto),
            "ask" => Some(Self::Ask),
            "people" => Some(Self::People),
            "none" => Some(Self::Nobody),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::People => "people",
            Self::Nobody => "none",
        }
    }

    /// Whether peers are asked to approve.
    pub fn asks_peers(self) -> bool {
        matches!(self, Self::Auto | Self::Ask)
    }
}

/// A plan step's signed work that a pull request carries: its output and the record its
/// agent signed for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedWork {
    pub step: String,
    pub output: String,
    pub evidence: Evidence,
}

/// Asks a peer to approve a pull request's exact head with its own GitHub account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveAsk {
    pub url: String,
    pub host: String,
    /// `owner/repo`.
    pub repo: String,
    pub number: u64,
    pub base: String,
    /// The head to approve: nothing else is approved.
    pub head: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// The code owners of those paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<String>,
    /// The approval missing, in words: a path pattern, "approvals" or "last push".
    pub what: String,
    /// The plan's signed work in the pull request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<SignedWork>,
    /// The plan's sign-offs before it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signoffs: Vec<SignOff>,
    /// The boss's evidence run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// When the boss stops waiting (Unix milliseconds).
    pub deadline_ms: u64,
}

fn plain(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

impl ApproveAsk {
    /// Why it isn't a request for a GitHub pull request's head, if it isn't.
    pub(crate) fn malformed(&self) -> Option<&'static str> {
        let expected = format!("https://{}/{}/pull/{}", self.host, self.repo, self.number);
        if !valid_repo_slug(&self.repo)
            || !same(&self.url, &expected)
            || !plain(&self.base, 200)
            || self.base.contains(' ')
        {
            return Some("the approval request isn't for a GitHub pull request");
        }
        if !commit_ok(&self.head) {
            return Some("the approval request names no head commit");
        }
        if !plain(&self.what, 200) || self.work.len() + self.signoffs.len() > MAX_WORK {
            return Some("the approval request isn't one this agent reads");
        }
        None
    }

    /// The review of the same head, as the reviewer is asked for it (see
    /// [`super::super::peer_review`]).
    pub(crate) fn review_ask(&self) -> ReviewAsk {
        let evidence: Vec<String> = self
            .work
            .iter()
            .map(|w| {
                let checks = &w.evidence.checks;
                let failed = checks.iter().filter(|c| !c.passed).count();
                format!(
                    "- {} by {}: {} checks, {failed} failed",
                    w.step,
                    w.evidence.signer,
                    checks.len()
                )
            })
            .collect();
        ReviewAsk {
            url: self.url.clone(),
            host: self.host.clone(),
            repo: self.repo.clone(),
            number: self.number,
            base: self.base.clone(),
            head: Some(self.head.clone()),
            since: None,
            paths: self.paths.clone(),
            owners: self.owners.clone(),
            evidence: (!evidence.is_empty()).then(|| evidence.join("\n")),
            deadline_ms: self.deadline_ms,
            round: 0,
        }
    }
}

/// How an approval request ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApproveOutcome {
    /// It posted an APPROVE review.
    Approved,
    /// A condition failed, its owner declined, or it doesn't approve for the requester.
    Declined,
    /// It tried and couldn't.
    #[default]
    Failed,
}

impl ApproveOutcome {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Declined => "declined",
            Self::Failed => "failed",
        }
    }
}

/// A peer's answer to an [`ApproveAsk`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveAnswer {
    pub outcome: ApproveOutcome,
    #[serde(default)]
    pub mode: ApproveMode,
    /// The condition that failed (1 to 7, see [`Condition`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<u8>,
    /// Why it declined or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The review posted: the APPROVE, or with `commented` the comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The head it approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The GitHub login it approved as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// Its own review of the head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Every condition held, and it posted its decision as a comment review, not an
    /// approval, as its owner set (comment-only, #1209). The outcome is `Declined`: no
    /// approval came of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commented: bool,
}

impl ApproveAnswer {
    pub fn declined(mode: ApproveMode, why: impl Into<String>) -> Self {
        Self {
            outcome: ApproveOutcome::Declined,
            mode,
            reason: Some(why.into()),
            ..Self::default()
        }
    }

    /// Declined, for `decline`'s condition.
    pub fn declined_at(mode: ApproveMode, decline: &Decline) -> Self {
        Self {
            condition: Some(decline.condition.number()),
            ..Self::declined(mode, decline.text())
        }
    }

    pub fn failed(mode: ApproveMode, why: impl Into<String>) -> Self {
        Self {
            outcome: ApproveOutcome::Failed,
            mode,
            reason: Some(why.into()),
            ..Self::default()
        }
    }

    /// With what its own review of the head said.
    pub(super) fn with_review(mut self, review: Option<&ReviewAnswer>) -> Self {
        if let Some(review) = review {
            self.review_url = review.url.clone();
            self.engine = (!review.engine.is_empty()).then(|| review.engine.clone());
            self.model = review.model.clone();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::approve_ask;
    use super::*;

    #[test]
    fn an_approval_request_is_checked_before_anything_runs() {
        let boss = iroh::SecretKey::generate();
        let ask = approve_ask(&boss);
        assert_eq!(ask.malformed(), None);
        let mut elsewhere = ask.clone();
        elsewhere.url = "https://evil.example/acme/app/pull/7".into();
        assert!(elsewhere.malformed().is_some());
        let mut headless = ask.clone();
        headless.head = "main; rm -rf".into();
        assert!(headless.malformed().is_some());
        // The review it runs is of the same head, with the evidence in short.
        let review = ask.review_ask();
        assert_eq!(review.head.as_deref(), Some("abc123"));
        assert!(review.evidence.unwrap().contains("impl by worker"));
        // Plan text's approvers=.
        for (text, approvers) in [
            ("auto", Approvers::Auto),
            ("ask", Approvers::Ask),
            ("people", Approvers::People),
            ("none", Approvers::Nobody),
        ] {
            assert_eq!(Approvers::parse(text), Some(approvers));
            assert_eq!(approvers.as_str(), text);
        }
        assert_eq!(Approvers::parse("everyone"), None);
    }
}
