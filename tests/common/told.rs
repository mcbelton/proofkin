use proofkin::LlmTask;
use proofkin::plan::NOT_DONE_NOTE;

/// `task` as its plan wrote it, for a fake model that answers by its words: without what every
/// model step is told about work it can't do (#4569).
pub(crate) fn as_written(task: &LlmTask) -> LlmTask {
    let mut written = task.clone();
    written.prompt = task.prompt.replace(NOT_DONE_NOTE, "");
    written
}
