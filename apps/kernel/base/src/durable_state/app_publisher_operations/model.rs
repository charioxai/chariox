use super::*;
use chariox_app_package::TrustedPublisher;
use chariox_app_runtime::publisher_trust::TrustDecisionReceipt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PublisherOperationError {
    #[error("app_publisher_operation_invalid")]
    Invalid,
    #[error("app_publisher_operation_reserved_publisher")]
    ReservedPublisher,
    #[error("app_publisher_operation_not_found")]
    NotFound,
    #[error("app_publisher_operation_conflict")]
    Conflict,
    #[error("app_publisher_operation_limit")]
    Limit,
    #[error("app_publisher_operation_busy")]
    Busy,
    #[error("app_publisher_operation_stopped")]
    Stopped,
    #[error("app_publisher_operation_storage")]
    Storage,
    #[error("app_publisher_operation_commit_unknown")]
    CommitUnknown,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublisherEnrollmentInput {
    pub session_id: String,
    pub publisher_id: String,
    pub key_id: String,
    pub public_key: [u8; 32],
    pub expected_revision: u64,
}
impl PublisherEnrollmentInput {
    pub fn publisher(&self) -> Result<TrustedPublisher> {
        text(&self.session_id)?;
        for id in [&self.publisher_id, &self.key_id] {
            text(id)?;
            if !id.as_bytes()[0].is_ascii_alphanumeric()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                return Err(PublisherOperationError::Invalid);
            }
        }
        if self.expected_revision > i64::MAX as u64 {
            return Err(PublisherOperationError::Invalid);
        }
        let public_key = ed25519_dalek::VerifyingKey::from_bytes(&self.public_key)
            .map_err(|_| PublisherOperationError::Invalid)?;
        if public_key.is_weak() {
            return Err(PublisherOperationError::Invalid);
        }
        Ok(TrustedPublisher {
            publisher_id: self.publisher_id.clone(),
            key_id: self.key_id.clone(),
            public_key,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublisherOperationPhase {
    Pending,
    Approved,
    Denied,
    Cancelled,
    Failed,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublisherOperation {
    pub request_id: String,
    pub input: PublisherEnrollmentInput,
    pub phase: PublisherOperationPhase,
    pub interaction_id: Option<String>,
    /// Historical decision only; later revocation can have superseded it.
    pub receipt: Option<TrustDecisionReceipt>,
    pub failure: Option<String>,
}
pub struct PublisherApprovalChallenge {
    pub owner: String,
    pub request: String,
    pub interaction: String,
    pub input: PublisherEnrollmentInput,
    pub deadline: Instant,
}
impl PublisherApprovalChallenge {
    pub fn interaction_id(&self) -> &str {
        &self.interaction
    }
    pub fn input(&self) -> &PublisherEnrollmentInput {
        &self.input
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}
pub enum PublisherReview {
    Prompt(PublisherApprovalChallenge),
    Terminal,
}
pub fn text(value: &str) -> Result<()> {
    if value.trim().is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
        Err(PublisherOperationError::Invalid)
    } else {
        Ok(())
    }
}
