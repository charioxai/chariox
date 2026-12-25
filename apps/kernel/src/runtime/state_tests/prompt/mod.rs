#[allow(unused_imports)]
pub(crate) use super::owned::{NextPromptDispatch, OwnedPromptCompletion};
#[allow(unused_imports)]
pub(crate) use super::*;
pub use chariox_kernel_state::runtime::state::prompt::*;
#[cfg(feature = "test-group-state")]
#[cfg(test)]
#[path = "../prompt_workspace_claim_conflict_tests.rs"]
pub(crate) mod prompt_workspace_claim_conflict_tests;
