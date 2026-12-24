use super::DaemonApp;
use crate::session::PromptQueueItem;

pub mod prompt_commands;

#[cfg(any(test, feature = "test-support"))]
pub use prompt_commands::BEFORE_QUEUE_COMMIT;

pub struct KernelAgentService<'a> {
    app: &'a mut DaemonApp,
}

impl<'a> KernelAgentService<'a> {
    pub fn new(app: &'a mut DaemonApp) -> Self {
        Self { app }
    }
}

pub fn select_next_queued_prompt_candidate(
    expected_next: Option<&PromptQueueItem>,
    fallback_next: Option<PromptQueueItem>,
) -> Option<PromptQueueItem> {
    expected_next.cloned().or(fallback_next)
}

