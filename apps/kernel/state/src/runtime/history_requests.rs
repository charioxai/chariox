//! History request use cases.

pub mod prompt_input;
pub mod query;
pub mod semantic;
pub mod session_outline;

pub use prompt_input::{
    execute_prompt_input_history_request, execute_record_prompt_input_history_request,
    prompt_input_recorded_by,
};
pub use query::{
    execute_query_recall_request, recall_query_from_request, recall_query_from_search_request,
};
pub use semantic::{
    knn_semantic_recall_search, semantic_recall_request_from_utility_input,
    semantic_recall_utility_input_from_search_request,
};
pub use session_outline::{
    execute_agent_transcript_entry_read, execute_agent_transcript_peek,
    execute_scoped_session_history_blob_content_request,
    execute_scoped_session_history_blob_contents_request,
    execute_scoped_session_history_outline_request,
};
#[doc(hidden)]
pub use session_outline::{
    execute_session_history_blob_content_request, execute_session_history_outline_request,
};
