//! How long each try of a draft may take (#4403). A try past it is ended, and no other starts: the
//! draft is the plan an earlier try wrote, if any, with a warning, else it fails.

use std::fmt;
use std::time::Duration;

use anyhow::Result;

use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};
use crate::plan::Problem;

/// The longest a try of a draft may take, in awake time.
pub const TRY_LIMIT: Duration = Duration::from_secs(20 * 60);

/// A try of the draft took the whole time a try may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooLong(pub(crate) Duration);

/// The code of [`TooLong::warning`].
pub(super) const CUT_OFF: &str = "draft_cut_off";

impl TooLong {
    /// The bound, in words.
    fn bound(&self) -> String {
        let secs = self.0.as_secs();
        let (n, unit) = if secs >= 60 && secs % 60 == 0 {
            (secs / 60, "minute")
        } else {
            (secs, "second")
        };
        let s = if n == 1 { "" } else { "s" };
        format!("{n} {unit}{s}")
    }

    /// What a draft says whose last try ran past the bound after an earlier one wrote its plan.
    pub(super) fn warning(&self) -> Problem {
        Problem {
            step: None,
            claim: None,
            code: Some(CUT_OFF),
            error: false,
            info: false,
            details: Vec::new(),
            message: format!(
                "The draft's last try, to fix this plan's problems, ran past its {} and was \
                 stopped: this is the plan from before that try",
                self.bound()
            ),
            fixes: Vec::new(),
        }
    }
}

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "The draft ran past its {} and was stopped. Try lower reasoning or a smaller goal.",
            self.bound()
        )
    }
}

impl std::error::Error for TooLong {}

/// The executor `of`, each of whose runs is ended after `limit` of awake time and then fails
/// with [`TooLong`].
pub(super) struct Limited<'a> {
    pub(super) of: &'a dyn Executor,
    pub(super) limit: Duration,
}

#[async_trait::async_trait]
impl Executor for Limited<'_> {
    fn providers(&self) -> Vec<Provider> {
        self.of.providers()
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        crate::awake::timeout(self.limit, self.of.execute(task, ctx))
            .await
            .unwrap_or_else(|| Err(TooLong(self.limit).into()))
    }
}
