//! How long each try of a draft may take (#4403). A try past it is ended, and with it the draft.

use std::fmt;
use std::time::Duration;

use anyhow::Result;

use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};

/// The longest a try of a draft may take, in awake time.
pub const TRY_LIMIT: Duration = Duration::from_secs(20 * 60);

/// A try of the draft took the whole time a try may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooLong(pub(crate) Duration);

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0.as_secs();
        let (n, unit) = if secs >= 60 && secs % 60 == 0 {
            (secs / 60, "minute")
        } else {
            (secs, "second")
        };
        let s = if n == 1 { "" } else { "s" };
        write!(
            f,
            "The draft ran past its {n} {unit}{s} and was stopped. Try lower reasoning or a \
             smaller goal."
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
